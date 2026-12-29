//! The symbol and the timeframe of `request.security` when they are strings that
//! the run works out: fixed for the run, but not when the script compiles.
//!
//! Such a string travels in the program as a tree
//! ([`pinewasm_hir::request_tree`]) that the VM works out once per run. A string
//! that can change from bar to bar has no tree and is `E0242`.

use pinewasm_hir::request_tree::{
    older_runtimes_follow, request_tree_fits, request_tree_is_supported, BASE_CURRENCY_PREFIX,
    INPUT_TREE_PREFIX, RUN_TREE_PREFIX,
};

use crate::{request_program::Newer, temporal_fixedness::visit_expr, *};

/// The symbol of a request.
pub(crate) enum RequestSymbol {
    /// The chart's own symbol, known when the script compiles.
    Chart,
    /// Another symbol by its name, also when that is the chart's. The host
    /// supplies the series.
    Named(String),
    /// A symbol that the run works out. It can be the chart's.
    WorkedOut {
        /// What stands for the symbol in the request's selector.
        text: String,
        /// The string input that the symbol is. `text` is then its default.
        input: Option<u32>,
    },
}

/// Why the run cannot work out a string.
pub(crate) enum Unworkable {
    /// It can change from bar to bar, or it holds something that the VM cannot
    /// work out ahead of the script.
    NotFixed,
    /// Its tree is over the limits.
    TooLarge,
}

/// A symbol or timeframe that the run works out, in a loop.
#[derive(Debug, Clone)]
pub(crate) struct LoopedArgument {
    /// `symbol` or `timeframe`.
    name: &'static str,
    value: HirExpr,
    /// Newer selector forms also check the variables behind an alias.
    follow_sources: bool,
    span: Span,
}

