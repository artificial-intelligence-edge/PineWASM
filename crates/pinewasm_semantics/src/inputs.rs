//! `input()`/`input.*` call analysis: input declarations, `defval`/options/
//! constraint validation, and input-kind inference.

use crate::*;
use pinewasm_hir::{exceeds_string_limit, text_functions, MAX_STRING_CHARS};

/// A value that is known at compile time.
///
/// Its text is shared: a name for a constant string costs what a name for a
/// number does, in every table that says what is known about a variable.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ConstValue {
    Int(i64),
    Float(f64),
    Bool(bool),
    String(Text),
    Color {
        r: u8,
        g: u8,
        b: u8,
        t: f64,
    },
    /// The member `index` of the enum `name`.
    Enum {
        name: String,
        index: u32,
    },
}

/// Why an expression has no compile-time value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unfolded {
    /// Only because the compiler does not join so much text. With shorter
    /// strings it would have one.
    LongString,
    Other,
}

/// The number a folded int or float holds.
fn numeric(value: &ConstValue) -> Option<f64> {
    match value {
        ConstValue::Int(value) => Some(*value as f64),
        ConstValue::Float(value) => Some(*value),
        _ => None,
    }
}

impl ConstValue {
    /// The int or float `value`; `None` for any other value.
    pub(crate) fn from_number(value: &InputValue) -> Option<Self> {
        match value {
            InputValue::Int(value) => Some(Self::Int(*value)),
            InputValue::Float(value) => Some(Self::Float(*value)),
            _ => None,
        }
    }

    /// The reverse of [`Self::from_number`].
    pub(crate) fn into_number(self) -> Option<InputValue> {
        match self {
            Self::Int(value) => Some(InputValue::Int(value)),
            Self::Float(value) => Some(InputValue::Float(value)),
            _ => None,
        }
    }
}

/// The bytes of text that an [`InputValue`] for a member of the enum `name`
/// holds.
fn enum_member_text(name: &str, member: &EnumVariantInfo) -> usize {
    let title = member.title.as_ref().map_or("", Text::as_str);
    name.len() + member.name.as_str().len() + title.len()
}

/// The bytes that one more copy of the declaration `input` takes: its texts, and
/// the list of its options.
pub(crate) fn declaration_size(input: &InputDecl) -> usize {
    let shown = [&input.title, &input.tooltip, &input.inline, &input.group];
    let shown: usize = shown.into_iter().flatten().map(String::len).sum();
    let options = &input.constraints.options;
    let listed: usize = options.iter().map(input_value_text).sum();
    shown + input_value_text(&input.defval) + listed + std::mem::size_of_val(options.as_slice())
}

/// The bytes of text that `value` holds.
fn input_value_text(value: &InputValue) -> usize {
    match value {
        InputValue::String(text) => text.len(),
        InputValue::Enum {
            name,
            member,
            title,
            ..
        } => name.len() + member.len() + title.as_ref().map_or(0, String::len),
        _ => 0,
    }
}

/// The bytes that one more copy of `expression` takes: its nodes and their texts.
fn description_size(expression: &InputActiveExpr) -> usize {
    let parts = match expression {
        InputActiveExpr::Value { value } => input_value_text(value),
        InputActiveExpr::Na | InputActiveExpr::Input { .. } => 0,
        InputActiveExpr::Unary { operand, .. } => description_size(operand),
        InputActiveExpr::Binary { lhs, rhs, .. } => description_size(lhs) + description_size(rhs),
        InputActiveExpr::Ternary {
            condition,
            when_true,
            when_false,
        } => {
            description_size(condition) + description_size(when_true) + description_size(when_false)
        }
        InputActiveExpr::Call { function, args } => {
            function.len() + args.iter().map(description_size).sum::<usize>()
        }
    };
    std::mem::size_of::<InputActiveExpr>() + parts
}

/// A folded float, or `None` when `value` is not finite.
fn finite_float(value: f64) -> Option<ConstValue> {
    value.is_finite().then_some(ConstValue::Float(value))
}

#[derive(Debug, Clone, PartialEq)]
enum ActiveScalar {
    Na,
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Color(u8, u8, u8, f64),
    Enum(String, u32),
}

/// The most JSON a request selector chosen by inputs may take, in bytes.
pub(crate) const MAX_REQUEST_SELECTOR_BYTES: usize = 64 * 1024;

/// The most nodes that the recorded description of a value may have.
///
/// A description holds a copy of the description of every variable it reads,
/// so without a limit it can double at each variable of a chain. The limit
/// keeps what is recorded linear in the number of variables. A request
/// selector is never over it, because each of its nodes takes at least 24
/// bytes of its JSON, and a binding or an `active` expression has a far lower
/// limit of its own ([`pinewasm_hir::MAX_INPUT_ACTIVE_EXPRESSION_NODES`]).
pub(crate) const MAX_DESCRIBED_NODES: usize = MAX_REQUEST_SELECTOR_BYTES / 24;

/// The bytes of text that count as one more node of a description.
const DESCRIBED_TEXT_BYTES_PER_NODE: usize = 32;

/// How many nodes the descriptions of all values of a script may have together,
/// apart from those of at most [`SMALL_DESCRIPTION`] nodes.
///
/// [`MAX_DESCRIBED_NODES`] holds for one variable, and a function has its
/// variables again in each call: 90 of them in 95 calls held over a gigabyte. A
/// larger description after that is treated like one over the limit for one.
pub(crate) const MAX_DESCRIBED_NODES_PER_SCRIPT: usize = 1 << 20;

/// A description of this many nodes takes no more memory than the variable that
/// it is for, so it is always made and does not count for the script.
const SMALL_DESCRIPTION: usize = 64;

/// The description of a value for the host, with its number of nodes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DescribedValue {
    pub(crate) expression: InputActiveExpr,
    pub(crate) nodes: usize,
    /// A part of it is the value of an `if`, or of a `switch` whose blocks have
    /// statements of their own, or the result of a text function. Only `active =`
    /// reads such a description. A style takes the value from the run instead, and
    /// a request does not accept it.
    pub(crate) active_only: bool,
    /// A part of it is a `?:` with statements in an arm. Only a request reads
    /// such a description (see [`Analyzer::keep_choice_for_requests`]).
    pub(crate) arm_statements: bool,
}

/// Whether a value can be described for the host.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HostDescription {
    /// Yes, by this expression. Variables that only copy a value share it.
    Complete(Rc<DescribedValue>),
    /// Yes, but the expression is over [`MAX_DESCRIBED_NODES`] or
    /// [`MAX_DESCRIBED_NODES_PER_SCRIPT`] and is not kept.
    TooLarge,
    /// No: a part of it has no form in the host's expression language.
    Unsupported,
}

/// What is recorded for the host about the value of a symbol.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ActiveOrigin {
    pub(crate) description: HostDescription,
    /// The inputs the value reads, in ascending order. `active =` lists them
    /// even when the value itself has no description.
    inputs: Vec<u32>,
}

impl ActiveOrigin {
    /// Whether the value can be described and reads no input. Host chart
    /// values can be literals of the description too, so this is no proof
    /// that the script alone fixes the value.
    pub(crate) fn is_input_free(&self) -> bool {
        self.description != HostDescription::Unsupported && self.inputs.is_empty()
    }
}

/// The size of a description while it is built.
#[derive(Clone, Copy)]
pub(crate) struct DescriptionSize {
    nodes: usize,
    limit: usize,
    /// The limit was passed. The rest of the value is still visited, to tell
    /// a value that is only too large from one that cannot be described, but
    /// no other description is copied into the result, which is dropped.
    too_large: bool,
    /// See [`DescribedValue::active_only`].
    pub(crate) active_only: bool,
    /// See [`DescribedValue::arm_statements`].
    arm_statements: bool,
}

impl DescriptionSize {
    /// Count `nodes` more; whether the description still fits.
    pub(crate) fn add(&mut self, nodes: usize) -> bool {
        self.nodes = self.nodes.saturating_add(nodes);
        self.too_large |= self.nodes > self.limit;
        !self.too_large
    }

    /// Count a recorded description that is copied in; whether it still fits.
    pub(crate) fn add_described(&mut self, described: &DescribedValue) -> bool {
        self.active_only |= described.active_only;
        self.arm_statements |= described.arm_statements;
        self.add(described.nodes)
    }

    /// The size of a description that may not get larger than a small one.
    pub(crate) fn small() -> Self {
        Self {
            nodes: 0,
            limit: SMALL_DESCRIPTION,
            too_large: false,
            active_only: false,
            arm_statements: false,
        }
    }

    /// The result of building `expression` with this size.
    pub(crate) fn describe(&self, expression: Option<InputActiveExpr>) -> HostDescription {
        match expression {
            None => HostDescription::Unsupported,
            // `active =` refuses what is too large, but only warns about what
            // it cannot read, as it does for this value elsewhere.
            Some(_) if self.too_large && self.active_only => HostDescription::Unsupported,
            Some(_) if self.too_large => HostDescription::TooLarge,
            Some(expression) => HostDescription::Complete(Rc::new(DescribedValue {
                expression,
                nodes: self.nodes,
                active_only: self.active_only,
                arm_statements: self.arm_statements,
            })),
        }
    }
}

fn active_expr_nodes(expression: &InputActiveExpr) -> usize {
    1 + match expression {
        InputActiveExpr::Value { .. } | InputActiveExpr::Na | InputActiveExpr::Input { .. } => 0,
        InputActiveExpr::Unary { operand, .. } => active_expr_nodes(operand),
        InputActiveExpr::Binary { lhs, rhs, .. } => active_expr_nodes(lhs) + active_expr_nodes(rhs),
        InputActiveExpr::Ternary {
            condition,
            when_true,
            when_false,
        } => {
            active_expr_nodes(condition)
                + active_expr_nodes(when_true)
                + active_expr_nodes(when_false)
        }
        InputActiveExpr::Call { args, .. } => args.iter().map(active_expr_nodes).sum(),
    }
}

/// Semantic type of a runtime input read. This stays in the analyzer rather
/// than on the host-facing [`InputKind`] DTO so facade users do not inherit an
/// implementation-only HIR type through an otherwise public inherent method.
pub(crate) fn input_kind_type(kind: InputKind) -> Type {
    match kind {
        InputKind::Int => Type::Int,
        InputKind::Float => Type::Float,
        InputKind::Bool => Type::Bool,
        InputKind::String => Type::String,
        InputKind::Color => Type::Color,
        InputKind::Source => Type::Float,
        InputKind::Price => Type::Float,
        InputKind::Time => Type::Int,
        // The declaring enum name lives in `InputValue::Enum`; call sites
        // replace this placeholder with `Type::Enum(name)`.
        InputKind::Enum => Type::Int,
    }
}

/// Qualifier of a runtime input read. Source selections remain series values;
/// every scalar input is input-qualified.
fn input_kind_qualifier(kind: InputKind) -> Qualifier {
    match kind {
        InputKind::Source => Qualifier::Series,
        _ => Qualifier::Input,
    }
}

impl<'r> Analyzer<'r> {
    /// The constant folder takes only the selected arm of a ternary. Both
    /// arms were type-checked, but only that arm and the condition contribute
    /// to an input default. Drop the other arm's function result reads.
    pub(crate) fn keep_selected_default_origin(
        &mut self,
        condition: &HirExpr,
        else_first: bool,
        before_first: usize,
        before_second: usize,
    ) {
        if self.user_function_values == before_first {
            return;
        }
        if let Ok(ConstValue::Bool(take_then)) = self.fold_const(condition) {
            if take_then != else_first {
                self.user_function_values = before_second;
            } else {
                self.user_function_values -= before_second - before_first;
            }
        }
    }

    /// A constant left side can decide `and` or `or` alone. The constant
    /// folder then skips the right side, so drop its function result reads.
    #[inline(never)]
    pub(crate) fn drop_skipped_default_origin(
        &mut self,
        op: ast::BinaryOp,
        lhs: &HirExpr,
        before_rhs: usize,
    ) {
        if self.user_function_values == before_rhs {
            return;
        }
        let deciding = op == ast::BinaryOp::Or;
        if self.fold_const(lhs) == Ok(ConstValue::Bool(deciding)) {
            self.user_function_values = before_rhs;
        }
    }