impl Analyzer<'_> {
    /// What a request reads from `cond ? when_true : when_false` when an arm runs
    /// statements, as one does that calls a function with a parameter. The choice is
    /// stored in a hidden variable then ([`Self::keep_choice_for_requests`]).
    pub(crate) fn describe_choice_for_requests(
        &self,
        cond: &HirExpr,
        when_true: &HirExpr,
        when_false: &HirExpr,
    ) -> HostDescription {
        let choice = Self::select_expr(cond.clone(), when_true.clone(), when_false.clone());
        let mut described = self.describe_request_expr(&choice);
        if let HostDescription::Complete(described) = &mut described {
            Rc::make_mut(described).arm_statements = true;
        }
        described
    }

    /// Let a request follow `chosen`, the hidden variable that such a choice is
    /// stored in, as it follows a `?:` without statements.
    pub(crate) fn keep_choice_for_requests(
        &mut self,
        chosen: &HirExpr,
        described: HostDescription,
    ) {
        if described == HostDescription::Unsupported {
            return;
        }
        if let HirExprKind::ReadVar { symbol, .. } = &chosen.kind {
            self.request_input_expr_origins.insert(*symbol, described);
        }
    }

    /// The tree that the run works the string `expr` out from, as it travels in
    /// the program. `name` is the argument of the request.
    pub(crate) fn worked_out_string(
        &mut self,
        name: &'static str,
        expr: &HirExpr,
        span: Span,
    ) -> Result<String, Unworkable> {
        // String overloads can promote input-only expressions to simple. The
        // qualifier alone is not proof: the tree must hold what the VM knows.
        if expr.ty != Type::String || expr.qualifier == Qualifier::Series {
            return Err(Unworkable::NotFixed);
        }
        if matches!(&expr.kind, HirExprKind::ReadVar { symbol, .. }
            if self.symbols[symbol.0 as usize].persistent
                || self.symbols[symbol.0 as usize].varip)
        {
            return Err(Unworkable::NotFixed);
        }
        let described = match self.describe_request_expr(expr) {
            HostDescription::Complete(described) if !described.active_only => described,
            HostDescription::TooLarge => return Err(Unworkable::TooLarge),
            HostDescription::Complete(_) | HostDescription::Unsupported => {
                return Err(Unworkable::NotFixed)
            }
        };
        let tree = &described.expression;
        let from_inputs = self.request_symbol_input_expr_supported(tree)
            || self.request_timeframe_string_expr_supported(tree);
        if !from_inputs && !request_tree_is_supported(tree, &self.inputs) {
            return Err(Unworkable::NotFixed);
        }
        let prefix = if from_inputs && older_runtimes_follow(tree) {
            INPUT_TREE_PREFIX
        } else {
            RUN_TREE_PREFIX
        };
        let encoded = Self::encode_request_string_expr(prefix, tree).ok_or(Unworkable::TooLarge)?;
        // A choice among constants and inputs can use the values from before
        // the loop. For other expressions, including a choice that executes
        // statements, check all dependencies. A directly reassigned string
        // is checked separately by `note_fixed_security_selector`.
        if !from_inputs || described.arm_statements {
            self.newer_calls.push(Newer::WorkedOut(name, span));
            if self.loop_depth > 0 || self.repeated_operand_depth > 0 {
                self.looped_arguments.push(LoopedArgument {
                    name,
                    value: expr.clone(),
                    follow_sources: true,
                    span,
                });
            }
        }
        Ok(encoded)
    }

    /// `tree` as it travels in the program, or `None` when it is over the limits.
    pub(crate) fn encode_request_string_expr(
        prefix: &str,
        tree: &InputActiveExpr,
    ) -> Option<String> {
        if !request_tree_fits(tree) {
            return None;
        }
        let bytes = serde_json::to_vec(tree).ok()?;
        if bytes.len() > MAX_REQUEST_SELECTOR_BYTES {
            return None;
        }
        let mut encoded = String::with_capacity(prefix.len() + bytes.len() * 2);
        encoded.push_str(prefix);
        for byte in bytes {
            use std::fmt::Write;
            write!(&mut encoded, "{byte:02x}").expect("writing to String cannot fail");
        }
        Some(encoded)
    }

    /// The symbol of a request, or why the run cannot work it out.
    pub(crate) fn request_symbol(
        &mut self,
        symbol: &HirExpr,
        span: Span,
    ) -> Result<RequestSymbol, Unworkable> {
        if self.current_feed_symbol_for_expr(symbol).is_some() {
            return Ok(RequestSymbol::Chart);
        }
        if let Some(name) = self.constant_request_text(symbol) {
            return Ok(RequestSymbol::Named(name.to_string()));
        }
        let input = self
            .input_origin_for_expr(symbol)
            .and_then(|origin| self.inputs.get(origin.input as usize));
        if let Some(InputDecl {
            id,
            defval: InputValue::String(default),
            ..
        }) = input
        {
            return Ok(RequestSymbol::WorkedOut {
                text: default.clone(),
                input: Some(*id),
            });
        }
        let text = match self.chart_basecurrency_suffix_for_expr(symbol) {
            Some(suffix) => format!("{BASE_CURRENCY_PREFIX}{suffix}"),
            None => self.worked_out_string("symbol", symbol, span)?,
        };
        Ok(RequestSymbol::WorkedOut { text, input: None })
    }

    /// Report a symbol or timeframe that the run cannot work out.
    pub(crate) fn refuse_request_string(
        &mut self,
        name: &str,
        why: &Unworkable,
        span: Span,
        example: &str,
    ) {
        let diagnostic = match why {
            Unworkable::NotFixed => Diagnostic::error(
                codes::E0242,
                format!(
                    "`request.security` {name} must be a string that can be worked out before the run"
                ),
            )
            .with_label(span, example)
            .with_note(
                "it can be built from string, int and bool constants and inputs, and from the \
                 `timeframe.*` and `syminfo.*` strings, ints and bools that are the same on every \
                 bar, with `+`, `-`, `*`, `%`, comparisons, `and`, `or`, `not`, `?:`, \
                 `str.tostring` of an int, `math.max`, `math.min`, `timeframe.in_seconds` and \
                 `timeframe.from_seconds`",
            )
            .with_note(
                "a variable in it is followed when it is declared with `=` and not changed \
                 before the request; a `var`, a `series` variable, a tuple and an `if` value are \
                 not always followed",
            )
            .with_note(
                "a `switch` is followed when each arm is a single value and it holds only \
                 constants and inputs, with operators, `math.max` and `math.min`; write any other \
                 choice with `?:`",
            ),
            Unworkable::TooLarge => Diagnostic::error(
                codes::E0242,
                format!("`request.security` {name} is worked out from too large an expression"),
            )
            .with_label(span, "nested too deeply, or too long")
            .with_note(format!(
                "with the variables that it reads, it can nest about {} levels deep and take {} KiB",
                pinewasm_hir::request_tree::MAX_REQUEST_TREE_DEPTH,
                MAX_REQUEST_SELECTOR_BYTES / 1024
            )),
        };
        self.diagnostics.push(diagnostic);
    }

    /// A fixed string variable used directly as a selector must not silently
    /// keep its initial value after the loop reassigns it. Choices calculated
    /// from constants and inputs retain their established snapshot semantics.
    pub(crate) fn note_fixed_security_selector(
        &mut self,
        since: usize,
        name: &'static str,
        value: &HirExpr,
        span: Span,
    ) {
        if (self.loop_depth > 0 || self.repeated_operand_depth > 0)
            && matches!(value.kind, HirExprKind::ReadVar { offset: 0, .. })
            && !self.looped_arguments[since..]
                .iter()
                .any(|arg| arg.span == span)
        {
            self.looped_arguments.push(LoopedArgument {
                name,
                value: value.clone(),
                follow_sources: false,
                span,
            });
        }
    }

    /// Refuse each symbol and timeframe noted since `noted` that reads a
    /// variable which the loop around its request changes. `statements` are the
    /// loop's, and `symbols` is the number of symbols that there were before it.
    pub(crate) fn refuse_looped_arguments(
        &mut self,
        noted: usize,
        symbols: usize,
        statements: &[&[HirStmt]],
    ) {
        if self.looped_arguments.len() <= noted {
            return;
        }
        let mut writes = HashMap::new();
        for statements in statements {
            note_writes(statements, &mut writes);
        }
        let mut kept = Vec::new();
        for argument in self.looped_arguments.split_off(noted) {
            let changed = changed_read(&argument, symbols, &writes);
            let Some(changed) = changed else {
                kept.push(argument);
                continue;
            };
            let changed = &self.symbols[changed.0 as usize];
            let read = if changed.synthetic {
                "a value".to_owned()
            } else {
                format!("`{}`", changed.name)
            };
            self.diagnostics.push(
                Diagnostic::error(
                    codes::E0242,
                    format!(
                        "`request.security` {} reads {read}, which a loop around the request changes",
                        argument.name
                    ),
                )
                .with_label(argument.span, "worked out once for the run")
                .with_note("read a variable that the loop does not change"),
            );
        }
        // A loop around this one can change what the others read.
        if self.loop_depth > 0 || self.repeated_operand_depth > 0 {
            self.looped_arguments.append(&mut kept);
        }
    }
}