    /// Analyze the generic `input(defval, ...)` overload. Dispatches on the
    /// `defval` literal's type to the matching namespaced input kind, then
    /// reuses the shared `input.*` machinery (a semantics-level desugar; the
    /// host-override resolution is unchanged). The mapping is:
    /// int→`input.int`, float→`input.float`, bool→`input.bool`,
    /// string→`input.string`, color→`input.color`, a builtin source series
    /// ident→`input.source`. An enum member is **not** dispatched here (the
    /// explicit `input.enum` is used for that); an unclassifiable `defval` is
    /// an `E0230` type error.
    pub(crate) fn analyze_input_generic_call(
        &mut self,
        func: &BuiltinFunction,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        // Locate the `defval`: the first `defval = ...` named argument, else the
        // first positional argument.
        let defval_arg = args
            .iter()
            .find(|a| a.name.as_ref().is_some_and(|n| n.name == "defval"))
            .or_else(|| args.iter().find(|a| a.name.is_none()))
            .map(|a| &a.value);
        let Some(defval_arg) = defval_arg else {
            self.error(
                codes::E0230,
                "`input` requires a `defval` argument",
                span,
                "add the default value, e.g. input(14)",
            );
            return self.error_expr(span);
        };
        // `input.source` is the one generic overload whose default is
        // deliberately series-qualified. Infer scalar types from the folded
        // value. Keep its origin for the same default check as input.*.
        let source = match Self::ungroup_expr(defval_arg) {
            ast::Expr::Ident(ident) => self
                .resolve_input_source_ident(ident)
                .map(InputValue::Source),
            _ => None,
        };
        let functions_before = self.user_function_values;
        let evaluated = source.or_else(|| self.eval_const_input_expr(defval_arg));
        let target: Option<&'static str> = match &evaluated {
            Some(InputValue::Int(_)) => Some("input.int"),
            Some(InputValue::Float(_)) => Some("input.float"),
            Some(InputValue::Bool(_)) => Some("input.bool"),
            Some(InputValue::String(_)) => Some("input.string"),
            Some(InputValue::Color { .. }) => Some("input.color"),
            Some(InputValue::Source(_)) => Some("input.source"),
            // The generic overload does not infer enum inputs.
            Some(InputValue::Enum { .. } | InputValue::ExternalSource(_)) | None => None,
        };
        let Some(target) = target else {
            if !self.long_const_string_reported {
                self.error(
                    codes::E0230,
                    "`input` could not infer the input type from its `defval`",
                    defval_arg.span(),
                    "use a const int/float/bool/string/color expression, a source series such as close, hl2 or volume, or a namespaced form like input.enum(...)",
                );
            }
            return self.error_expr(span);
        };
        let kind = match target {
            "input.int" => InputKind::Int,
            "input.float" => InputKind::Float,
            "input.bool" => InputKind::Bool,
            "input.string" => InputKind::String,
            "input.color" => InputKind::Color,
            "input.source" => InputKind::Source,
            _ => {
                let _ = func;
                return self.error_expr(span);
            }
        };
        // Generic `input()` has its own parameter lists: it does not
        // accept `confirm`, and its source overload places `tooltip` after
        // `inline` and `group`. Do not bind it through the namespaced target.
        let default = evaluated.map(|value| (value, self.user_function_values != functions_before));
        self.analyze_input_call_impl("input", kind, args, span, default)
    }

    /// Analyze an `input.*(...)` declaration. Binds arguments (positional +
    /// named), enforces that every argument is a compile-time constant of the
    /// right type (`E0230` on a violation), records an [`InputDecl`] in the
    /// program metadata, and returns a [`HirExprKind::ReadInput`] whose type
    /// and qualifier come from the [`InputKind`] (`input`-qualified for scalar
    /// inputs, `series float` for `input.source`).
    pub(crate) fn analyze_input_call(
        &mut self,
        func: &BuiltinFunction,
        kind: InputKind,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        self.analyze_input_call_impl(func.name, kind, args, span, None)
    }

    fn analyze_input_call_impl(
        &mut self,
        callee: &'static str,
        kind: InputKind,
        args: &[ast::CallArg],
        span: Span,
        generic_default: Option<(InputValue, bool)>,
    ) -> HirExpr {
        let generic = generic_default.is_some();
        // Several input widgets return the same `input string` runtime type.
        // Keep that source-level widget identity independent of `InputKind`
        // so that no VM or qualifier behavior changes.
        let widget = match callee {
            "input.string" => InputWidget::String,
            "input.text_area" => InputWidget::TextArea,
            "input.timeframe" => InputWidget::Timeframe,
            "input.session" => InputWidget::Session,
            "input.symbol" => InputWidget::Symbol,
            "input" if kind == InputKind::String => InputWidget::String,
            _ => InputWidget::Standard,
        };
        if matches!(kind, InputKind::Int | InputKind::Float) && !generic {
            let has_options = args
                .iter()
                .any(|arg| arg.name.as_ref().is_some_and(|name| name.name == "options"));
            let has_range = args.iter().any(|arg| {
                arg.name
                    .as_ref()
                    .is_some_and(|name| matches!(name.name.as_str(), "minval" | "maxval" | "step"))
            });
            let third_positional = args.iter().filter(|arg| arg.name.is_none()).nth(2);
            let positional_options =
                third_positional.is_some_and(|arg| Self::is_tuple_literal(&arg.value));
            let positional_range = third_positional.is_some() && !positional_options;
            if (has_options && (has_range || positional_range)) || (has_range && positional_options)
            {
                self.error(
                    codes::E0230,
                    format!(
                        "`{callee}` accepts either `minval`/`maxval`/`step` or `options`, not both"
                    ),
                    span,
                    "these are separate overloads",
                );
                return self.error_expr(span);
            }
        }
        let param_names = Self::input_signature(callee, kind, args, generic);
        // Bind positional + named args into per-parameter slots.
        let Some((bound, overflow)) = self.bind_call_args(callee, param_names, args) else {
            return self.error_expr(span);
        };
        if !overflow.is_empty() {
            self.error(
                codes::E0230,
                format!("`{callee}` was given too many arguments"),
                span,
                format!("expected at most {} argument(s)", param_names.len()),
            );
            return self.error_expr(span);
        }
        // `defval` (parameter 0) is required.
        if bound.first().copied().flatten().is_none() {
            self.error(
                codes::E0230,
                format!("`{callee}` requires a `defval` argument"),
                span,
                "add the default value, e.g. input.int(14)",
            );
            return self.error_expr(span);
        }

        // Evaluate the default and the title (shared by every kind).
        let defval_arg = bound[0].expect("defval presence checked above");
        let Some((defval, from_user_function)) = generic_default.or_else(|| {
            let functions_before = self.user_function_values;
            let value = self.eval_input_value(callee, "defval", kind, defval_arg)?;
            Some((value, self.user_function_values != functions_before))
        }) else {
            return self.error_expr(span);
        };
        // Only the default has this extra restriction. A function result
        // can still be const elsewhere, including in an `active` expression.
        if from_user_function {
            self.error(
                codes::E0230,
                format!("`{callee}` cannot use a user-defined function result as its `defval`"),
                defval_arg.span(),
                "use a constant computed without a user-defined function",
            );
            return self.error_expr(span);
        }
        let title = match bound.get(1).copied().flatten() {
            None => None,
            Some(arg) => match self.eval_const_string(callee, "title", arg) {
                Some(s) => Some(s),
                None => return self.error_expr(span),
            },
        };

        // Preserve host-facing layout metadata in the manifest. Input
        // signatures do not put these fields at the same numeric offsets, so
        // resolve them by their canonical parameter names rather than baking
        // in per-overload indices.
        let bound_named = |name: &str| {
            param_names
                .iter()
                .position(|candidate| *candidate == name)
                .and_then(|index| bound.get(index).copied().flatten())
        };
        let tooltip = match bound_named("tooltip") {
            None => None,
            Some(arg) => match self.eval_const_string(callee, "tooltip", arg) {
                Some(value) => Some(value),
                None => return self.error_expr(span),
            },
        };
        let inline = match bound_named("inline") {
            None => None,
            Some(arg) => match self.eval_const_string(callee, "inline", arg) {
                Some(value) => Some(value),
                None => return self.error_expr(span),
            },
        };
        let group = match bound_named("group") {
            None => None,
            Some(arg) => match self.eval_const_string(callee, "group", arg) {
                Some(value) => Some(value),
                None => return self.error_expr(span),
            },
        };
        let confirm = match bound_named("confirm") {
            None => false,
            Some(arg) => match self.eval_const_bool(callee, "confirm", arg) {
                Some(value) => value,
                None => return self.error_expr(span),
            },
        };
        let display = match bound_named("display") {
            None => Self::default_input_display(callee, kind),
            Some(arg) => match self.eval_input_display(callee, arg) {
                Some(value) => value,
                None => return self.error_expr(span),
            },
        };
        let active = match bound_named("active") {
            None => InputActive::default(),
            Some(arg) => match self.eval_input_active(callee, arg) {
                Some(value) => value,
                None => return self.error_expr(span),
            },
        };

        // Numeric inputs (int/float) may carry minval/maxval/step/options.
        let mut constraints = InputConstraints::default();
        if matches!(kind, InputKind::Int | InputKind::Float) {
            // options is mutually exclusive with min/max/step. We accept
            // whichever is present; if both, E0230.
            let has_range = ["minval", "maxval", "step"]
                .iter()
                .any(|name| bound_named(name).is_some());
            let options_arg = bound_named("options");
            if has_range && options_arg.is_some() {
                self.error(
                    codes::E0230,
                    format!(
                        "`{callee}` accepts either `minval`/`maxval`/`step` or `options`, not both"
                    ),
                    span,
                    "these two forms are mutually exclusive",
                );
                return self.error_expr(span);
            }
            let mut ok = true;
            for field in ["minval", "maxval", "step"] {
                if let Some(arg) = bound_named(field) {
                    match self.eval_input_value(callee, field, kind, arg) {
                        Some(v) => match field {
                            "minval" => constraints.min = Some(v),
                            "maxval" => constraints.max = Some(v),
                            _ => constraints.step = Some(v),
                        },
                        None => ok = false,
                    }
                }
            }
            if let Some(arg) = options_arg {
                match self.eval_input_options(callee, kind, arg) {
                    Some(opts) => constraints.options = opts,
                    None => ok = false,
                }
            }
            if !ok {
                return self.error_expr(span);
            }
            // A default must lie within a declared min/max and, if options are
            // given, be one of them.
            if !self.check_default_in_constraints(callee, &defval, &constraints, defval_arg) {
                return self.error_expr(span);
            }
        } else if matches!(kind, InputKind::String | InputKind::Enum) {
            if let Some(arg) = bound_named("options") {
                constraints.options = match self.eval_input_options(callee, kind, arg) {
                    Some(options) => options,
                    None => return self.error_expr(span),
                };
                if !self.check_default_in_constraints(callee, &defval, &constraints, defval_arg) {
                    return self.error_expr(span);
                }
            } else if let InputValue::Enum { name, .. } = &defval {
                // With no explicit `options`, the input lists every member of
                // the declaring enum. Materialize that complete list in the
                // manifest so a host does not need access to source ASTs.
                let members = self.enum_members(name).iter();
                let options = members.map(|member| {
                    std::mem::size_of::<InputValue>() + enum_member_text(name, member)
                });
                if !self.copy_const_text(options.sum(), span) {
                    return self.error_expr(span);
                }
                let members = self.enum_members(name).iter().zip(0..);
                constraints.options = members
                    .map(|(member, index)| member.input_value(name, index))
                    .collect();
            }
        }

        // An `input.enum` read types as the declaring `Type::Enum(name)` (the
        // name is not carried on the `Copy` kind — it comes from the resolved
        // `defval`). Every other kind's read type is fixed by the kind.
        let read_ty = match &defval {
            InputValue::Enum { name, .. } => Type::Enum(name.clone()),
            _ => input_kind_type(kind),
        };
        let id = self.inputs.len() as u32;
        // This is presentation metadata only: keep the exact raw default and
        // executable input read unchanged. Reused ids cannot inherit a rejected
        // nested declaration's provenance.
        self.input_color_property_transparencies.remove(&id);
        if kind == InputKind::Color {
            if let Some(t) = self
                .const_input_property_transparencies
                .get(&defval_arg.span())
            {
                self.input_color_property_transparencies.insert(id, *t);
            }
        }
        self.inputs.push(InputDecl {
            id,
            kind,
            widget,
            title,
            tooltip,
            inline,
            group,
            confirm,
            display,
            active,
            defval,
            constraints,
            span,
        });
        HirExpr {
            kind: HirExprKind::ReadInput { input: id },
            ty: read_ty,
            qualifier: input_kind_qualifier(kind),
            span,
        }
    }

    /// Select one input signature per overload. Numeric options and range
    /// forms are distinct overloads, not one flattened parameter list. The
    /// generic source overload also has a distinct positional ordering.
    fn input_signature(
        callee: &str,
        kind: InputKind,
        args: &[ast::CallArg],
        generic: bool,
    ) -> &'static [&'static str] {
        const GENERIC: &[&str] = &[
            "defval", "title", "tooltip", "inline", "group", "display", "active",
        ];
        const GENERIC_SOURCE: &[&str] = &[
            "defval", "title", "inline", "group", "tooltip", "display", "active",
        ];
        const SIMPLE: &[&str] = &[
            "defval", "title", "tooltip", "inline", "group", "confirm", "display", "active",
        ];
        const OPTIONS: &[&str] = &[
            "defval", "title", "options", "tooltip", "inline", "group", "confirm", "display",
            "active",
        ];
        const NUMERIC_RANGE: &[&str] = &[
            "defval", "title", "minval", "maxval", "step", "tooltip", "inline", "group", "confirm",
            "display", "active",
        ];
        const TEXT_AREA: &[&str] = &[
            "defval", "title", "tooltip", "group", "confirm", "display", "active",
        ];
        const SOURCE: &[&str] = &[
            "defval", "title", "tooltip", "inline", "group", "display", "active", "confirm",
        ];

        if generic {
            return if kind == InputKind::Source {
                GENERIC_SOURCE
            } else {
                GENERIC
            };
        }
        match callee {
            "input.int" | "input.float" => {
                let named_options = args
                    .iter()
                    .any(|arg| arg.name.as_ref().is_some_and(|name| name.name == "options"));
                let named_range = args.iter().any(|arg| {
                    arg.name.as_ref().is_some_and(|name| {
                        matches!(name.name.as_str(), "minval" | "maxval" | "step")
                    })
                });
                let third_positional_is_options = args
                    .iter()
                    .filter(|arg| arg.name.is_none())
                    .nth(2)
                    .is_some_and(|arg| Self::is_tuple_literal(&arg.value));
                if named_options || (!named_range && third_positional_is_options) {
                    OPTIONS
                } else {
                    NUMERIC_RANGE
                }
            }
            "input.string" | "input.timeframe" | "input.session" | "input.enum" => OPTIONS,
            "input.text_area" => TEXT_AREA,
            "input.source" => SOURCE,
            _ => SIMPLE,
        }
    }

    fn is_tuple_literal(expr: &ast::Expr) -> bool {
        match expr {
            ast::Expr::Tuple { .. } => true,
            ast::Expr::Group { inner, .. } => Self::is_tuple_literal(inner),
            _ => false,
        }
    }

    fn default_input_display(_callee: &str, kind: InputKind) -> InputDisplay {
        // Default: only bool and color inputs are hidden from both
        // external locations; every other input type uses display.all.
        if matches!(kind, InputKind::Bool | InputKind::Color) {
            InputDisplay::None
        } else {
            InputDisplay::All
        }
    }

    /// Evaluate the input display constants and their `+` / `-`
    /// combinations. Pine's input `display` parameter requires a const
    /// `plot_display`; validate that qualifier before folding cached aliases.
    fn eval_input_display(&mut self, callee: &str, arg: &ast::Expr) -> Option<InputDisplay> {
        // The display argument becomes manifest metadata rather than executable
        // HIR. Analyze it first so a mutable alias cannot pass using only its
        // initializer value, then discard any pending expression statements.
        let saved_pending = std::mem::take(&mut self.pending_stmts);
        let input_count = self.inputs.len();
        let hir = self.analyze_expr(arg);
        let _metadata_only = std::mem::replace(&mut self.pending_stmts, saved_pending);
        // A pending persistent write can make an initializer-shaped display
        // alias appear const at this analysis point. Save the dependency before
        // the AST token folder reads its cached value.
        if hir.qualifier == Qualifier::Const {
            self.defer_temporal_fixedness_at(&hir, callee, "display", arg.span());
        }
        if hir.ty.is_error() {
            self.inputs.truncate(input_count);
            return None;
        }
        let found = self.limited_qualifier(&hir, Qualifier::Const);
        if !hir.ty.is_plot_display() || found != Qualifier::Const {
            self.inputs.truncate(input_count);
            self.error(
                codes::E0230,
                format!("`{callee}` argument `display` must be a const plot display"),
                arg.span(),
                format!("found {} {}", found.describe(), hir.ty.describe()),
            );
            return None;
        }

        let value = match self.input_display_bits(arg) {
            Some(0) => InputDisplay::None,
            Some(1) => InputDisplay::DataWindow,
            Some(2) => InputDisplay::StatusLine,
            Some(3) => InputDisplay::All,
            _ => {
                self.inputs.truncate(input_count);
                self.error(
                    codes::E0230,
                    format!("`{callee}` argument `display` must be an input display constant"),
                    arg.span(),
                    "use display.none, display.data_window, display.status_line, display.all, or a +/- combination",
                );
                return None;
            }
        };
        Some(value)
    }

    pub(crate) fn input_display_bits(&self, expr: &ast::Expr) -> Option<u8> {
        let token_bits = |token: &str| match token {
            "display.none" => Some(0),
            "display.data_window" => Some(1),
            "display.status_line" => Some(2),
            "display.all" => Some(3),
            _ => None,
        };
        match expr {
            ast::Expr::Group { inner, .. } => self.input_display_bits(inner),
            ast::Expr::Ident(ident) => token_bits(&ident.name).or_else(|| {
                let symbol = self.lookup_variable(&ident.name)?;
                // A string variable is not a display value, whatever it holds.
                if !self.symbols[symbol.0 as usize].ty.is_plot_display() {
                    return None;
                }
                let ConstValue::String(token) = self.const_input_values.get(&symbol)? else {
                    return None;
                };
                // A const alias keeps the inline verdict of its initializer,
                // so it is accepted exactly when the inline form would be.
                if let Some(bits) = self.held_input_display_bits.get(&symbol) {
                    return Some(*bits);
                }
                // Otherwise only the folded canonical token is known. PineWASM
                // accepts the inline, pane and price-scale bits only through
                // `display.all`. A set that holds them short of `display.all`,
                // such as `display.pane + display.price_scale`, is ambiguous,
                // so it is rejected; sets without them, and `display.all`, are
                // not.
                match pinewasm_hir::display_set::mask(token.as_str())? {
                    pinewasm_hir::display_set::ALL_MASK => Some(3),
                    mask if mask & 0b1_0011 != 0 => None,
                    mask => Some(u8::from(mask & 8 != 0) | (u8::from(mask & 4 != 0) << 1)),
                }
            }),
            ast::Expr::Binary { op, lhs, rhs, .. } => {
                let lhs = self.input_display_bits(lhs)?;
                let rhs = self.input_display_bits(rhs)?;
                match op {
                    ast::BinaryOp::Add => Some(lhs | rhs),
                    ast::BinaryOp::Sub => Some(lhs & !rhs & 3),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn eval_input_active(&mut self, callee: &str, arg: &ast::Expr) -> Option<InputActive> {
        // `active` is metadata, not a runtime expression. Preserve any pending
        // statements from the surrounding source and discard statements a
        // complex active expression may have desugared while type-checking.
        let saved_pending = std::mem::take(&mut self.pending_stmts);
        let hir = self.analyze_expr(arg);
        self.defer_temporal_fixedness_at(&hir, callee, "active", arg.span());
        let _metadata_only = std::mem::replace(&mut self.pending_stmts, saved_pending);
        if hir.ty.is_error() {
            return None;
        }
        if hir.ty != Type::Bool {
            self.error(
                codes::E0230,
                format!("`{callee}` argument `active` must be bool"),
                arg.span(),
                format!("found {}", hir.ty.describe()),
            );
            return None;
        }
        let found = self.limited_qualifier(&hir, Qualifier::Input);
        if found > Qualifier::Input {
            self.error(
                codes::E0230,
                format!("`{callee}` argument `active` must be const or input bool"),
                arg.span(),
                format!("found {} bool", found.describe()),
            );
            return None;
        }

        let origin = self.active_origin(&hir);
        let mut dependencies = origin.inputs;
        let expression = match origin.description {
            HostDescription::Complete(described)
                if fits_binding_protocol_limits(&described.expression) =>
            {
                Some(described.expression.clone())
            }
            HostDescription::Complete(described) if described.active_only => None,
            description @ (HostDescription::Complete(_) | HostDescription::TooLarge) => {
                let script =
                    description == HostDescription::TooLarge && self.descriptions_are_spent();
                self.error(
                    codes::E0230,
                    format!("`{callee}` argument `active` is too large for the host"),
                    arg.span(),
                    if script {
                        format!("the values that the script works out from inputs and constants have more than {MAX_DESCRIBED_NODES_PER_SCRIPT} parts together")
                    } else {
                        format!(
                            "with the variables it reads replaced by their values, this has more than {} parts or {} nested levels",
                            pinewasm_hir::MAX_INPUT_ACTIVE_EXPRESSION_NODES,
                            pinewasm_hir::MAX_INPUT_ACTIVE_EXPRESSION_DEPTH
                        )
                    },
                );
                return None;
            }
            HostDescription::Unsupported => None,
        };
        // Each input has its own copy, also where many of them read one variable.
        let bytes = expression.as_ref().map_or(0, description_size)
            + std::mem::size_of_val(dependencies.as_slice());
        if !self.copy_const_text(bytes, arg.span()) {
            return None;
        }
        let direct = self.input_origin_for_expr(&hir);
        if let Some(direct) = direct {
            if !dependencies.contains(&direct.input) {
                dependencies.push(direct.input);
                dependencies.sort_unstable();
            }
        }
        // Without a description the host cannot follow the inputs, so a value
        // worked out at their defaults would hold for good. It counts only
        // when the condition reads no input.
        let default = match expression
            .as_ref()
            .and_then(|expression| self.eval_input_active_expr(expression))
            .or_else(|| {
                (expression.is_some() || direct.is_some() || dependencies.is_empty())
                    .then(|| self.eval_active_scalar(&hir))
                    .flatten()
            })
            .or_else(|| {
                // A text function may read a text that is too long to describe.
                let constant = dependencies.is_empty();
                let value = constant.then(|| self.source_constant_condition(&hir));
                value.flatten().map(ActiveScalar::Bool)
            }) {
            Some(ActiveScalar::Bool(value)) => value,
            // A computed `na` bool is false when used as a condition.
            Some(ActiveScalar::Na) => false,
            // A valid input bool that has no description for the host leaves
            // the input enabled, whatever its value is.
            _ => {
                self.warning(
                    codes::W0011,
                    format!("`{callee}` argument `active` cannot be worked out before the run"),
                    arg.span(),
                    "PineWASM cannot describe this value to the host, so the input always stays enabled",
                );
                true
            }
        };
        Some(InputActive {
            default,
            dependencies,
            direct,
            expression,
        })
    }

    /// What is known for the host about the value of `expr` here.
    pub(crate) fn active_origin(&self, expr: &HirExpr) -> ActiveOrigin {
        self.active_origin_of_selection(&[], expr)
    }

    /// [`Self::active_origin`] for the value of the first condition in
    /// `selected` that holds, or else `otherwise`. A `switch` can have more
    /// arms than an expression may nest, so they are not made into one.
    pub(crate) fn active_origin_of_selection(
        &self,
        selected: &[(HirExpr, HirExpr)],
        otherwise: &HirExpr,
    ) -> ActiveOrigin {
        let description = self.describe_selection(selected, otherwise);
        let mut inputs = Vec::new();
        if let HostDescription::Complete(described) = &description {
            Self::collect_active_expr_dependencies(&described.expression, &mut inputs);
        } else {
            for (condition, value) in selected {
                self.collect_active_dependencies(condition, &mut inputs);
                self.collect_active_dependencies(value, &mut inputs);
            }
            self.collect_active_dependencies(otherwise, &mut inputs);
        }
        inputs.sort_unstable();
        inputs.dedup();
        ActiveOrigin {
            description,
            inputs,
        }
    }

    /// Keep what is known for the host about the value of `symbol`, and
    /// whether the script's own values fix it. A value that cannot be
    /// described leaves nothing to keep.
    pub(crate) fn record_active_origin(
        &mut self,
        symbol: SymbolId,
        origin: ActiveOrigin,
        source_closed: bool,
    ) {
        if origin.description == HostDescription::Unsupported {
            return;
        }
        self.input_active_origins.insert(symbol, origin);
        if source_closed {
            self.source_closed_active_origins.insert(symbol);
        }
    }

    /// [`Self::record_active_origin`] for a hidden slot that stands for an
    /// expression. When its value cannot be described, the inputs it reads
    /// are kept, so `active =` lists them as for the expression itself.
    pub(crate) fn record_slot_origin(
        &mut self,
        slot: SymbolId,
        origin: ActiveOrigin,
        source_closed: bool,
    ) {
        if origin.description == HostDescription::Unsupported && !origin.inputs.is_empty() {
            self.input_active_origins.insert(slot, origin);
        } else {
            self.record_active_origin(slot, origin, source_closed);
        }
    }

    /// The description of `expr` for styles and requests, unless it has none, is
    /// over [`MAX_DESCRIBED_NODES`] or is for `active =` only.
    pub(crate) fn host_description(&self, expr: &HirExpr) -> Option<Rc<DescribedValue>> {
        match self.describe_for_host(expr) {
            HostDescription::Complete(described) if !described.active_only => Some(described),
            _ => None,
        }
    }

    /// The expression that the host works the style argument `expr` out from, for
    /// each of `outputs` outputs to keep. `None` also where it is larger than the
    /// protocol accepts, since display arithmetic can multiply a few input choices
    /// into such a tree, or where the script has no text left for the copies
    /// ([`crate::MAX_CONST_TEXT_PER_SCRIPT`]). The run then gives the value instead
    /// (`bind_runtime_style_fallbacks`).
    pub(crate) fn bind_style_value(
        &self,
        expr: &HirExpr,
        outputs: usize,
    ) -> Option<InputActiveExpr> {
        let described = self.host_description(expr)?;
        let expression = &described.expression;
        let fits = fits_binding_protocol_limits(expression)
            && self.make_const_text(outputs * description_size(expression));
        fits.then(|| expression.clone())
    }

    /// Whether `expr` is known to be `na`, as a value of its own or by a name or a
    /// choice, and not only a calculation that `na` takes part in.
    pub(crate) fn is_known_missing(&self, expr: &HirExpr) -> bool {
        self.host_description(expr)
            .is_some_and(|described| matches!(described.expression, InputActiveExpr::Na))
    }

    pub(crate) fn describe_for_host(&self, expr: &HirExpr) -> HostDescription {
        if let HirExprKind::ReadVar { symbol, offset: 0 } = &expr.kind {
            return self
                .input_active_origins
                .get(symbol)
                .map_or(HostDescription::Unsupported, |origin| {
                    origin.description.clone()
                });
        }
        let mut size = self.new_description();
        let expression = self.build_active_expr(expr, &mut size);
        self.finish_description(size, expression)
    }

    /// The size of a description that is about to be built.
    pub(crate) fn new_description(&self) -> DescriptionSize {
        DescriptionSize {
            nodes: 0,
            limit: if self.descriptions_are_spent() {
                SMALL_DESCRIPTION
            } else {
                MAX_DESCRIBED_NODES
            },
            too_large: false,
            active_only: false,
            arm_statements: false,
        }
    }

    /// The result of building `expression` with `size`, counted for the script.
    pub(crate) fn finish_description(
        &self,
        size: DescriptionSize,
        expression: Option<InputActiveExpr>,
    ) -> HostDescription {
        if size.nodes > SMALL_DESCRIPTION {
            // What is over the limit was visited, but not built.
            let nodes = size.nodes.min(size.limit);
            self.described_nodes.set(self.described_nodes.get() + nodes);
        }
        size.describe(expression)
    }

    /// Whether the script has no large descriptions left
    /// ([`MAX_DESCRIBED_NODES_PER_SCRIPT`]).
    fn descriptions_are_spent(&self) -> bool {
        self.described_nodes.get() > MAX_DESCRIBED_NODES_PER_SCRIPT
    }

    /// [`Self::describe_for_host`] for a selection (see
    /// [`Self::active_origin_of_selection`]).
    fn describe_selection(
        &self,
        selected: &[(HirExpr, HirExpr)],
        otherwise: &HirExpr,
    ) -> HostDescription {
        if selected.is_empty() {
            return self.describe_for_host(otherwise);
        }
        let mut size = self.new_description();
        let expression = self.build_active_selection(selected, otherwise, &mut size);
        self.finish_description(size, expression)
    }

    /// [`Self::build_active_expr`] for a selection: nested ternaries, built
    /// without recursion. A description that is too large is not built at all.
    fn build_active_selection(
        &self,
        selected: &[(HirExpr, HirExpr)],
        otherwise: &HirExpr,
        size: &mut DescriptionSize,
    ) -> Option<InputActiveExpr> {
        let mut choices = Vec::new();
        let mut otherwise = otherwise;
        for (condition, value) in selected {
            size.add(1);
            match self.source_constant_condition(condition) {
                Some(true) => {
                    otherwise = value;
                    break;
                }
                Some(false) => {}
                None => {
                    let condition = self.build_active_expr(condition, size)?;
                    let value = self.build_active_expr(value, size)?;
                    if size.too_large {
                        choices.clear();
                    } else {
                        choices.push((condition, value));
                    }
                }
            }
        }
        let otherwise = self.build_active_expr(otherwise, size)?;
        if size.too_large {
            return Some(InputActiveExpr::Na);
        }
        let choices = choices.into_iter().rev();
        Some(
            choices.fold(otherwise, |when_false, (condition, when_true)| {
                InputActiveExpr::Ternary {
                    condition: Box::new(condition),
                    when_true: Box::new(when_true),
                    when_false: Box::new(when_false),
                }
            }),
        )
    }

    /// [`Self::describe_for_host`] for a part of a value: the expression, or
    /// `None` when the part has none. Once `size` is past the limit the
    /// expression is not the value of `expr`, and the caller drops it.
    pub(crate) fn build_active_expr(
        &self,
        expr: &HirExpr,
        size: &mut DescriptionSize,
    ) -> Option<InputActiveExpr> {
        let value = |value| Some(InputActiveExpr::Value { value });
        if let HirExprKind::ReadVar { symbol, offset: 0 } = &expr.kind {
            return match &self.input_active_origins.get(symbol)?.description {
                HostDescription::Complete(described) if size.add_described(described) => {
                    Some(described.expression.clone())
                }
                HostDescription::Complete(_) => Some(InputActiveExpr::Na),
                HostDescription::TooLarge => {
                    size.too_large = true;
                    Some(InputActiveExpr::Na)
                }
                HostDescription::Unsupported => None,
            };
        }
        size.add(1);
        match &expr.kind {
            HirExprKind::ConstInt(number) => match &expr.ty {
                Type::Enum(name) => value(InputValue::Enum {
                    name: name.clone(),
                    index: u32::try_from(*number).ok()?,
                    member: String::new(),
                    title: None,
                }),
                _ => value(InputValue::Int(*number)),
            },
            HirExprKind::ConstFloat(number) => value(InputValue::Float(*number)),
            HirExprKind::ConstBool(boolean) => value(InputValue::Bool(*boolean)),
            // A display set binds as the union of its member names, the form
            // the host binding reads, never as our canonical wire token.
            HirExprKind::ConstString(string) if expr.ty.is_plot_display() => {
                let set = pinewasm_hir::display_set::binding_expr(
                    pinewasm_hir::display_set::mask(string.as_str())?,
                )?;
                size.add(active_expr_nodes(&set) - 1);
                Some(set)
            }
            HirExprKind::ConstString(string)
                if string.as_str().len() <= MAX_INPUT_ACTIVE_STRING_BYTES =>
            {
                if !size.add(string.as_str().len() / DESCRIBED_TEXT_BYTES_PER_NODE) {
                    return Some(InputActiveExpr::Na);
                }
                value(InputValue::String(string.to_string()))
            }
            HirExprKind::ConstColor { r, g, b, t } => value(InputValue::Color {
                r: *r,
                g: *g,
                b: *b,
                t: *t,
            }),
            HirExprKind::ConstNa => Some(InputActiveExpr::Na),
            HirExprKind::ReadInput { input } => Some(InputActiveExpr::Input { input: *input }),
            HirExprKind::Unary { op, operand } => Some(InputActiveExpr::Unary {
                op: match op {
                    UnOp::Not => InputActiveUnaryOp::Not,
                    UnOp::Neg => InputActiveUnaryOp::Neg,
                },
                operand: Box::new(self.build_active_expr(operand, size)?),
            }),
            HirExprKind::IntToFloat(operand) => Some(InputActiveExpr::Unary {
                op: InputActiveUnaryOp::IntToFloat,
                operand: Box::new(self.build_active_expr(operand, size)?),
            }),
            HirExprKind::Binary { op, lhs, rhs } => Some(InputActiveExpr::Binary {
                op: match op {
                    BinOp::Add => InputActiveBinaryOp::Add,
                    BinOp::Sub => InputActiveBinaryOp::Sub,
                    BinOp::Mul => InputActiveBinaryOp::Mul,
                    BinOp::Div => InputActiveBinaryOp::Div,
                    BinOp::Rem => InputActiveBinaryOp::Rem,
                    BinOp::Lt => InputActiveBinaryOp::Lt,
                    BinOp::Le => InputActiveBinaryOp::Le,
                    BinOp::Gt => InputActiveBinaryOp::Gt,
                    BinOp::Ge => InputActiveBinaryOp::Ge,
                    BinOp::Eq => InputActiveBinaryOp::Eq,
                    BinOp::Ne => InputActiveBinaryOp::Ne,
                    BinOp::And => InputActiveBinaryOp::And,
                    BinOp::Or => InputActiveBinaryOp::Or,
                },
                lhs: Box::new(self.build_active_expr(lhs, size)?),
                rhs: Box::new(self.build_active_expr(rhs, size)?),
            }),
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => match self.source_constant_condition(cond) {
                Some(true) => self.build_active_expr(then_e, size),
                Some(false) => self.build_active_expr(else_e, size),
                _ => Some(InputActiveExpr::Ternary {
                    condition: Box::new(self.build_active_expr(cond, size)?),
                    when_true: Box::new(self.build_active_expr(then_e, size)?),
                    when_false: Box::new(self.build_active_expr(else_e, size)?),
                }),
            },
            // A run-time display set operation: apply it to the operands'
            // bindings under each input choice, so the host reads ternaries
            // over member unions, never a joined token or a difference.
            HirExprKind::EvalSequence { bindings, .. } if expr.ty.is_plot_display() => {
                let [(left, lhs), (_, rhs)] = bindings.as_slice() else {
                    return None;
                };
                let union = *self.display_set_ops.get(&SymbolId(left.0))?;
                let lhs = self.build_active_expr(lhs, size)?;
                let rhs = self.build_active_expr(rhs, size)?;
                if size.too_large {
                    return Some(InputActiveExpr::Na);
                }
                let set = pinewasm_hir::display_set::combine_bindings(union, &lhs, &rhs)?;
                size.add(active_expr_nodes(&set));
                Some(set)
            }
            HirExprKind::CallPure { func, args }
                if !func.is_strategy() && input_active_call_is_supported(func.name()) =>
            {
                Some(InputActiveExpr::Call {
                    function: func.name().to_string(),
                    args: args
                        .iter()
                        .map(|arg| self.build_active_expr(arg, size))
                        .collect::<Option<Vec<_>>>()?,
                })
            }
            // The host cannot call a text function, but it can hold the result of one
            // whose arguments are constants. Only `active =` needs it: a style takes
            // the value from the run, and a request reads it each time it runs.
            HirExprKind::CallPure { func, .. } if Self::folds_text_call(*func) => {
                size.active_only = true;
                match self.fold_small_text(expr)? {
                    ConstValue::Int(number) => value(InputValue::Int(number)),
                    ConstValue::Float(number) => value(InputValue::Float(number)),
                    ConstValue::Bool(boolean) => value(InputValue::Bool(boolean)),
                    ConstValue::String(text) => {
                        size.add(text.as_str().len() / DESCRIBED_TEXT_BYTES_PER_NODE);
                        value(InputValue::String(text.to_string()))
                    }
                    ConstValue::Color { .. } | ConstValue::Enum { .. } => None,
                }
            }
            _ => None,
        }
    }

    /// [`Self::fold_const`] where nothing reads or makes a text of more than
    /// [`SMALL_CONST_TEXT`] bytes. One value is described several times, and the
    /// limits for the script must not count its texts each time.
    fn fold_small_text(&self, expr: &HirExpr) -> Option<ConstValue> {
        let before = self.small_text_only.replace(true);
        let value = self.fold_const(expr);
        self.small_text_only.set(before);
        value.ok()
    }

    /// Warn about a constant title without a known text. The output keeps the name
    /// that it has without a title, and only the name is lost.
    pub(crate) fn report_unknown_title(&mut self, callee: &str, parameter: &str, span: Span) {
        self.warning(
            codes::W0015,
            format!("`{callee}` {parameter} cannot be worked out before the run"),
            span,
            format!("PineWASM does not know this text, so the {parameter} is left out"),
        );
    }

    /// Warn about a constant bool setting of a declaration without a known value.
    /// The declaration keeps the value that it has without the setting.
    pub(crate) fn report_unknown_flag(
        &mut self,
        callee: &str,
        parameter: &str,
        default: bool,
        span: Span,
    ) {
        self.warning(
            codes::W0018,
            format!("`{callee}` {parameter} cannot be worked out before the run"),
            span,
            format!("PineWASM does not know this value, so it uses the default, `{default}`; write `true` or `false` directly"),
        );
    }

    /// Whether the value of `expr` depends on a call of a text function, by itself or
    /// by a name. The arm that a constant condition does not choose has no part in it.
    pub(crate) fn reads_text_call(&self, expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::ReadVar { symbol, .. } => self.values_from_text_calls.contains(symbol),
            HirExprKind::CallPure { func, args }
                if Self::folds_text_call(*func)
                    && (*func != PureFunc::StrTostring
                        || matches!(args.as_slice(), [arg] if arg.ty == Type::String)) =>
            {
                true
            }
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => self.selection_reads_text_call([(&**cond, &**then_e)], else_e),
            _ => {
                let mut found = false;
                temporal_fixedness::expr_children(expr, &mut |child| {
                    found = found || self.reads_text_call(child);
                });
                found
            }
        }
    }

    /// [`Self::reads_text_call`] for a selection (see
    /// [`Self::active_origin_of_selection`]).
    pub(crate) fn selection_reads_text_call<'e>(
        &self,
        selected: impl IntoIterator<Item = (&'e HirExpr, &'e HirExpr)>,
        otherwise: &HirExpr,
    ) -> bool {
        for (condition, value) in selected {
            if self.reads_text_call(condition) {
                return true;
            }
            match self.source_constant_condition(condition) {
                Some(true) => return self.reads_text_call(value),
                Some(false) => {}
                None if self.reads_text_call(value) => return true,
                None => {}
            }
        }
        self.reads_text_call(otherwise)
    }

    /// Prove source closure independently of the host binding representation:
    /// every leaf is a source literal, and the expression language of the host
    /// can hold the value, whatever its size.
    pub(crate) fn source_closed_active_expr_is_proven(&self, expr: &HirExpr) -> bool {
        self.source_closed_selection_is_proven(&[], expr)
    }

    /// [`Self::source_closed_active_expr_is_proven`] for a selection (see
    /// [`Self::active_origin_of_selection`]).
    pub(crate) fn source_closed_selection_is_proven(
        &self,
        selected: &[(HirExpr, HirExpr)],
        otherwise: &HirExpr,
    ) -> bool {
        selected.iter().all(|(condition, value)| {
            self.source_closed_active_leaves_are_proven(condition)
                && self.source_closed_active_leaves_are_proven(value)
        }) && self.source_closed_active_leaves_are_proven(otherwise)
            && match self.describe_selection(selected, otherwise) {
                HostDescription::Complete(described) => !described.active_only,
                HostDescription::TooLarge => true,
                HostDescription::Unsupported => false,
            }
    }

    fn source_closed_active_leaves_are_proven(&self, expr: &HirExpr) -> bool {
        if expr.ty.is_error() || expr.ty == Type::Void {
            return false;
        }
        match &expr.kind {
            // A host context value can lower to the same literal node, but
            // retains Input/Simple qualification. Obtain a real source proof
            // before an explicit declaration/parameter strengthens a literal.
            HirExprKind::ConstInt(_)
            | HirExprKind::ConstFloat(_)
            | HirExprKind::ConstBool(_)
            | HirExprKind::ConstString(_)
            | HirExprKind::ConstColor { .. }
            | HirExprKind::ConstNa => expr.qualifier == Qualifier::Const,
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                self.source_closed_active_origins.contains(symbol)
            }
            HirExprKind::Unary { operand, .. } | HirExprKind::IntToFloat(operand) => {
                self.source_closed_active_leaves_are_proven(operand)
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.source_closed_active_leaves_are_proven(lhs)
                    && self.source_closed_active_leaves_are_proven(rhs)
            }
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => {
                self.source_closed_active_leaves_are_proven(cond)
                    && self.source_closed_active_leaves_are_proven(then_e)
                    && self.source_closed_active_leaves_are_proven(else_e)
            }
            HirExprKind::CallPure { args, .. } => args
                .iter()
                .all(|arg| self.source_closed_active_leaves_are_proven(arg)),
            HirExprKind::EvalSequence { bindings, .. } if expr.ty.is_plot_display() => bindings
                .iter()
                .all(|(_, value)| self.source_closed_active_leaves_are_proven(value)),
            _ => false,
        }
    }

    fn collect_active_expr_dependencies(expression: &InputActiveExpr, out: &mut Vec<u32>) {
        match expression {
            InputActiveExpr::Value { .. } | InputActiveExpr::Na => {}
            InputActiveExpr::Input { input } => out.push(*input),
            InputActiveExpr::Unary { operand, .. } => {
                Self::collect_active_expr_dependencies(operand, out);
            }
            InputActiveExpr::Binary { lhs, rhs, .. } => {
                Self::collect_active_expr_dependencies(lhs, out);
                Self::collect_active_expr_dependencies(rhs, out);
            }
            InputActiveExpr::Ternary {
                condition,
                when_true,
                when_false,
            } => {
                Self::collect_active_expr_dependencies(condition, out);
                Self::collect_active_expr_dependencies(when_true, out);
                Self::collect_active_expr_dependencies(when_false, out);
            }
            InputActiveExpr::Call { args, .. } => {
                for arg in args {
                    Self::collect_active_expr_dependencies(arg, out);
                }
            }
        }
    }

    fn eval_input_active_expr(&self, expression: &InputActiveExpr) -> Option<ActiveScalar> {
        match expression {
            InputActiveExpr::Value { value } => Self::scalar_from_input_value(value),
            InputActiveExpr::Na => Some(ActiveScalar::Na),
            InputActiveExpr::Input { input } => self
                .inputs
                .get(*input as usize)
                .and_then(|decl| Self::scalar_from_input_value(&decl.defval)),
            InputActiveExpr::Unary { op, operand } => {
                let operand = self.eval_input_active_expr(operand)?;
                match (op, operand) {
                    (_, ActiveScalar::Na) => Some(ActiveScalar::Na),
                    (InputActiveUnaryOp::Not, ActiveScalar::Bool(value)) => {
                        Some(ActiveScalar::Bool(!value))
                    }
                    (InputActiveUnaryOp::Neg, ActiveScalar::Int(value)) => Some(
                        value
                            .checked_neg()
                            .map_or(ActiveScalar::Na, ActiveScalar::Int),
                    ),
                    (InputActiveUnaryOp::Neg, ActiveScalar::Float(value)) => {
                        Some(ActiveScalar::Float(-value))
                    }
                    (InputActiveUnaryOp::IntToFloat, ActiveScalar::Int(value)) => {
                        Some(ActiveScalar::Float(value as f64))
                    }
                    (InputActiveUnaryOp::IntToFloat, value) => Some(value),
                    _ => None,
                }
            }
            InputActiveExpr::Binary { op, lhs, rhs } => {
                let lhs = self.eval_input_active_expr(lhs)?;
                let rhs = self.eval_input_active_expr(rhs)?;
                Self::eval_active_binary(
                    match op {
                        InputActiveBinaryOp::Add => BinOp::Add,
                        InputActiveBinaryOp::Sub => BinOp::Sub,
                        InputActiveBinaryOp::Mul => BinOp::Mul,
                        InputActiveBinaryOp::Div => BinOp::Div,
                        InputActiveBinaryOp::Rem => BinOp::Rem,
                        InputActiveBinaryOp::Lt => BinOp::Lt,
                        InputActiveBinaryOp::Le => BinOp::Le,
                        InputActiveBinaryOp::Gt => BinOp::Gt,
                        InputActiveBinaryOp::Ge => BinOp::Ge,
                        InputActiveBinaryOp::Eq => BinOp::Eq,
                        InputActiveBinaryOp::Ne => BinOp::Ne,
                        InputActiveBinaryOp::And => BinOp::And,
                        InputActiveBinaryOp::Or => BinOp::Or,
                    },
                    lhs,
                    rhs,
                )
            }
            InputActiveExpr::Ternary {
                condition,
                when_true,
                when_false,
            } => match self.eval_input_active_expr(condition)? {
                ActiveScalar::Bool(true) => self.eval_input_active_expr(when_true),
                ActiveScalar::Bool(false) | ActiveScalar::Na => {
                    self.eval_input_active_expr(when_false)
                }
                _ => None,
            },
            InputActiveExpr::Call { function, args } => {
                let args = args
                    .iter()
                    .map(|arg| self.eval_input_active_expr(arg))
                    .collect::<Option<Vec<_>>>()?;
                Self::eval_active_pure(function, &args)
            }
        }
    }

    fn eval_active_pure(function: &str, args: &[ActiveScalar]) -> Option<ActiveScalar> {
        if function == "na" {
            return Some(ActiveScalar::Bool(matches!(
                args.first(),
                Some(ActiveScalar::Na)
            )));
        }
        if function == "nz" {
            return match args.first()? {
                ActiveScalar::Na => Some(args.get(1).cloned().unwrap_or(ActiveScalar::Int(0))),
                value => Some(value.clone()),
            };
        }
        if args.iter().any(|value| matches!(value, ActiveScalar::Na)) {
            return Some(ActiveScalar::Na);
        }
        let number = |value: &ActiveScalar| match value {
            ActiveScalar::Int(value) => Some(*value as f64),
            ActiveScalar::Float(value) => Some(*value),
            _ => None,
        };
        let integer = |value: &ActiveScalar| match value {
            ActiveScalar::Int(value) => Some(*value),
            _ => None,
        };
        let bounded_string = |value: String| {
            (value.len() <= MAX_INPUT_ACTIVE_STRING_BYTES).then_some(ActiveScalar::String(value))
        };
        let unary_number = |operation: fn(f64) -> f64| {
            let value = operation(number(args.first()?)?);
            value.is_finite().then_some(ActiveScalar::Float(value))
        };
        match function {
            "bool" => match args.first()? {
                ActiveScalar::Bool(value) => Some(ActiveScalar::Bool(*value)),
                ActiveScalar::Int(value) => Some(ActiveScalar::Bool(*value != 0)),
                ActiveScalar::Float(value) => Some(ActiveScalar::Bool(*value != 0.0)),
                _ => None,
            },
            "int" => match args.first()? {
                ActiveScalar::Int(value) => Some(ActiveScalar::Int(*value)),
                ActiveScalar::Float(value) if value.is_finite() => {
                    Some(ActiveScalar::Int(value.trunc() as i64))
                }
                _ => None,
            },
            "float" => number(args.first()?).map(ActiveScalar::Float),
            "string" | "str.tostring" => match args.first()? {
                ActiveScalar::String(value) => bounded_string(value.clone()),
                ActiveScalar::Bool(value) => bounded_string(value.to_string()),
                ActiveScalar::Int(value) => bounded_string(value.to_string()),
                ActiveScalar::Float(value) => bounded_string(value.to_string()),
                _ => None,
            },
            "math.abs" => match args.first()? {
                ActiveScalar::Int(value) => value.checked_abs().map(ActiveScalar::Int),
                ActiveScalar::Float(value) => Some(ActiveScalar::Float(value.abs())),
                _ => None,
            },
            "math.sign" => unary_number(|value| {
                if value > 0.0 {
                    1.0
                } else if value < 0.0 {
                    -1.0
                } else {
                    // Both signed zeros have sign zero.
                    0.0
                }
            }),
            "math.sqrt" => unary_number(f64::sqrt),
            "math.exp" => unary_number(f64::exp),
            "math.log" => unary_number(f64::ln),
            "math.log10" => unary_number(f64::log10),
            "math.sin" => unary_number(f64::sin),
            "math.cos" => unary_number(f64::cos),
            "math.tan" => unary_number(f64::tan),
            "math.asin" => unary_number(f64::asin),
            "math.acos" => unary_number(f64::acos),
            "math.atan" => unary_number(f64::atan),
            "math.todegrees" => unary_number(f64::to_degrees),
            "math.toradians" => unary_number(f64::to_radians),
            "math.pow" => {
                let value = number(args.first()?)?.powf(number(args.get(1)?)?);
                value.is_finite().then_some(ActiveScalar::Float(value))
            }
            "math.floor" => Some(ActiveScalar::Int(number(args.first()?)?.floor() as i64)),
            "math.ceil" => Some(ActiveScalar::Int(number(args.first()?)?.ceil() as i64)),
            "math.round" if args.len() == 1 => {
                let value = number(args.first()?)?;
                let rounded = if value.is_sign_negative() {
                    (value - 0.5).ceil()
                } else {
                    (value + 0.5).floor()
                };
                Some(ActiveScalar::Int(rounded as i64))
            }
            "math.min" | "math.max" | "math.avg" => {
                if function != "math.avg"
                    && args.iter().all(|arg| matches!(arg, ActiveScalar::Int(_)))
                {
                    let values = args.iter().filter_map(integer);
                    let value = if function == "math.min" {
                        values.min()?
                    } else {
                        values.max()?
                    };
                    return Some(ActiveScalar::Int(value));
                }
                let values = args.iter().map(number).collect::<Option<Vec<_>>>()?;
                let value = match function {
                    "math.min" => values.into_iter().reduce(f64::min)?,
                    "math.max" => values.into_iter().reduce(f64::max)?,
                    _ => values.iter().sum::<f64>() / values.len() as f64,
                };
                Some(ActiveScalar::Float(value))
            }
            "color.r" | "color.g" | "color.b" | "color.t" => {
                let ActiveScalar::Color(r, g, b, t) = args.first()? else {
                    return None;
                };
                Some(ActiveScalar::Float(match function {
                    "color.r" => f64::from(*r),
                    "color.g" => f64::from(*g),
                    "color.b" => f64::from(*b),
                    _ => *t,
                }))
            }
            _ => None,
        }
    }

    pub(crate) fn input_origin_for_expr(&self, expr: &HirExpr) -> Option<InputActiveDirect> {
        match &expr.kind {
            HirExprKind::ReadInput { input } => {
                self.inputs.get(*input as usize).map(|_| InputActiveDirect {
                    input: *input,
                    inverted: false,
                })
            }
            HirExprKind::ReadVar { symbol, offset: 0 } => self.input_origins.get(symbol).copied(),
            HirExprKind::Unary {
                op: UnOp::Not,
                operand,
            } => {
                let mut direct = self.input_origin_for_expr(operand)?;
                if self.inputs.get(direct.input as usize)?.kind != InputKind::Bool {
                    return None;
                }
                direct.inverted = !direct.inverted;
                Some(direct)
            }
            _ => None,
        }
    }

    pub(crate) fn source_constant_condition(&self, expr: &HirExpr) -> Option<bool> {
        if self.temporal_dependencies(expr) {
            return None;
        }
        match self.fold_const(expr) {
            Ok(ConstValue::Bool(value)) => Some(value),
            _ => None,
        }
    }

    /// A selector with a source-constant condition can preserve one direct
    /// input identity. Reject carried dependencies before using that identity
    /// to specialize execution outside the chart-bar program.
    pub(crate) fn selected_input_for_expr(&self, expr: &HirExpr) -> Option<u32> {
        if self.temporal_dependencies(expr) {
            return None;
        }
        match self.host_description(expr)?.expression {
            InputActiveExpr::Input { input } => Some(input),
            _ => None,
        }
    }

    fn collect_active_dependencies(&self, expr: &HirExpr, out: &mut Vec<u32>) {
        match &expr.kind {
            HirExprKind::ReadInput { input } => out.push(*input),
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                if let Some(origin) = self.input_origins.get(symbol) {
                    out.push(origin.input);
                }
                if let Some(origin) = self.input_active_origins.get(symbol) {
                    out.extend(&origin.inputs);
                }
            }
            HirExprKind::Unary { operand, .. } | HirExprKind::IntToFloat(operand) => {
                self.collect_active_dependencies(operand, out);
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.collect_active_dependencies(lhs, out);
                self.collect_active_dependencies(rhs, out);
            }
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => {
                self.collect_active_dependencies(cond, out);
                self.collect_active_dependencies(then_e, out);
                self.collect_active_dependencies(else_e, out);
            }
            HirExprKind::CallPure { args, .. } => {
                for arg in args {
                    self.collect_active_dependencies(arg, out);
                }
            }
            _ => {}
        }
    }

    fn scalar_from_input_value(value: &InputValue) -> Option<ActiveScalar> {
        match value {
            InputValue::Int(value) => Some(ActiveScalar::Int(*value)),
            InputValue::Float(value) => Some(ActiveScalar::Float(*value)),
            InputValue::Bool(value) => Some(ActiveScalar::Bool(*value)),
            InputValue::String(value) if value.len() <= MAX_INPUT_ACTIVE_STRING_BYTES => {
                Some(ActiveScalar::String(value.clone()))
            }
            InputValue::Color { r, g, b, t } => Some(ActiveScalar::Color(*r, *g, *b, *t)),
            InputValue::Enum { name, index, .. } => Some(ActiveScalar::Enum(name.clone(), *index)),
            InputValue::String(_) | InputValue::Source(_) | InputValue::ExternalSource(_) => None,
        }
    }

    /// A concrete default display destination, even when the portable
    /// representation exceeds the host binding budget.
    pub(crate) fn default_display_mask(&self, expr: &HirExpr) -> Option<u8> {
        use pinewasm_hir::display_set;
        fn evaluate_binding(analyzer: &Analyzer, expression: &InputActiveExpr) -> Option<u8> {
            match expression {
                InputActiveExpr::Ternary {
                    condition,
                    when_true,
                    when_false,
                } => match analyzer.eval_input_active_expr(condition)? {
                    ActiveScalar::Bool(true) => evaluate_binding(analyzer, when_true),
                    ActiveScalar::Bool(false) => evaluate_binding(analyzer, when_false),
                    _ => None,
                },
                _ => display_set::binding_mask(expression),
            }
        }
        if !expr.ty.is_plot_display() || self.temporal_dependencies(expr) {
            return None;
        }
        if let Ok(ConstValue::String(token)) = self.fold_const(expr) {
            return display_set::mask(token.as_str());
        }
        if let HirExprKind::ReadVar { symbol, offset: 0 } = &expr.kind {
            if let Some(mask) = self.default_display_masks.get(symbol) {
                return Some(*mask);
            }
        }
        if let HirExprKind::EvalSequence { bindings, .. } = &expr.kind {
            let [(left, lhs), (_, rhs)] = bindings.as_slice() else {
                return None;
            };
            let union = *self.display_set_ops.get(&SymbolId(left.0))?;
            let lhs = self.default_display_mask(lhs)?;
            let rhs = self.default_display_mask(rhs)?;
            return Some(if union { lhs | rhs } else { lhs & !rhs });
        }
        evaluate_binding(self, &self.host_description(expr)?.expression)
    }

    fn eval_active_scalar(&self, expr: &HirExpr) -> Option<ActiveScalar> {
        let input_value = |input: u32| {
            self.inputs
                .get(input as usize)
                .and_then(|decl| Self::scalar_from_input_value(&decl.defval))
        };
        match &expr.kind {
            HirExprKind::ConstInt(value) => match &expr.ty {
                Type::Enum(name) => u32::try_from(*value)
                    .ok()
                    .map(|index| ActiveScalar::Enum(name.clone(), index)),
                _ => Some(ActiveScalar::Int(*value)),
            },
            HirExprKind::ConstFloat(value) => Some(ActiveScalar::Float(*value)),
            HirExprKind::ConstBool(value) => Some(ActiveScalar::Bool(*value)),
            HirExprKind::ConstString(value)
                if value.as_str().len() <= MAX_INPUT_ACTIVE_STRING_BYTES =>
            {
                Some(ActiveScalar::String(value.to_string()))
            }
            HirExprKind::ConstColor { r, g, b, t } => Some(ActiveScalar::Color(*r, *g, *b, *t)),
            HirExprKind::ReadInput { input } => input_value(*input),
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                let origin = self.input_origins.get(symbol)?;
                let value = input_value(origin.input)?;
                if origin.inverted {
                    match value {
                        ActiveScalar::Bool(value) => Some(ActiveScalar::Bool(!value)),
                        _ => None,
                    }
                } else {
                    Some(value)
                }
            }
            HirExprKind::Unary { op, operand } => {
                let operand = self.eval_active_scalar(operand)?;
                match (op, operand) {
                    (UnOp::Not, ActiveScalar::Bool(value)) => Some(ActiveScalar::Bool(!value)),
                    (UnOp::Neg, ActiveScalar::Int(value)) => Some(
                        value
                            .checked_neg()
                            .map_or(ActiveScalar::Na, ActiveScalar::Int),
                    ),
                    (UnOp::Neg, ActiveScalar::Float(value)) => Some(ActiveScalar::Float(-value)),
                    _ => None,
                }
            }
            HirExprKind::IntToFloat(inner) => match self.eval_active_scalar(inner)? {
                ActiveScalar::Int(value) => Some(ActiveScalar::Float(value as f64)),
                value => Some(value),
            },
            HirExprKind::Binary { op, lhs, rhs } => {
                let lhs = self.eval_active_scalar(lhs)?;
                let rhs = self.eval_active_scalar(rhs)?;
                Self::eval_active_binary(*op, lhs, rhs)
            }
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => match self.eval_active_scalar(cond)? {
                ActiveScalar::Bool(true) => self.eval_active_scalar(then_e),
                ActiveScalar::Bool(false) => self.eval_active_scalar(else_e),
                _ => None,
            },
            _ => None,
        }
    }

    fn eval_active_binary(op: BinOp, lhs: ActiveScalar, rhs: ActiveScalar) -> Option<ActiveScalar> {
        if matches!(lhs, ActiveScalar::Na) || matches!(rhs, ActiveScalar::Na) {
            return match op {
                BinOp::And => match (&lhs, &rhs) {
                    (ActiveScalar::Bool(false), _) | (_, ActiveScalar::Bool(false)) => {
                        Some(ActiveScalar::Bool(false))
                    }
                    (ActiveScalar::Bool(true), ActiveScalar::Bool(true)) => {
                        Some(ActiveScalar::Bool(true))
                    }
                    _ => Some(ActiveScalar::Na),
                },
                BinOp::Or => match (&lhs, &rhs) {
                    (ActiveScalar::Bool(true), _) | (_, ActiveScalar::Bool(true)) => {
                        Some(ActiveScalar::Bool(true))
                    }
                    (ActiveScalar::Bool(false), ActiveScalar::Bool(false)) => {
                        Some(ActiveScalar::Bool(false))
                    }
                    _ => Some(ActiveScalar::Na),
                },
                // A bool without data is false, as in a run.
                op if op.is_comparison() => Some(ActiveScalar::Bool(false)),
                _ => Some(ActiveScalar::Na),
            };
        }
        let numeric = |value: &ActiveScalar| match value {
            ActiveScalar::Int(value) => Some(*value as f64),
            ActiveScalar::Float(value) => Some(*value),
            _ => None,
        };
        // Two ints compare exactly. An int and a float compare by value, as
        // in the VM: a statically-int expression can hold a float
        // (`7 / 2 * 2` is `7.0`).
        let equality = || match (&lhs, &rhs) {
            (ActiveScalar::Int(lhs), ActiveScalar::Float(rhs)) => {
                pinewasm_num::comparison::eq(*lhs as f64, *rhs)
            }
            (ActiveScalar::Float(lhs), ActiveScalar::Int(rhs)) => {
                pinewasm_num::comparison::eq(*lhs, *rhs as f64)
            }
            (ActiveScalar::Float(lhs), ActiveScalar::Float(rhs)) => {
                pinewasm_num::comparison::eq(*lhs, *rhs)
            }
            _ => lhs == rhs,
        };
        match op {
            BinOp::And | BinOp::Or => match (lhs, rhs) {
                (ActiveScalar::Bool(lhs), ActiveScalar::Bool(rhs)) => {
                    Some(ActiveScalar::Bool(if op == BinOp::And {
                        lhs && rhs
                    } else {
                        lhs || rhs
                    }))
                }
                _ => None,
            },
            BinOp::Eq => Some(ActiveScalar::Bool(equality())),
            BinOp::Ne => Some(ActiveScalar::Bool(!equality())),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let result = match (&lhs, &rhs) {
                    (ActiveScalar::Int(lhs), ActiveScalar::Int(rhs)) => match op {
                        BinOp::Lt => lhs < rhs,
                        BinOp::Le => lhs <= rhs,
                        BinOp::Gt => lhs > rhs,
                        BinOp::Ge => lhs >= rhs,
                        _ => unreachable!(),
                    },
                    _ => {
                        let lhs = numeric(&lhs)?;
                        let rhs = numeric(&rhs)?;
                        match op {
                            BinOp::Lt => pinewasm_num::comparison::lt(lhs, rhs),
                            BinOp::Le => pinewasm_num::comparison::le(lhs, rhs),
                            BinOp::Gt => pinewasm_num::comparison::gt(lhs, rhs),
                            BinOp::Ge => pinewasm_num::comparison::ge(lhs, rhs),
                            _ => unreachable!(),
                        }
                    }
                };
                Some(ActiveScalar::Bool(result))
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => match (lhs, rhs) {
                (ActiveScalar::Int(lhs), ActiveScalar::Int(rhs)) => {
                    let value = match op {
                        BinOp::Add => lhs.checked_add(rhs),
                        BinOp::Sub => lhs.checked_sub(rhs),
                        BinOp::Mul => lhs.checked_mul(rhs),
                        // int / int keeps its fraction (the analyzer
                        // types it float and promotes both sides, so this is
                        // only reachable for a hand-built expression).
                        BinOp::Div => {
                            let value = lhs as f64 / rhs as f64;
                            return Some(if value.is_finite() {
                                ActiveScalar::Float(value)
                            } else {
                                ActiveScalar::Na
                            });
                        }
                        BinOp::Rem => lhs.checked_rem(rhs),
                        _ => unreachable!(),
                    };
                    Some(value.map_or(ActiveScalar::Na, ActiveScalar::Int))
                }
                (ActiveScalar::String(lhs), ActiveScalar::String(rhs)) if op == BinOp::Add => {
                    let length = lhs.len().checked_add(rhs.len())?;
                    if length > MAX_INPUT_ACTIVE_STRING_BYTES {
                        return Some(ActiveScalar::Na);
                    }
                    Some(ActiveScalar::String(lhs + &rhs))
                }
                (lhs, rhs) => {
                    let lhs = numeric(&lhs)?;
                    let rhs = numeric(&rhs)?;
                    let value = match op {
                        BinOp::Add => lhs + rhs,
                        BinOp::Sub => lhs - rhs,
                        BinOp::Mul => lhs * rhs,
                        BinOp::Div => lhs / rhs,
                        BinOp::Rem => lhs % rhs,
                        _ => unreachable!(),
                    };
                    Some(if value.is_finite() {
                        ActiveScalar::Float(value)
                    } else {
                        ActiveScalar::Na
                    })
                }
            },
        }
    }

    pub(super) fn ungroup_expr(mut expr: &ast::Expr) -> &ast::Expr {
        while let ast::Expr::Group { inner, .. } = expr {
            expr = inner;
        }
        expr
    }

    /// Analyze and fold a scalar const expression without leaking any
    /// metadata-only lowering statements into the executable program. This is
    /// the shared path for every const argument of `input.*`:
    /// literals are merely the simplest case; const aliases, arithmetic,
    /// string concatenation, `timestamp(...)`, and const color constructors
    /// are valid too. A value with `input`, `simple`, or `series` qualification
    /// deliberately does not fold.
    pub(crate) fn eval_const_input_expr(&mut self, expr: &ast::Expr) -> Option<InputValue> {
        self.eval_const_input_expr_typed(expr).0
    }

    /// [`Self::eval_const_input_expr`] for a setting that must be a whole
    /// number. A statically-int expression can fold to a fractional value
    /// (`7 / 2` is `3.5`); such a setting takes its whole part, as an
    /// int. A float-typed expression is returned unchanged for the caller to
    /// reject.
    pub(crate) fn eval_const_int_setting(&mut self, expr: &ast::Expr) -> Option<InputValue> {
        match self.eval_const_input_expr_typed(expr) {
            (Some(InputValue::Float(value)), true) => {
                let whole = value.trunc();
                (whole >= i64::MIN as f64 && whole < i64::MAX as f64)
                    .then_some(InputValue::Int(whole as i64))
            }
            (value, _) => value,
        }
    }

    /// The folded value, and whether the expression is statically int.
    fn eval_const_input_expr_typed(&mut self, expr: &ast::Expr) -> (Option<InputValue>, bool) {
        let (value, ty, _) = self.eval_const_input_expr_checked(expr);
        (value, ty == Type::Int)
    }

    /// [`Self::eval_const_input_expr`] that also returns the analyzed type and
    /// qualifier, so a caller can say *why* an argument did not fold (a wrong
    /// type is `E0205`, a too-strong qualifier `E0206`) without analyzing the
    /// expression a second time and duplicating its own diagnostics.
    pub(crate) fn eval_const_input_expr_checked(
        &mut self,
        expr: &ast::Expr,
    ) -> (Option<InputValue>, Type, Qualifier) {
        self.long_const_string_reported = false;
        self.const_input_property_transparencies
            .remove(&expr.span());
        let saved_pending = std::mem::take(&mut self.pending_stmts);
        let input_count = self.inputs.len();
        let hir = self.analyze_expr(expr);
        // This expression is discarded after the fixed manifest value is folded.
        self.defer_temporal_fixedness_at(&hir, "constant metadata", "value", expr.span());
        let _metadata_only = std::mem::replace(&mut self.pending_stmts, saved_pending);
        // Internal formatting, display, ticker and merge options use the string wire lane.
        // They must not be inferred as generic/string input defaults.
        if hir.ty.is_text_format()
            || hir.ty.is_plot_display()
            || hir.ty.is_ticker_option()
            || hir.ty.is_merge_mode()
        {
            return (None, hir.ty, hir.qualifier);
        }
        // Nor may the styles of `plot()` and `hline()`.
        if hir.ty.is_output_style() {
            return (None, hir.ty, hir.qualifier);
        }
        let found = self.limited_qualifier(&hir, Qualifier::Const);
        if found != Qualifier::Const {
            // A nested input declaration is not a const expression. The outer
            // declaration will fail, so do not leave an unreachable manifest
            // entry behind.
            self.inputs.truncate(input_count);
            return (None, hir.ty, found);
        }
        if hir.ty == Type::Color {
            if let Some(t) = self.const_color_transparency(&hir) {
                self.const_input_property_transparencies
                    .insert(expr.span(), t);
            }
        }
        let value = self.const_input_value_from_hir(&hir);
        if value.is_none() && self.report_long_const_string(&hir, expr.span()) {
            self.long_const_string_reported = true;
            return (None, Type::Error, hir.qualifier);
        }
        (value, hir.ty, hir.qualifier)
    }

    /// Whether `expr` is one constant text, also through a variable that is
    /// declared `simple` or `series`.
    pub(crate) fn is_const_text(&self, expr: &HirExpr) -> bool {
        expr.ty == Type::String
            && (expr.qualifier == Qualifier::Const
                || matches!(expr.kind, HirExprKind::ReadVar { symbol, offset: 0 }
                    if self.widened_const_texts.contains(&symbol)))
    }

    /// Remember the compile-time value of `value` for later reads of
    /// `symbol`, or that only a long constant string keeps it from having one.
    pub(crate) fn keep_const_input_value(&mut self, symbol: SymbolId, value: &HirExpr) {
        if self.reads_text_call(value) {
            self.values_from_text_calls.insert(symbol);
        }
        let value = self.fold_const(value);
        self.keep_folded(symbol, value);
    }

    /// [`Self::keep_const_input_value`] for a value that is already folded.
    pub(crate) fn keep_folded(&mut self, symbol: SymbolId, value: Result<ConstValue, Unfolded>) {
        match value {
            Ok(value) => {
                self.const_input_values.insert(symbol, value);
            }
            Err(Unfolded::LongString) => {
                self.long_const_strings.insert(symbol);
            }
            Err(Unfolded::Other) => {}
        }
    }

    /// Report a value that is needed at compile time and lacks a long constant
    /// string. Returns whether it reported.
    pub(crate) fn report_long_const_string(&mut self, expr: &HirExpr, span: Span) -> bool {
        let long = match self.fold_const(expr) {
            Err(why) => why == Unfolded::LongString,
            // It is known, but its text could not be copied.
            Ok(value) => {
                self.const_text_is_spent() && self.text_to_copy(expr, &value) > SMALL_CONST_TEXT
            }
        };
        if long && (self.const_text_is_spent() || self.call_text_is_spent()) {
            self.error_for_spent_const_text(
                span,
                "this value must be known at compile time; use fewer or shorter strings",
            );
        } else if long {
            self.error(
                codes::E0205,
                format!("constant string is longer than the {MAX_STRING_CHARS} characters of a string or the {MAX_INPUT_ACTIVE_STRING_BYTES} bytes the compiler can make"),
                span,
                "this value must be known at compile time; use a shorter string",
            );
        }
        long
    }

    fn error_for_spent_const_text(&mut self, span: Span, label: &str) {
        self.error(
            codes::E0205,
            format!("the script needs more than the {MAX_CONST_TEXT_PER_SCRIPT} bytes of text that the compiler can make and copy"),
            span,
            label,
        );
    }

    /// Count `bytes` of constant text that the compiler is about to make
    /// ([`MAX_CONST_TEXT_PER_SCRIPT`]). Returns whether it may: after the first
    /// text that does not fit, it makes only small ones.
    pub(crate) fn make_const_text(&self, bytes: usize) -> bool {
        if bytes <= SMALL_CONST_TEXT || self.small_text_only.get() {
            return bytes <= SMALL_CONST_TEXT;
        }
        self.const_text
            .set(self.const_text.get().saturating_add(bytes));
        !self.const_text_is_spent()
    }

    /// Count a copy of `bytes` of text that the program needs for the expression
    /// at `span`. Returns whether it may have it. The first one that it may not have
    /// is an error, and stops the expansion of functions as too many statements do:
    /// each further call would want its copies too. A caller that can go on with
    /// the text does, because without it other code would be reported as well.
    pub(crate) fn copy_const_text(&mut self, bytes: usize, span: Span) -> bool {
        let label = "the program needs one more copy of a text or a list of options for this; use fewer or shorter ones";
        self.copy_text(bytes, span, label)
    }

    /// [`Self::copy_const_text`] for what each value of a request holds: its symbol and
    /// timeframe, by name or as the tree that the run works them out from.
    pub(crate) fn copy_request_text(&mut self, bytes: usize, span: Span) -> bool {
        let label = "each requested value holds the symbol and the timeframe, or how the run works them out; request fewer values, or choose among fewer symbols";
        self.copy_text(bytes, span, label)
    }

    /// [`Self::copy_const_text`] for the titles that `str.tostring` chooses among.
    pub(crate) fn copy_enum_choices(&mut self, bytes: usize, span: Span) -> bool {
        let label = format!("each title of the enum is a branch of the program here and counts for {ENUM_CHOICE_BYTES} bytes besides its text; convert fewer values, or use an enum with fewer members");
        self.copy_text(bytes, span, &label)
    }

    fn copy_text(&mut self, bytes: usize, span: Span, label: &str) -> bool {
        let fits = self.make_const_text(bytes);
        if !fits && !std::mem::replace(&mut self.expansion_aborted, true) {
            self.error_for_spent_const_text(span, label);
        }
        fits
    }

    fn const_text_is_spent(&self) -> bool {
        self.const_text.get() > MAX_CONST_TEXT_PER_SCRIPT
    }

    /// [`Self::make_const_text`] for the text that a call of a text function reads
    /// and makes.
    fn take_call_text(&self, bytes: usize) -> bool {
        if bytes <= SMALL_CONST_TEXT || self.small_text_only.get() {
            return bytes <= SMALL_CONST_TEXT;
        }
        self.call_text
            .set(self.call_text.get().saturating_add(bytes));
        !self.call_text_is_spent()
    }

    fn call_text_is_spent(&self) -> bool {
        self.call_text.get() > MAX_CONST_TEXT_PER_SCRIPT
    }

    /// The bytes of text that a copy of `value`, the value of `expr`, takes in
    /// the program. A literal counts nothing: the source bounds those.
    fn text_to_copy(&self, expr: &HirExpr, value: &ConstValue) -> usize {
        match value {
            ConstValue::String(_) if matches!(expr.kind, HirExprKind::ConstString(_)) => 0,
            ConstValue::String(text) => text.as_str().len(),
            ConstValue::Enum { name, index } => {
                let members = self.enum_members(name);
                members
                    .get(*index as usize)
                    .map_or(0, |member| enum_member_text(name, member))
            }
            _ => 0,
        }
    }

    /// The members of the enum `name`, in their order.
    pub(crate) fn enum_members(&self, name: &str) -> &[EnumVariantInfo] {
        self.enums.get(name).map_or(&[], |info| &info.variants)
    }

    /// The compile-time value of `expr` for the program, which holds a copy of
    /// its text. Without one for that copy it is unknown, as a string that is
    /// too long to join is ([`Self::report_long_const_string`]).
    pub(crate) fn const_input_value_from_hir(&self, expr: &HirExpr) -> Option<InputValue> {
        let value = self.fold_const(expr).ok()?;
        if !self.make_const_text(self.text_to_copy(expr, &value)) {
            return None;
        }
        Some(match value {
            ConstValue::Int(value) => InputValue::Int(value),
            ConstValue::Float(value) => InputValue::Float(value),
            ConstValue::Bool(value) => InputValue::Bool(value),
            ConstValue::String(text) => InputValue::String(text.to_string()),
            ConstValue::Color { r, g, b, t } => InputValue::Color { r, g, b, t },
            ConstValue::Enum { name, index } => {
                let member = self.enum_members(&name).get(index as usize)?;
                member.input_value(&name, index)
            }
        })
    }

    /// Fold a const-qualified HIR expression to its compile-time value, or tell
    /// why it has none. This also powers propagation through ordinary `=`
    /// aliases. Keeping the fold on typed HIR means Pine's normal type/qualifier
    /// rules run first and prevents accidental widening from const to
    /// input/simple/series.
    pub(crate) fn fold_const(&self, expr: &HirExpr) -> Result<ConstValue, Unfolded> {
        use Unfolded::{LongString, Other};
        if expr.qualifier != Qualifier::Const {
            return Err(Other);
        }
        let value = match &expr.kind {
            HirExprKind::ConstInt(value) => {
                if let Type::Enum(name) = &expr.ty {
                    let index = usize::try_from(*value).map_err(|_| Other)?;
                    self.enum_members(name)
                        .get(index)
                        .map(|_| ConstValue::Enum {
                            name: name.clone(),
                            index: index as u32,
                        })
                } else {
                    Some(ConstValue::Int(*value))
                }
            }
            HirExprKind::ConstFloat(value) => finite_float(*value),
            HirExprKind::ConstBool(value) => Some(ConstValue::Bool(*value)),
            HirExprKind::ConstString(text) => Some(ConstValue::String(text.clone())),
            HirExprKind::ConstColor { r, g, b, t } => Some(ConstValue::Color {
                r: *r,
                g: *g,
                b: *b,
                t: *t,
            }),
            HirExprKind::ReadVar { symbol, offset: 0 } => {
                let value = self.const_input_values.get(symbol);
                if value.is_none() && self.long_const_strings.contains(symbol) {
                    return Err(LongString);
                }
                value.cloned()
            }
            HirExprKind::IntToFloat(inner) => {
                numeric(&self.fold_const(inner)?).and_then(finite_float)
            }
            HirExprKind::Unary { op, operand } => match (op, self.fold_const(operand)?) {
                (UnOp::Neg, ConstValue::Int(value)) => value.checked_neg().map(ConstValue::Int),
                (UnOp::Neg, ConstValue::Float(value)) => finite_float(-value),
                (UnOp::Not, ConstValue::Bool(value)) => Some(ConstValue::Bool(!value)),
                _ => None,
            },
            HirExprKind::Binary { op: BinOp::Add, .. } if expr.ty == Type::String => {
                return self.fold_const_join(expr);
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                let lhs = self.fold_const(lhs);
                if lhs == Err(Other) {
                    return Err(Other);
                }
                match (lhs, self.fold_const(rhs)) {
                    (Ok(lhs), Ok(rhs)) if !self.may_compare(&lhs, &rhs) => {
                        return Err(LongString);
                    }
                    (Ok(lhs), Ok(rhs)) => Self::fold_const_binary(*op, lhs, rhs),
                    (_, Err(Other)) => None,
                    _ => return Err(LongString),
                }
            }
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } => match self.fold_const(cond) {
                Ok(ConstValue::Bool(true)) => return self.fold_const(then_e),
                Ok(ConstValue::Bool(false)) => return self.fold_const(else_e),
                Ok(_) | Err(Other) => None,
                // Either branch could be the one.
                Err(LongString) => {
                    let mut branches = [then_e, else_e].into_iter();
                    if branches.any(|branch| self.fold_const(branch) != Err(Other)) {
                        return Err(LongString);
                    }
                    None
                }
            },
            HirExprKind::CallPure { func, args } => return self.fold_const_call(*func, args),
            _ => None,
        };
        value.ok_or(Other)
    }

    /// Whether the compiler may tell the two values apart. That reads both texts
    /// where they are of one length, so it counts like making one.
    fn may_compare(&self, lhs: &ConstValue, rhs: &ConstValue) -> bool {
        match (lhs, rhs) {
            (ConstValue::String(lhs), ConstValue::String(rhs)) if !lhs.is_shared_with(rhs) => {
                let bytes = lhs.as_str().len();
                bytes != rhs.as_str().len() || self.make_const_text(bytes)
            }
            _ => true,
        }
    }

    /// The text of a chain of `+`, joined at once: each step would copy all that
    /// is to its left again.
    #[inline(never)]
    fn fold_const_join(&self, expr: &HirExpr) -> Result<ConstValue, Unfolded> {
        let mut terms = Vec::new();
        let mut rest = expr;
        while let HirExprKind::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
        } = &rest.kind
        {
            terms.push(&**rhs);
            rest = lhs;
        }
        terms.push(rest);
        let mut texts = Vec::with_capacity(terms.len());
        let mut long = false;
        for term in terms.into_iter().rev() {
            match self.fold_const(term) {
                Ok(ConstValue::String(text)) => texts.push(text),
                Err(Unfolded::LongString) => long = true,
                Ok(_) | Err(Unfolded::Other) => return Err(Unfolded::Other),
            }
        }
        // `b = a + a` doubles the length with each line. A longer string is left
        // to the run, under the run's own string budget.
        let bytes: usize = texts.iter().map(|text| text.as_str().len()).sum();
        if long || bytes > MAX_INPUT_ACTIVE_STRING_BYTES || !self.make_const_text(bytes) {
            return Err(Unfolded::LongString);
        }
        let mut joined = String::with_capacity(bytes);
        joined.extend(texts.iter().map(Text::as_str));
        Ok(ConstValue::String(joined.into()))
    }

    /// [`Self::fold_const`] for a call of a pure built-in function.
    #[inline(never)]
    fn fold_const_call(&self, func: PureFunc, args: &[HirExpr]) -> Result<ConstValue, Unfolded> {
        if func == PureFunc::ColorTFloat {
            // `color.t` of a constant color was refused where it is called.
            let color = args.first().ok_or(Unfolded::Other)?;
            let transparency = self.const_color_transparency(color);
            return transparency.and_then(finite_float).ok_or(Unfolded::Other);
        }
        let is_text_call = Self::folds_text_call(func);
        if !is_text_call && !Self::folds_pure_call(func) {
            return Err(Unfolded::Other);
        }
        let mut values = Vec::with_capacity(args.len());
        let mut long = false;
        for arg in args {
            match self.fold_const(arg) {
                Ok(value) => values.push(value),
                Err(Unfolded::LongString) => long = true,
                // The two arguments that may be `na` where the call gives a text.
                Err(Unfolded::Other) => values.push(match (func, values.len()) {
                    (PureFunc::StrTrim, 0) if self.is_known_missing(arg) => {
                        ConstValue::String(String::new().into())
                    }
                    (PureFunc::StrSubstring, 1) if self.is_known_missing(arg) => ConstValue::Int(0),
                    _ => return Err(Unfolded::Other),
                }),
            }
        }
        if long {
            return Err(Unfolded::LongString);
        }
        if is_text_call {
            return self.fold_const_text_call(func, &values);
        }
        Self::fold_const_pure_call(func, &values).ok_or(Unfolded::Other)
    }

    /// Fold a call of a text function over its folded arguments, with the code that
    /// the run uses. A call that gives `na` or an error in the run has no value here.
    #[inline(never)]
    fn fold_const_text_call(
        &self,
        func: PureFunc,
        values: &[ConstValue],
    ) -> Result<ConstValue, Unfolded> {
        use Unfolded::{LongString, Other};
        let text = |index: usize| match values.get(index) {
            Some(ConstValue::String(text)) => Ok(text.as_str()),
            _ => Err(Other),
        };
        let number = |index: usize| values.get(index).and_then(numeric).ok_or(Other);
        if func == PureFunc::StrTostring {
            // `string(x)` of a string is that string. Any other is not a const string.
            return match values {
                [value @ ConstValue::String(_)] => Ok(value.clone()),
                _ => Err(Other),
            };
        }
        // Count the work before anything is read or made.
        let read: usize = values
            .iter()
            .map(|value| match value {
                ConstValue::String(text) => text.as_str().len(),
                _ => 0,
            })
            .sum();
        let bytes = if func == PureFunc::StrRepeat {
            let separator = if values.len() > 2 { text(2)? } else { "" };
            let made = text_functions::repeated_len(text(0)?, number(1)?, separator);
            if made > MAX_INPUT_ACTIVE_STRING_BYTES {
                return Err(LongString);
            }
            made.max(read)
        } else {
            read
        };
        // The run stops where a text has more characters than a string can hold.
        let too_long = |value: &ConstValue| match value {
            ConstValue::String(text) => exceeds_string_limit(text.as_str()),
            _ => false,
        };
        if !self.take_call_text(bytes) || values.iter().any(too_long) {
            return Err(LongString);
        }
        let made = match func {
            PureFunc::StrUpper => text_functions::upper(text(0)?),
            PureFunc::StrLower => text_functions::lower(text(0)?),
            PureFunc::StrTrim => text_functions::trim(text(0)?).to_owned(),
            PureFunc::StrRepeat => {
                let separator = if values.len() > 2 { text(2)? } else { "" };
                text_functions::repeat(text(0)?, number(1)?, separator).ok_or(Other)?
            }
            PureFunc::StrReplace => {
                text_functions::replace_nth(text(0)?, text(1)?, text(2)?, number(3)?)
                    .ok_or(Other)?
            }
            PureFunc::StrSubstring => {
                let end = (values.len() > 2).then(|| number(2)).transpose()?;
                text_functions::substring(text(0)?, number(1)?, end).map_err(|_| Other)?
            }
            PureFunc::StrLength => return Ok(ConstValue::Int(text_functions::length(text(0)?))),
            PureFunc::StrPos => {
                let position = text_functions::position(text(0)?, text(1)?);
                return position.map(ConstValue::Int).ok_or(Other);
            }
            PureFunc::StrContains => return Ok(ConstValue::Bool(text(0)?.contains(text(1)?))),
            PureFunc::StrStartswith => {
                return Ok(ConstValue::Bool(text(0)?.starts_with(text(1)?)));
            }
            PureFunc::StrEndswith => return Ok(ConstValue::Bool(text(0)?.ends_with(text(1)?))),
            PureFunc::StrTonumber => {
                let number = text_functions::parse_number(text(0)?);
                return number.and_then(finite_float).ok_or(Other);
            }
            _ => return Err(Other),
        };
        if made.len() > MAX_INPUT_ACTIVE_STRING_BYTES || exceeds_string_limit(&made) {
            return Err(LongString);
        }
        Ok(ConstValue::String(made.into()))
    }

    /// Fold a binary operation over two folded operands.
    ///
    /// Kept out of [`Self::fold_const`], which recurses once per level of the
    /// expression: only the operands are held across that recursion.
    #[inline(never)]
    pub(crate) fn fold_const_binary(
        op: BinOp,
        lhs: ConstValue,
        rhs: ConstValue,
    ) -> Option<ConstValue> {
        match op {
            BinOp::Add => match (&lhs, &rhs) {
                (ConstValue::Int(lhs), ConstValue::Int(rhs)) => {
                    lhs.checked_add(*rhs).map(ConstValue::Int)
                }
                _ => finite_float(numeric(&lhs)? + numeric(&rhs)?),
            },
            BinOp::Sub => match (&lhs, &rhs) {
                (ConstValue::Int(lhs), ConstValue::Int(rhs)) => {
                    lhs.checked_sub(*rhs).map(ConstValue::Int)
                }
                _ => finite_float(numeric(&lhs)? - numeric(&rhs)?),
            },
            BinOp::Mul => match (&lhs, &rhs) {
                (ConstValue::Int(lhs), ConstValue::Int(rhs)) => {
                    lhs.checked_mul(*rhs).map(ConstValue::Int)
                }
                _ => finite_float(numeric(&lhs)? * numeric(&rhs)?),
            },
            // int / int keeps its fraction, like every other
            // division (the analyzer types it float).
            BinOp::Div => finite_float(numeric(&lhs)? / numeric(&rhs)?),
            BinOp::Rem => match (&lhs, &rhs) {
                (ConstValue::Int(lhs), ConstValue::Int(rhs)) => {
                    lhs.checked_rem(*rhs).map(ConstValue::Int)
                }
                _ => finite_float(numeric(&lhs)? % numeric(&rhs)?),
            },
            // Two ints compare exactly. An int and a float compare
            // by value, as in the VM: a statically-int expression
            // can hold a float (`7 / 2 * 2` is `7.0`).
            BinOp::Eq | BinOp::Ne => {
                let equal = match (&lhs, &rhs) {
                    (ConstValue::Int(_) | ConstValue::Float(_), ConstValue::Float(_))
                    | (ConstValue::Float(_), ConstValue::Int(_)) => {
                        pinewasm_num::comparison::eq(numeric(&lhs)?, numeric(&rhs)?)
                    }
                    _ => lhs == rhs,
                };
                Some(ConstValue::Bool(equal == (op == BinOp::Eq)))
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let result = match (&lhs, &rhs) {
                    (ConstValue::Int(lhs), ConstValue::Int(rhs)) => match op {
                        BinOp::Lt => lhs < rhs,
                        BinOp::Le => lhs <= rhs,
                        BinOp::Gt => lhs > rhs,
                        BinOp::Ge => lhs >= rhs,
                        _ => unreachable!(),
                    },
                    _ => {
                        let lhs = numeric(&lhs)?;
                        let rhs = numeric(&rhs)?;
                        match op {
                            BinOp::Lt => pinewasm_num::comparison::lt(lhs, rhs),
                            BinOp::Le => pinewasm_num::comparison::le(lhs, rhs),
                            BinOp::Gt => pinewasm_num::comparison::gt(lhs, rhs),
                            BinOp::Ge => pinewasm_num::comparison::ge(lhs, rhs),
                            _ => unreachable!(),
                        }
                    }
                };
                Some(ConstValue::Bool(result))
            }
            BinOp::And | BinOp::Or => match (lhs, rhs) {
                (ConstValue::Bool(lhs), ConstValue::Bool(rhs)) => {
                    Some(ConstValue::Bool(if op == BinOp::And {
                        lhs && rhs
                    } else {
                        lhs || rhs
                    }))
                }
                _ => None,
            },
        }
    }

    /// Fold a pure built-in call over its folded arguments, for
    /// [`Self::fold_const_call`]; `None` for a function that is not folded.
    #[inline(never)]
    fn fold_const_pure_call(func: PureFunc, values: &[ConstValue]) -> Option<ConstValue> {
        if !Self::folds_pure_call(func) {
            return None;
        }
        match func {
            PureFunc::MathAbs => match values.first()? {
                ConstValue::Int(value) => value.checked_abs().map(ConstValue::Int),
                value => finite_float(numeric(value)?.abs()),
            },
            PureFunc::MathMin | PureFunc::MathMax
                if values
                    .iter()
                    .all(|value| matches!(value, ConstValue::Int(_))) =>
            {
                let numbers = values.iter().filter_map(|value| match value {
                    ConstValue::Int(value) => Some(*value),
                    _ => None,
                });
                let number = if func == PureFunc::MathMin {
                    numbers.min()
                } else {
                    numbers.max()
                };
                number.map(ConstValue::Int)
            }
            PureFunc::MathMin | PureFunc::MathMax => {
                let numbers = values.iter().map(numeric).collect::<Option<Vec<_>>>()?;
                let pick = if func == PureFunc::MathMin {
                    f64::min
                } else {
                    f64::max
                };
                finite_float(numbers.into_iter().reduce(pick)?)
            }
            PureFunc::MathSqrt => finite_float(numeric(values.first()?)?.sqrt()),
            PureFunc::MathSin => finite_float(pinewasm_num::raw::sin(numeric(values.first()?)?)),
            PureFunc::ColorNew => {
                let ConstValue::Color { r, g, b, .. } = values.first()? else {
                    return None;
                };
                let transparency = numeric(values.get(1)?)?.clamp(0.0, 100.0);
                Some(ConstValue::Color {
                    r: *r,
                    g: *g,
                    b: *b,
                    t: transparency,
                })
            }
            PureFunc::ColorRgb => {
                let channel = |index: usize, max: f64| {
                    Some(numeric(values.get(index)?)?.round().clamp(0.0, max) as u8)
                };
                Some(ConstValue::Color {
                    r: channel(0, 255.0)?,
                    g: channel(1, 255.0)?,
                    b: channel(2, 255.0)?,
                    t: numeric(values.get(3)?)?.clamp(0.0, 100.0),
                })
            }
            PureFunc::ColorFromGradient => {
                let value = numeric(values.first()?)?;
                let bottom_value = numeric(values.get(1)?)?;
                let top_value = numeric(values.get(2)?)?;
                let rgba = |index: usize| match values.get(index)? {
                    ConstValue::Color { r, g, b, t } => Some((*r, *g, *b, *t)),
                    _ => None,
                };
                let bottom = rgba(3)?;
                let top = rgba(4)?;
                let fraction = if top_value == bottom_value {
                    1.0
                } else {
                    ((value - bottom_value) / (top_value - bottom_value)).clamp(0.0, 1.0)
                };
                let interpolate = |from: u8, to: u8| {
                    (f64::from(from) + (f64::from(to) - f64::from(from)) * fraction).round() as u8
                };
                Some(ConstValue::Color {
                    r: interpolate(bottom.0, top.0),
                    g: interpolate(bottom.1, top.1),
                    b: interpolate(bottom.2, top.2),
                    t: bottom.3 + (top.3 - bottom.3) * fraction,
                })
            }
            PureFunc::ColorRFloat
            | PureFunc::ColorGFloat
            | PureFunc::ColorBFloat
            | PureFunc::ColorTFloat => {
                let ConstValue::Color { r, g, b, t } = values.first()? else {
                    return None;
                };
                finite_float(match func {
                    PureFunc::ColorRFloat => f64::from(*r),
                    PureFunc::ColorGFloat => f64::from(*g),
                    PureFunc::ColorBFloat => f64::from(*b),
                    _ => *t,
                })
            }
            PureFunc::Timestamp => Self::const_timestamp(values, 0),
            PureFunc::TimestampExchange => None,
            PureFunc::TimestampTz => {
                let ConstValue::String(timezone) = values.first()? else {
                    return None;
                };
                // A timezone PineWASM does not know is not folded;
                // the interpreter stops on it.
                let ConstValue::Int(local) = Self::const_timestamp(values.get(1..7)?, 0)? else {
                    return None;
                };
                const MARGIN: i64 = 2 * 86_400_000;
                if local <= i64::MIN + MARGIN || local >= i64::MAX - MARGIN {
                    return None;
                }
                let zone = pinewasm_tz::resolve(timezone.as_str())?;
                Some(ConstValue::Int(Self::utc_from_local_ms(&zone, local)))
            }
            PureFunc::CastInt => match values.first()? {
                ConstValue::Int(value) => Some(ConstValue::Int(*value)),
                ConstValue::Float(value) => Some(ConstValue::Int(*value as i64)),
                _ => None,
            },
            PureFunc::CastFloat => finite_float(numeric(values.first()?)?),
            PureFunc::CastBool => match values.first()? {
                ConstValue::Bool(value) => Some(ConstValue::Bool(*value)),
                ConstValue::Int(value) => Some(ConstValue::Bool(*value != 0)),
                ConstValue::Float(value) => Some(ConstValue::Bool(*value != 0.0)),
                _ => None,
            },
            PureFunc::CastColor => match values.first()? {
                value @ ConstValue::Color { .. } => Some(value.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether [`Self::fold_const_text_call`] folds calls of `func`: the text
    /// functions that give a const value for const arguments.
    fn folds_text_call(func: PureFunc) -> bool {
        matches!(
            func,
            PureFunc::StrUpper
                | PureFunc::StrLower
                | PureFunc::StrTrim
                | PureFunc::StrRepeat
                | PureFunc::StrReplace
                | PureFunc::StrSubstring
                | PureFunc::StrLength
                | PureFunc::StrPos
                | PureFunc::StrContains
                | PureFunc::StrStartswith
                | PureFunc::StrEndswith
                | PureFunc::StrTonumber
                | PureFunc::StrTostring
        )
    }

    /// Whether [`Self::fold_const_pure_call`] folds calls of `func`. Text functions
    /// have a fold of their own ([`Self::folds_text_call`]). Every other pure
    /// function is left to the run, also where all its arguments are constants.
    fn folds_pure_call(func: PureFunc) -> bool {
        matches!(
            func,
            PureFunc::MathAbs
                | PureFunc::MathMin
                | PureFunc::MathMax
                | PureFunc::MathSqrt
                | PureFunc::MathSin
                | PureFunc::ColorNew
                | PureFunc::ColorRgb
                | PureFunc::ColorFromGradient
                | PureFunc::ColorRFloat
                | PureFunc::ColorGFloat
                | PureFunc::ColorBFloat
                | PureFunc::ColorTFloat
                | PureFunc::Timestamp
                | PureFunc::TimestampTz
                | PureFunc::CastInt
                | PureFunc::CastFloat
                | PureFunc::CastBool
                | PureFunc::CastColor
        )
    }

    fn const_timestamp(values: &[ConstValue], timezone_offset_seconds: i64) -> Option<ConstValue> {
        if values.len() != 6 {
            return None;
        }
        let mut fields = [0i64; 6];
        for (field, value) in fields.iter_mut().zip(values) {
            let ConstValue::Int(value) = value else {
                return None;
            };
            *field = *value;
        }
        Self::epoch_ms_from_civil(fields, timezone_offset_seconds).map(ConstValue::Int)
    }

    pub(crate) fn epoch_ms_from_civil(
        fields: [i64; 6],
        timezone_offset_seconds: i64,
    ) -> Option<i64> {
        let [year, month, day, hour, minute, second] = fields;
        let month_zero = month.checked_sub(1)?;
        let year = year.checked_add(month_zero.div_euclid(12))?;
        let month = month_zero.rem_euclid(12) + 1;
        let adjusted_year = if month <= 2 {
            year.checked_sub(1)?
        } else {
            year
        };
        let era = adjusted_year.div_euclid(400);
        let year_of_era = adjusted_year.rem_euclid(400);
        let shifted_month = if month > 2 { month - 3 } else { month + 9 };
        let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        let days = era
            .checked_mul(146_097)?
            .checked_add(day_of_era)?
            .checked_sub(719_468)?;
        let seconds = days
            .checked_mul(86_400)?
            .checked_add(hour.checked_mul(3_600)?)?
            .checked_add(minute.checked_mul(60)?)?
            .checked_add(second)?
            .checked_sub(timezone_offset_seconds)?;
        seconds.checked_mul(1_000)
    }

    /// `pinewasm_vm`'s `utc_from_local_ms`: the instant of an
    /// epoch-millisecond wall-clock reading of `zone`.
    pub(crate) fn utc_from_local_ms(zone: &pinewasm_tz::TimeZone<'_>, local: i64) -> i64 {
        zone.utc_from_local(local.div_euclid(1000))
            .saturating_mul(1000)
            .saturating_add(local.rem_euclid(1000))
    }

    /// Evaluate one input argument as a compile-time constant of the kind's
    /// value type. For [`InputKind::Source`] the argument must name a builtin
    /// series (`close`, `hl2`, ...). Reports `E0230` and returns `None` on any
    /// violation.
    pub(crate) fn eval_input_value(
        &mut self,
        callee: &str,
        field: &str,
        kind: InputKind,
        arg: &ast::Expr,
    ) -> Option<InputValue> {
        let expr = Self::ungroup_expr(arg);
        // Source and enum defaults carry identity that is not reducible to a
        // scalar manifest value, so retain their dedicated resolution paths.
        if kind == InputKind::Source {
            return match expr {
                ast::Expr::Ident(ident) => self
                    .resolve_input_source_ident(ident)
                    .map(InputValue::Source)
                    .or_else(|| {
                        self.input_type_error(
                            callee,
                            field,
                            "one of open/high/low/close/hl2/hlc3/ohlc4/hlcc4/volume",
                            expr,
                        )
                    }),
                _ => self.input_type_error(
                    callee,
                    field,
                    "one of open/high/low/close/hl2/hlc3/ohlc4/hlcc4/volume",
                    expr,
                ),
            };
        }

        let diagnostic_count = self.diagnostics.mark();
        let value = if matches!(kind, InputKind::Int | InputKind::Time) {
            self.eval_const_int_setting(arg)
        } else {
            self.eval_const_input_expr(arg)
        };
        if value.is_none() && self.diagnostics.errors_since(diagnostic_count) {
            return None;
        }
        match kind {
            InputKind::Int => match value {
                Some(value @ InputValue::Int(_)) => Some(value),
                _ => self.input_type_error(callee, field, "a const int expression", expr),
            },
            InputKind::Float | InputKind::Price => match value {
                Some(InputValue::Int(value)) => Some(InputValue::Float(value as f64)),
                Some(value @ InputValue::Float(_)) => Some(value),
                _ => self.input_type_error(callee, field, "a const numeric expression", expr),
            },
            InputKind::Bool => match value {
                Some(value @ InputValue::Bool(_)) => Some(value),
                _ => self.input_type_error(callee, field, "a const bool expression", expr),
            },
            InputKind::String => match value {
                Some(value @ InputValue::String(_)) => Some(value),
                _ => self.input_type_error(callee, field, "a const string expression", expr),
            },
            InputKind::Color => match value {
                Some(value @ InputValue::Color { .. }) => Some(value),
                _ => self.input_type_error(callee, field, "a const color expression", expr),
            },
            InputKind::Time => match value {
                Some(value @ InputValue::Int(_)) => Some(value),
                _ => self.input_type_error(
                    callee,
                    field,
                    "a const int expression (epoch milliseconds)",
                    expr,
                ),
            },
            InputKind::Enum => match value {
                Some(value @ InputValue::Enum { .. }) => Some(value),
                _ => self.input_type_error(
                    callee,
                    field,
                    "a const member of a declared enum, e.g. MyEnum.first",
                    expr,
                ),
            },
            InputKind::Source => unreachable!("source handled before const folding"),
        }
    }

    /// Resolve an `input.source` default/override name to a [`BuiltinSeries`].
    /// The eight price series and `volume` are the eligible builtins. Compound
    /// sources are first-class [`BuiltinSeries`] variants; no source is
    /// approximated by a different lane, and time/bool/context series are
    /// rejected.
    pub(crate) fn resolve_input_source(&self, name: &str) -> Option<BuiltinSeries> {
        self.registry
            .lookup_series(name)
            .filter(|series| series.is_input_source())
    }

    /// Resolve a source default written in the script. A name that a script
    /// variable shadows is not a built-in source. A built-in one is a use of
    /// the built-in, so a later declaration shadowing it is `E0211`.
    fn resolve_input_source_ident(&mut self, ident: &ast::Ident) -> Option<BuiltinSeries> {
        if self.lookup_variable(&ident.name).is_some() {
            return None;
        }
        let series = self.resolve_input_source(&ident.name)?;
        if self.lib_ctx.is_empty() {
            self.builtin_reads
                .entry(ident.name.clone())
                .or_insert(ident.span);
        }
        self.reject_built_in_hidden_by_a_later_library_global(ident);
        Some(series)
    }

    /// Evaluate an `options = [...]` array literal into a value list. Every
    /// element must be a const of the kind's value type.
    pub(crate) fn eval_input_options(
        &mut self,
        callee: &str,
        kind: InputKind,
        arg: &ast::Expr,
    ) -> Option<Vec<InputValue>> {
        let mut expr = arg;
        while let ast::Expr::Group { inner, .. } = expr {
            expr = inner;
        }
        let ast::Expr::Tuple { elements, .. } = expr else {
            self.error(
                codes::E0230,
                format!("`{callee}` argument `options` must be a list, e.g. options=[1, 2, 3]"),
                arg.span(),
                "expected a bracketed list of const values",
            );
            return None;
        };
        let mut values = Vec::with_capacity(elements.len());
        let mut ok = true;
        for element in elements {
            match self.eval_input_value(callee, "options", kind, element) {
                Some(v) => values.push(v),
                None => ok = false,
            }
            // Each of the others would lack its text too, with an error of its own.
            if !ok && (self.const_text_is_spent() || self.call_text_is_spent()) {
                break;
            }
        }
        // A function repeats the list for each call, and a number takes room too.
        let bytes = std::mem::size_of_val(values.as_slice());
        (ok && self.copy_const_text(bytes, arg.span())).then_some(values)
    }

    /// A const string argument (`title`, tooltip/layout fields). `E0230` on a
    /// non-const or wrong-typed expression.
    pub(crate) fn eval_const_string(
        &mut self,
        callee: &str,
        field: &str,
        arg: &ast::Expr,
    ) -> Option<String> {
        let expr = Self::ungroup_expr(arg);
        match self.eval_const_input_expr(arg) {
            Some(InputValue::String(value)) => Some(value),
            None if self.long_const_string_reported => None,
            _ => {
                self.input_type_error(callee, field, "a const string expression", expr);
                None
            }
        }
    }

    /// A const bool argument (`confirm`). `E0230` on a non-const or
    /// wrong-typed expression.
    pub(crate) fn eval_const_bool(
        &mut self,
        callee: &str,
        field: &str,
        arg: &ast::Expr,
    ) -> Option<bool> {
        let expr = Self::ungroup_expr(arg);
        match self.eval_const_input_expr(arg) {
            Some(InputValue::Bool(value)) => Some(value),
            None if self.long_const_string_reported => None,
            _ => {
                self.input_type_error(callee, field, "a const bool expression", expr);
                None
            }
        }
    }

    /// Report an `E0230` input argument type error and return `None`.
    pub(crate) fn input_type_error(
        &mut self,
        callee: &str,
        field: &str,
        expected: &str,
        expr: &ast::Expr,
    ) -> Option<InputValue> {
        self.error(
            codes::E0230,
            format!("`{callee}` argument `{field}` must be {expected}"),
            expr.span(),
            format!("expected {expected}"),
        );
        None
    }

    /// Enforce that an input's default satisfies its declared constraints:
    /// numeric bounds and, for every options-capable kind, membership in the
    /// declared options list. `E0230` on a violation.
    pub(crate) fn check_default_in_constraints(
        &mut self,
        callee: &str,
        defval: &InputValue,
        constraints: &InputConstraints,
        arg: &ast::Expr,
    ) -> bool {
        let as_f64 = |v: &InputValue| match v {
            InputValue::Int(i) => Some(*i as f64),
            InputValue::Float(f) => Some(*f),
            _ => None,
        };
        if let Some(d) = as_f64(defval) {
            if let Some(min) = constraints.min.as_ref().and_then(as_f64) {
                if d < min {
                    self.error(
                        codes::E0230,
                        format!("`{callee}` default {d} is below `minval` {min}"),
                        arg.span(),
                        "the default must be within the declared range",
                    );
                    return false;
                }
            }
            if let Some(max) = constraints.max.as_ref().and_then(as_f64) {
                if d > max {
                    self.error(
                        codes::E0230,
                        format!("`{callee}` default {d} is above `maxval` {max}"),
                        arg.span(),
                        "the default must be within the declared range",
                    );
                    return false;
                }
            }
        }
        if !constraints.options.is_empty()
            && !constraints.options.iter().any(|option| option == defval)
        {
            self.error(
                codes::E0230,
                format!("`{callee}` default is not one of the declared `options`"),
                arg.span(),
                "the default must be one of the options",
            );
            return false;
        }
        true
    }
}

#[cfg(test)]
mod description_limit_tests {
    use super::*;

    fn read(symbol: SymbolId) -> HirExpr {
        HirExpr {
            kind: HirExprKind::ReadVar { symbol, offset: 0 },
            ty: Type::Bool,
            qualifier: Qualifier::Input,
            span: Span::dummy(),
        }
    }

    fn both(lhs: HirExpr, rhs: HirExpr) -> HirExpr {
        HirExpr {
            kind: HirExprKind::Binary {
                op: BinOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            ..read(SymbolId(0))
        }
    }

    /// Each variable reads the one before it twice, so its description would
    /// double. Past the limit only the inputs are kept, and whatever reads
    /// such a variable is past it too.
    #[test]
    fn a_description_past_the_limit_keeps_only_its_inputs() {
        let mut analyzer = Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        );
        let input = HirExpr {
            kind: HirExprKind::ReadInput { input: 7 },
            ..read(SymbolId(0))
        };
        let origin = analyzer.active_origin(&input);
        analyzer.record_active_origin(SymbolId(0), origin, false);
        for step in 1..=20 {
            let previous = read(SymbolId(step - 1));
            let origin = analyzer.active_origin(&both(previous.clone(), previous));
            assert_eq!(origin.inputs, [7], "step {step}");
            // 2^(step + 1) - 1 nodes.
            let nodes = (2usize << step) - 1;
            match &origin.description {
                HostDescription::Complete(described) => {
                    assert_eq!(described.nodes, nodes);
                    assert_eq!(active_expr_nodes(&described.expression), nodes);
                    assert!(nodes <= MAX_DESCRIBED_NODES);
                }
                HostDescription::TooLarge => assert!(nodes > MAX_DESCRIBED_NODES, "step {step}"),
                HostDescription::Unsupported => panic!("step {step} can be described"),
            }
            analyzer.record_active_origin(SymbolId(step), origin, false);
        }
        // A variable that only copies another one shares its description.
        let small = read(SymbolId(3));
        let (HostDescription::Complete(original), HostDescription::Complete(copy)) = (
            &analyzer.input_active_origins[&SymbolId(3)].description,
            analyzer.describe_for_host(&small),
        ) else {
            panic!("a small description is kept");
        };
        assert!(Rc::ptr_eq(original, &copy));
        // Too large is not the same as impossible to describe.
        let large = read(SymbolId(20));
        let unknown = read(SymbolId(99));
        assert_eq!(
            analyzer.describe_for_host(&large),
            HostDescription::TooLarge
        );
        for (lhs, rhs) in [
            (large.clone(), unknown.clone()),
            (unknown.clone(), large.clone()),
        ] {
            assert_eq!(
                analyzer.describe_for_host(&both(lhs, rhs)),
                HostDescription::Unsupported
            );
        }
        assert_eq!(analyzer.active_origin(&both(large, unknown)).inputs, [7]);
    }

    /// Each variable has a description of its own, so the large ones of a script
    /// have a limit together. A small one takes no more than its variable does.
    #[test]
    fn the_large_descriptions_of_a_script_share_one_limit() {
        let mut analyzer = Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        );
        let input = HirExpr {
            kind: HirExprKind::ReadInput { input: 7 },
            ..read(SymbolId(0))
        };
        let origin = analyzer.active_origin(&input);
        analyzer.record_active_origin(SymbolId(0), origin, false);
        for step in 1..=9 {
            let previous = read(SymbolId(step - 1));
            let origin = analyzer.active_origin(&both(previous.clone(), previous));
            analyzer.record_active_origin(SymbolId(step), origin, false);
        }
        let is_complete = |expr: &HirExpr| {
            matches!(
                analyzer.describe_for_host(expr),
                HostDescription::Complete(_)
            )
        };
        // 2,047 nodes each time, after 1,916 for the large ones of the chain.
        let large = both(read(SymbolId(9)), read(SymbolId(9)));
        let described = (0..1_000).take_while(|_| is_complete(&large)).count();
        assert_eq!(
            described,
            (MAX_DESCRIBED_NODES_PER_SCRIPT - 1_916) / 2_047 + 1
        );
        assert_eq!(
            analyzer.describe_for_host(&large),
            HostDescription::TooLarge
        );
        // What was described before stays, and so does what is small.
        assert!(is_complete(&read(SymbolId(9))));
        assert!(is_complete(&both(read(SymbolId(4)), read(SymbolId(4)))));
        assert!(!is_complete(&both(read(SymbolId(5)), read(SymbolId(5)))));
    }

    /// Text counts by its length, so a chain cannot pile up long strings.
    #[test]
    fn long_text_counts_toward_the_limit() {
        let analyzer = Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        );
        let text = |bytes: usize| HirExpr {
            kind: HirExprKind::ConstString("x".repeat(bytes).into()),
            ty: Type::String,
            ..read(SymbolId(0))
        };
        assert!(matches!(
            analyzer.describe_for_host(&text(MAX_INPUT_ACTIVE_STRING_BYTES)),
            HostDescription::Complete(_)
        ));
        let two = both(
            text(MAX_INPUT_ACTIVE_STRING_BYTES),
            text(MAX_INPUT_ACTIVE_STRING_BYTES),
        );
        assert_eq!(analyzer.describe_for_host(&two), HostDescription::TooLarge);
    }
}