/// What some statements write to a variable.
#[derive(Default)]
struct Writes<'s> {
    /// The most of them that one pass over the statements can run.
    times: usize,
    /// What the value depends on.
    values: Vec<&'s HirExpr>,
}

/// Add what `statements` write to `writes`.
///
/// The condition of an `if` is a part of the value only where both branches write the
/// variable: it decides which value that is. A variable that one branch writes alone
/// is either declared outside the `if`, which is another write, or in that branch. A
/// request that reads the latter is behind the write, so the condition decides
/// whether the request runs, not what it asks for.
fn note_writes<'s>(statements: &'s [HirStmt], writes: &mut HashMap<SymbolId, Writes<'s>>) {
    for statement in statements {
        match statement {
            HirStmt::Assign { symbol, value, .. } => {
                let write = writes.entry(*symbol).or_default();
                write.times += 1;
                write.values.push(value);
            }
            HirStmt::Destructure { targets, .. } => {
                for target in targets {
                    writes.entry(*target).or_default().times += 1;
                }
            }
            HirStmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                let mut branch: HashMap<_, Writes<'_>> = HashMap::new();
                note_writes(then_branch, &mut branch);
                let mut other = HashMap::new();
                note_writes(else_branch, &mut other);
                for (symbol, write) in other {
                    if let Some(both) = branch.get_mut(&symbol) {
                        both.times = both.times.max(write.times);
                        both.values.extend(write.values);
                        both.values.push(cond);
                    } else {
                        branch.insert(symbol, write);
                    }
                }
                for (symbol, write) in branch {
                    let all = writes.entry(symbol).or_default();
                    all.times += write.times;
                    all.values.extend(write.values);
                }
            }
            HirStmt::For { body, .. } | HirStmt::While { body, .. } => note_writes(body, writes),
            _ => {}
        }
    }
}

/// A variable that `argument` depends on and that a loop changes. The loop makes
/// `writes`, and `symbols` variables were declared before it. One of those is
/// changed by any write, and one that the loop declares by a second write. What
/// the loop writes once is followed to what it reads.
fn changed_read(
    argument: &LoopedArgument,
    symbols: usize,
    writes: &HashMap<SymbolId, Writes<'_>>,
) -> Option<SymbolId> {
    let mut seen = HashSet::new();
    let mut pending = vec![&argument.value];
    let mut changed = None;
    while let Some(value) = pending.pop() {
        visit_expr(value, &mut |expr| {
            let (HirExprKind::ReadVar { symbol, .. } | HirExprKind::ReadVarDynamic { symbol, .. }) =
                &expr.kind
            else {
                return;
            };
            let Some(write) = writes.get(symbol).filter(|_| seen.insert(*symbol)) else {
                return;
            };
            if write.times > usize::from(symbol.0 as usize >= symbols) {
                changed = changed.or(Some(*symbol));
            }
            if argument.follow_sources {
                pending.extend(&write.values);
            }
        });
        if changed.is_some() {
            return changed;
        }
    }
    None
}
