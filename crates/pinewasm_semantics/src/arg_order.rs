//! Call arguments run in bound parameter order, including the hoisted body of
//! an inlined user function.
//!
//! The evaluator runs each call argument once, left to right in bound
//! parameter order (named arguments too; see
//! `table_cell_reordered_named_arguments_evaluate_in_parameter_order` in
//! `pinewasm_vm`). The analyzer analyzes arguments in that order, but it does
//! not emit them in one place: an inlined user function's body statements,
//! and the statements desugared from a method receiver or an `if`/`switch`
//! expression, go to `pending_stmts` and run before the whole enclosing
//! statement, while a builtin argument stays inline in the statement. So in
//! `plot(array.pop(a), color = f())` the body of `f` ran before the earlier
//! `array.pop`.
//!
//! The fix is local to each call (and each eager binary operator and tuple,
//! whose elements run left to right as well). When an
//! argument has been analyzed and a sibling that is analyzed after it may
//! hoist statements, the parts of the argument whose value a hoisted
//! statement could change, or that change state themselves, are stored into
//! hidden slots by statements appended to `pending_stmts` at once, ahead of
//! the later sibling's statements. The argument then reads the slots.
//! Literals, variable, builtin and input reads, and operators and pure
//! builtins over them stay inline (a hoisted statement cannot reassign a
//! variable the caller reads: a function cannot assign a global, and the
//! desugared statements write only their own hidden slots), so static
//! rendering metadata is unchanged.
//!
//! Captures run only where the pending statements run exactly as often as the
//! expression itself, immediately before it. A `var`/`varip` initializer's
//! guard includes the captures, and a `switch` test keeps them under the
//! same guard as its condition. Calls that evaluate an argument in another
//! context or read it as metadata (`request.*`, `input.*` and similar)
//! suppress captures.
//! Statements nested in a block (a function body, a branch) drain their own
//! pending statements just before themselves, so captures are enabled again
//! there. So are the ones of a `while` condition or a `for` end bound,
//! which run inside the loop before every test.
use crate::*;

/// Which parts of one expression may hoist statements
/// ([`Analyzer::finds_hoisting`]), by where each part is in memory.
///
/// Each operator and call has to know it of its operands, and an operand holds all
/// the operators below it. Asking again at each level walked a sum of 190 terms 190
/// times. So the outermost one walks the whole expression, and those in it look
/// their operands up. The syntax tree does not move while it is analyzed, and what
/// was found about an expression has to be dropped at the end of its analysis, before
/// anything else can be in its place. Code that is not a part of the expression,
/// such as the body of a function that it calls, is not in the table and gets one of
/// its own.
pub(crate) type HoistingParts = HashMap<*const ast::Expr, bool>;

/// What is known about the parts of an analyzed value.
///
/// In `f(x) + f(x) + f(x)` each `+` has the ones before it for its left operand,
/// which is captured as a whole. Without this, a long sum of calls was walked again
/// for each of its terms, and what the calls hold can be large.
#[derive(Default)]
pub(crate) enum Settled {
    /// Nothing yet.
    #[default]
    Unknown,
    /// No part is order-sensitive (see [`order_insensitive`]), so there is nothing
    /// left to capture in it.
    Whole,
    /// What is known about the operands, in their order, of the eager binary operator
    /// or the pure builtin that the value is, or is a conversion of.
    Operands(Vec<Settled>),
}

impl Settled {
    fn of_operands(operands: Vec<Settled>) -> Self {
        if operands.iter().all(Settled::is_whole) {
            Settled::Whole
        } else {
            Settled::Operands(operands)
        }
    }

    /// What is known about each of `count` operands.
    fn into_operands(self, count: usize) -> Vec<Settled> {
        let mut operands = match self {
            Settled::Operands(operands) => operands,
            _ => Vec::new(),
        };
        operands.resize_with(count, Settled::default);
        operands
    }

    fn whole_if(whole: bool) -> Self {
        if whole {
            Settled::Whole
        } else {
            Settled::Unknown
        }
    }

    fn is_whole(&self) -> bool {
        matches!(self, Settled::Whole)
    }
}

/// The direct arguments of one call (or the operands of one eager binary
/// operator, or the elements of one tuple) while it is being analyzed.
pub(crate) struct ArgOrderFrame {
    /// [`Analyzer::arg_order_depth`] of a direct argument's analysis.
    child_depth: u32,
    siblings: Vec<Sibling>,
    /// These are the elements of a tuple, where a call that returns nothing
    /// may stand.
    tuple: bool,
}

/// What [`Analyzer::arg_order_enter`] found, for [`Analyzer::arg_order_leave`].
pub(crate) struct ArgOrderEntry {
    depth: u32,
    /// The expression has a frame for its direct arguments.
    pushed: bool,
    saved_suppressed: bool,
    /// The number of [`HoistingParts`] that belong to the code around it.
    hoisting: usize,
}

struct Sibling {
    span: Span,
    /// The argument may append statements to `pending_stmts` when analyzed.
    may_hoist: bool,
    /// The argument has been analyzed (at least once).
    done: bool,
    /// What is known about its value.
    settled: Settled,
}

impl<'r> Analyzer<'r> {
    /// Enter one expression's analysis: push the frame for its direct
    /// arguments and suppress captures inside calls that must keep their
    /// arguments inline. Returns what [`Self::arg_order_leave`] restores.
    pub(crate) fn arg_order_enter(&mut self, expr: &ast::Expr) -> ArgOrderEntry {
        self.arg_order_depth += 1;
        let depth = self.arg_order_depth;
        let hoisting = self.arg_order_hoisting.len();
        let saved_suppressed = self.arg_order_suppressed;
        if self.call_keeps_arguments_inline(expr) {
            self.arg_order_suppressed = true;
        }
        let frame = if self.arg_order_suppressed {
            None
        } else {
            self.arg_order_frame_for(expr, depth + 1)
        };
        let pushed = frame.is_some();
        if let Some(frame) = frame {
            self.arg_order_frames.push(frame);
        }
        ArgOrderEntry {
            depth,
            pushed,
            saved_suppressed,
            hoisting,
        }
    }

    /// Leave one expression's analysis (see [`Self::arg_order_enter`]). When
    /// the expression is a direct argument of a call whose later argument may
    /// hoist statements, its order-sensitive parts are captured now.
    pub(crate) fn arg_order_leave(
        &mut self,
        expr: &ast::Expr,
        entry: ArgOrderEntry,
        mut value: HirExpr,
    ) -> HirExpr {
        let ArgOrderEntry {
            depth,
            pushed,
            saved_suppressed,
            hoisting,
        } = entry;
        self.arg_order_hoisting.truncate(hoisting);
        let own_frame = pushed.then(|| self.arg_order_frames.pop()).flatten();
        let inner = std::mem::take(&mut self.arg_order_settled);
        self.arg_order_suppressed = saved_suppressed;
        self.arg_order_depth -= 1;
        if self.arg_order_suppressed {
            return value;
        }
        let settled = self.settled_by_parts(expr, &value, own_frame, inner);
        let span = expr.span();
        let found = self
            .arg_order_frames
            .last_mut()
            .filter(|frame| frame.child_depth == depth)
            .and_then(|frame| {
                let index = frame.siblings.iter().position(|s| s.span == span)?;
                Some((frame, index))
            });
        let Some((frame, index)) = found else {
            self.arg_order_settled = settled;
            return value;
        };
        frame.siblings[index].done = true;
        let later_may_hoist = frame
            .siblings
            .iter()
            .any(|sibling| !sibling.done && sibling.may_hoist);
        if !later_may_hoist || value.ty.is_error() {
            frame.siblings[index].settled = settled;
            return value;
        }
        let returns_nothing =
            value.ty == Type::Void && !matches!(value.kind, HirExprKind::Tuple { .. });
        if frame.tuple && returns_nothing {
            // There is no value to store: the element runs now, and nothing
            // is left to do in its place.
            self.pending_stmts.push(HirStmt::Eval { expr: value, span });
            return HirExpr {
                kind: HirExprKind::ConstNa,
                ty: Type::Void,
                qualifier: Qualifier::Const,
                span,
            };
        }
        let settled = self.capture_order_sensitive(&mut value, settled);
        if let Some(frame) = self.arg_order_frames.last_mut() {
            frame.siblings[index].settled = settled;
        }
        value
    }

    /// What the parts of `expr` say about its `value`: `frame` is the one of its direct
    /// arguments, `inner` what is known about the last expression in it that is none.
    fn settled_by_parts(
        &self,
        expr: &ast::Expr,
        value: &HirExpr,
        frame: Option<ArgOrderFrame>,
        inner: Settled,
    ) -> Settled {
        let operands_in_order = match (expr, &value.kind) {
            // Its value is the one of the expression in it.
            (ast::Expr::Group { .. }, _) => return inner,
            // `finish_binary` makes this node of the two operands, each at most
            // converted to float.
            (ast::Expr::Binary { .. }, HirExprKind::Binary { op, .. }) => {
                !matches!(op, BinOp::And | BinOp::Or)
            }
            // `analyze_pure_call` makes this node of the arguments, each at most
            // converted to float, and then the defaults of the others. Not so for
            // `nz`, and a script can have a function of its own with such a name,
            // but not with one in a namespace.
            (ast::Expr::Call { callee, args, .. }, HirExprKind::CallPure { func, .. }) => {
                let kind = self.builtin_function(&callee.name, false).map(|f| f.kind);
                *func != PureFunc::MathRandom
                    && callee.name.contains('.')
                    && kind == Some(BuiltinFunctionKind::Pure(*func))
                    && args.iter().all(|arg| arg.name.is_none())
            }
            _ => false,
        };
        match frame {
            Some(frame) if operands_in_order => {
                let settled = frame.siblings.into_iter().map(|sibling| sibling.settled);
                Settled::of_operands(settled.collect())
            }
            _ => Settled::Unknown,
        }
    }

    /// Run `analyze` for a statement-level call (`plot(...)`, `label.new` as
    /// a statement, ...) whose arguments the statement analyzer analyzes
    /// directly rather than through an expression.
    pub(crate) fn with_ordered_call_args<T>(
        &mut self,
        args: &[ast::CallArg],
        analyze: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.with_frame(
            |this, depth| this.frame_over(args.iter().map(|arg| &arg.value), depth),
            analyze,
        )
    }

    /// Run `analyze` for a call that a statement analyzer dispatches itself
    /// instead of through [`Analyzer::analyze_expr`] (the right-hand side of
    /// a destructuring declaration): install the same argument-order frame,
    /// or the same inline suppression, that [`Self::arg_order_enter`] would
    /// for `call`, so its arguments run in bound parameter order.
    pub(crate) fn with_call_arg_order<T>(
        &mut self,
        call: &ast::Expr,
        analyze: impl FnOnce(&mut Self) -> T,
    ) -> T {
        if self.call_keeps_arguments_inline(call) {
            return self.without_arg_order_captures(analyze);
        }
        self.with_frame(|this, depth| this.arg_order_frame_for(call, depth), analyze)
    }

    /// Run `analyze` with the frame that `frame` makes for arguments of the given
    /// depth, and drop what was found out to make it.
    fn with_frame<T>(
        &mut self,
        frame: impl FnOnce(&mut Self, u32) -> Option<ArgOrderFrame>,
        analyze: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let hoisting = self.arg_order_hoisting.len();
        let frame = if self.arg_order_suppressed {
            None
        } else {
            frame(self, self.arg_order_depth + 1)
        };
        let pushed = frame.is_some();
        self.arg_order_frames.extend(frame);
        let result = analyze(self);
        if pushed {
            self.arg_order_frames.pop();
        }
        self.arg_order_hoisting.truncate(hoisting);
        result
    }

    /// Run `analyze` with captures suppressed (an expression that is
    /// evaluated more or less often than its statement's pending statements).
    pub(crate) fn without_arg_order_captures<T>(
        &mut self,
        analyze: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let saved = std::mem::replace(&mut self.arg_order_suppressed, true);
        let result = analyze(self);
        self.arg_order_suppressed = saved;
        result
    }

    /// Run `analyze` for a nested statement, whose pending statements run
    /// immediately before it: captures are enabled again.
    pub(crate) fn with_arg_order_captures<T>(&mut self, analyze: impl FnOnce(&mut Self) -> T) -> T {
        let saved = std::mem::replace(&mut self.arg_order_suppressed, false);
        let result = analyze(self);
        self.arg_order_suppressed = saved;
        result
    }

    /// The frame for `args`, unless their order does not matter. The caller drops the
    /// [`HoistingParts`] that this may add when the arguments are analyzed.
    fn frame_over<'e>(
        &mut self,
        args: impl ExactSizeIterator<Item = &'e ast::Expr> + Clone,
        child_depth: u32,
    ) -> Option<ArgOrderFrame> {
        // Nothing to order unless some argument may hoist and another
        // argument can be analyzed before it.
        if args.len() < 2 {
            return None;
        }
        let known = |parts: &HoistingParts, arg| parts.get(&std::ptr::from_ref(arg)).copied();
        let around = self.arg_order_hoisting.last();
        if !around.is_some_and(|parts| args.clone().all(|arg| known(parts, arg).is_some())) {
            let mut parts = HoistingParts::new();
            for arg in args.clone() {
                self.finds_hoisting(arg, &mut parts);
            }
            self.arg_order_hoisting.push(parts);
        }
        let parts = self.arg_order_hoisting.last()?;
        #[cfg(test)]
        for arg in args.clone() {
            tests::assert_known(self, parts, arg);
        }
        let siblings: Vec<Sibling> = args
            .map(|arg| Sibling {
                span: arg.span(),
                may_hoist: known(parts, arg) == Some(true),
                done: false,
                settled: Settled::Unknown,
            })
            .collect();
        siblings
            .iter()
            .any(|sibling| sibling.may_hoist)
            .then_some(ArgOrderFrame {
                child_depth,
                siblings,
                tuple: false,
            })
    }

    fn arg_order_frame_for(&mut self, expr: &ast::Expr, child_depth: u32) -> Option<ArgOrderFrame> {
        match expr {
            ast::Expr::Call {
                callee,
                args,
                type_args,
                generic,
                ..
            } if self.call_orders_its_arguments(callee, type_args, *generic) => {
                self.frame_over(args.iter().map(|arg| &arg.value), child_depth)
            }
            // The receiver is bound to a hidden variable before the arguments.
            ast::Expr::MethodCall { args, .. } => {
                self.frame_over(args.iter().map(|arg| &arg.value), child_depth)
            }
            // `and`/`or` keep their right operand lazy (its statements are
            // guarded separately).
            ast::Expr::Binary { op, lhs, rhs, .. }
                if !matches!(op, ast::BinaryOp::And | ast::BinaryOp::Or) =>
            {
                self.frame_over([&**lhs, &**rhs].into_iter(), child_depth)
            }
            ast::Expr::Tuple { elements, .. } => {
                self.frame_over(elements.iter(), child_depth)
                    .map(|frame| ArgOrderFrame {
                        tuple: true,
                        ..frame
                    })
            }
            _ => None,
        }
    }

    /// Calls whose arguments are evaluated in another context or read as
    /// metadata. Nothing inside them is captured.
    fn call_keeps_arguments_inline(&self, expr: &ast::Expr) -> bool {
        let ast::Expr::Call {
            callee, generic, ..
        } = expr
        else {
            return false;
        };
        let name = callee.name.as_str();
        if self.library_call(name, *generic).is_some() {
            return false;
        }
        if name.starts_with("request.") || name.starts_with("input.") {
            return true;
        }
        matches!(
            self.builtin_function(name, *generic).map(|f| f.kind),
            Some(
                BuiltinFunctionKind::Input(_)
                    | BuiltinFunctionKind::InputGeneric
                    | BuiltinFunctionKind::Security
                    | BuiltinFunctionKind::Request(_)
                    | BuiltinFunctionKind::SecurityLowerTf
                    | BuiltinFunctionKind::PivotPointLevels
                    | BuiltinFunctionKind::Indicator
                    | BuiltinFunctionKind::MaxBarsBack
            )
        )
    }

    /// Builtin calls that evaluate their arguments inline in the statement
    /// (`ta.*` too: `ta.sma(array.pop(a), f())` pops before `f` runs).
    /// A user function or method stores each argument into its parameter
    /// temp as it is analyzed, so its arguments are already in order.
    fn call_orders_its_arguments(
        &self,
        callee: &ast::Ident,
        type_args: &[ast::Ident],
        generic: bool,
    ) -> bool {
        if !type_args.is_empty() {
            return true;
        }
        let name = callee.name.as_str();
        if self.library_call(name, generic).is_some() && !self.names_method_receiver(name) {
            return false;
        }
        if let Some(func) = self.builtin_function(name, generic) {
            return matches!(
                func.kind,
                BuiltinFunctionKind::Plot
                    | BuiltinFunctionKind::Display(_)
                    | BuiltinFunctionKind::Pure(_)
                    | BuiltinFunctionKind::Ta(_)
                    | BuiltinFunctionKind::Collection(_)
                    | BuiltinFunctionKind::MapConstructor { .. }
                    | BuiltinFunctionKind::MatrixConstructor { .. }
                    | BuiltinFunctionKind::Log(_)
                    | BuiltinFunctionKind::Alert
                    | BuiltinFunctionKind::AlertCondition
                    | BuiltinFunctionKind::TimeFunction { .. }
                    | BuiltinFunctionKind::RuntimeErrorFn
                    | BuiltinFunctionKind::Order(_)
            );
        }
        if self.split_drawing_callee(name).is_some()
            || DrawKind::from_array_constructor_name(name).is_some()
        {
            return true;
        }
        // The footprint namespace is intercepted before the registry, so it
        // has no registry kind. `footprint.get_row_by_price(id, price)` is its
        // one call with more than one argument and evaluates both inline; the
        // `footprint.*` and `volume_row.*` field accessors take one argument.
        if name == "footprint.get_row_by_price" {
            return true;
        }
        let Some((prefix, method)) = name.rsplit_once('.') else {
            return false;
        };
        if self.type_called_by(prefix, method).is_some() {
            return matches!(method, "new" | "copy");
        }
        // Like an explicit MethodCall, a dotted field receiver is bound
        // before its arguments. The call can be a builtin on that field.
        if prefix.contains('.') {
            return true;
        }
        // `receiver.method(...)` on a variable: a builtin collection or
        // drawing method, unless a user method of that name applies.
        self.lookup_variable(prefix).is_some() && !self.calls_user_method(prefix, method)
    }

    /// `prefix.method(...)` inlines a user method even when the receiver
    /// is a built-in value with no local symbol.
    fn calls_user_method(&self, prefix: &str, method: &str) -> bool {
        let key = if let Some(symbol) = self.lookup_variable(prefix) {
            Self::value_type_key(&self.symbols[symbol.0 as usize].ty)
        } else if let Some(ty) = self.builtin_receiver_type(prefix) {
            Self::value_type_key(&ty)
        } else {
            return false;
        };
        self.find_method(&(key, method.to_string())).is_some()
    }

    /// Whether analyzing `expr` may append statements to `pending_stmts`: a
    /// user function or method call (its body), a chained method call (its
    /// receiver), an `if`/`switch`/loop expression, or a `plot()`/`hline()`
    /// handle. Conservative: a `true` only costs a hidden slot.
    ///
    /// Every part that is looked at is added to `parts`. What an `if`, a `switch`, a
    /// loop or a method call holds is not: it hoists whatever that is.
    pub(crate) fn finds_hoisting(&self, expr: &ast::Expr, parts: &mut HoistingParts) -> bool {
        #[cfg(test)]
        tests::SEARCHED.set(tests::SEARCHED.get() + 1);
        // No operand is left out once one of them hoists, because each is looked
        // up when it is analyzed.
        let mut any = |operands: &[&ast::Expr]| {
            let found = operands.iter().map(|e| self.finds_hoisting(e, parts));
            found.fold(false, |any, hoists| any | hoists)
        };
        let hoists = match expr {
            ast::Expr::Int { .. }
            | ast::Expr::Float { .. }
            | ast::Expr::Bool { .. }
            | ast::Expr::Na { .. }
            | ast::Expr::Str { .. }
            | ast::Expr::Color { .. } => false,
            // Capture earlier reads before a staged argument runs its setup.
            ast::Expr::Ident(id) => self.method_arg_stmts.contains_key(&id.name),
            ast::Expr::Unary { operand, .. } => any(&[operand]),
            ast::Expr::Binary { lhs, rhs, .. } => any(&[lhs, rhs]),
            ast::Expr::Ternary {
                cond,
                then_e,
                else_e,
                ..
            } => any(&[cond, then_e, else_e]),
            ast::Expr::Call {
                callee,
                args,
                type_args,
                generic,
                ..
            } => {
                let args: Vec<&ast::Expr> = args.iter().map(|arg| &arg.value).collect();
                any(&args) | self.call_may_hoist(callee, type_args, *generic)
            }
            ast::Expr::FieldAccess { receiver, .. } => any(&[receiver]),
            ast::Expr::History { target, offset, .. } => any(&[target, offset]),
            ast::Expr::Group { inner, .. } => any(&[inner]),
            ast::Expr::Tuple { elements, .. } => any(&elements.iter().collect::<Vec<_>>()),
            ast::Expr::MethodCall { .. }
            | ast::Expr::If(_)
            | ast::Expr::Switch(_)
            | ast::Expr::Loop(_) => true,
        };
        parts.insert(std::ptr::from_ref(expr), hoists);
        hoists
    }

    fn call_may_hoist(&self, callee: &ast::Ident, type_args: &[ast::Ident], generic: bool) -> bool {
        if !type_args.is_empty() {
            return false;
        }
        let name = callee.name.as_str();
        if self.library_call(name, generic).is_some() && !self.names_method_receiver(name) {
            return true;
        }
        if let Some(func) = self.builtin_function(name, generic) {
            // Plot values emit a statement. A lower-timeframe request
            // evaluates its guard before reading the host. `request.quandl`
            // evaluates its index, then stops the run.
            return matches!(
                func.kind,
                BuiltinFunctionKind::Plot
                    | BuiltinFunctionKind::Display(DisplayKind::Hline)
                    | BuiltinFunctionKind::Request(RequestFunc::Quandl)
                    | BuiltinFunctionKind::SecurityLowerTf
            );
        }
        if self.split_drawing_callee(name).is_some()
            || DrawKind::from_array_constructor_name(name).is_some()
            || is_cast_name(name)
            || name.starts_with("request.")
            || name.starts_with("footprint.")
            || name.starts_with("volume_row.")
        {
            return false;
        }
        let Some((prefix, method)) = name.rsplit_once('.') else {
            // A user function, or a method called as a function.
            return true;
        };
        if self.type_called_by(prefix, method).is_some() {
            return false;
        }
        if self.resolve_alias(prefix).is_some() {
            return true;
        }
        // A field chain binds its receiver; a user method inlines its body.
        prefix.contains('.') || self.calls_user_method(prefix, method)
    }

    /// Store the parts of `value` that a later sibling's hoisted statements
    /// could reorder into hidden slots, now, and leave `value` reading them.
    /// Operators and pure builtins are walked so their order-insensitive
    /// parts stay inline; lazily evaluated parts (an `and`/`or` right
    /// operand, ternary arms) are never pulled out of their guard: such a
    /// node is captured whole.
    ///
    /// Each part is visited once, and none of those that `settled` says are
    /// done. Returns what is known about `value` now.
    pub(crate) fn capture_order_sensitive(
        &mut self,
        value: &mut HirExpr,
        settled: Settled,
    ) -> Settled {
        if settled.is_whole() {
            #[cfg(test)]
            tests::assert_settled(value);
            return settled;
        }
        let whole = match &mut value.kind {
            HirExprKind::IntToFloat(operand) => {
                return self.capture_order_sensitive(operand, settled);
            }
            HirExprKind::Binary { op, lhs, rhs } if !matches!(op, BinOp::And | BinOp::Or) => {
                return self.capture_operands([&mut **lhs, &mut **rhs], settled);
            }
            HirExprKind::CallPure { func, args } if *func != PureFunc::MathRandom => {
                return self.capture_operands(args, settled);
            }
            HirExprKind::Unary { operand, .. } => self.captures_all_of(operand),
            HirExprKind::Binary { lhs, rhs, .. } if order_insensitive(rhs) => {
                self.captures_all_of(lhs)
            }
            HirExprKind::Ternary {
                cond,
                then_e,
                else_e,
            } if order_insensitive(then_e) && order_insensitive(else_e) => {
                self.captures_all_of(cond)
            }
            _ => {
                if order_insensitive(value) {
                    return Settled::Whole;
                }
                let span = value.span;
                let inner = std::mem::replace(value, placeholder(span));
                *value = self.capture_into_slot(inner);
                // A value that no slot can hold stays as it is.
                matches!(value.kind, HirExprKind::ReadVar { .. })
            }
        };
        Settled::whole_if(whole)
    }

    fn capture_operands<'e>(
        &mut self,
        operands: impl IntoIterator<Item = &'e mut HirExpr, IntoIter: ExactSizeIterator>,
        settled: Settled,
    ) -> Settled {
        let operands = operands.into_iter();
        let settled = settled.into_operands(operands.len());
        let captured = operands
            .zip(settled)
            .map(|(operand, settled)| self.capture_order_sensitive(operand, settled));
        Settled::of_operands(captured.collect())
    }

    /// Whether no part of `value` is order-sensitive after the ones that a slot can
    /// hold are captured.
    fn captures_all_of(&mut self, value: &mut HirExpr) -> bool {
        self.capture_order_sensitive(value, Settled::Unknown)
            .is_whole()
    }

    pub(crate) fn capture_into_slot(&mut self, value: HirExpr) -> HirExpr {
        if value.ty.is_error()
            || matches!(value.ty, Type::Void | Type::Plot | Type::Hline)
            || matches!(value.kind, HirExprKind::Tuple { .. })
        {
            return value;
        }
        let span = value.span;
        let ty = value.ty.clone();
        let qualifier = value.qualifier;
        let slot = self.allocate_synthetic_slot(ty.clone(), span);
        self.symbols[slot.0 as usize].qualifier = qualifier;
        self.parameter_source(SymbolId(slot.0), &value);
        self.pending_stmts.push(HirStmt::Assign {
            symbol: SymbolId(slot.0),
            value,
            init: false,
            span,
        });
        HirExpr {
            kind: HirExprKind::ReadVar {
                symbol: SymbolId(slot.0),
                offset: 0,
            },
            ty,
            qualifier,
            span,
        }
    }
}

fn placeholder(span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::ConstNa,
        ty: Type::Error,
        qualifier: Qualifier::Const,
        span,
    }
}

/// True when a statement hoisted ahead of `expr` cannot change its value and
/// evaluating it changes no state that statement can see: literals;
/// variable, builtin and input reads; and operators, pure builtins (other
/// than `math.random`) and `ta.*` calls over them (a `ta.*` call's state
/// belongs to its call site alone). Everything else (collection calls, field
/// reads, a `ta.*` call over one of those, requests, drawings, history
/// materialization) is order-sensitive.
pub(super) fn order_insensitive(expr: &HirExpr) -> bool {
    #[cfg(test)]
    tests::VISITS.set(tests::VISITS.get() + 1);
    match &expr.kind {
        HirExprKind::ConstInt(_)
        | HirExprKind::ConstFloat(_)
        | HirExprKind::ConstBool(_)
        | HirExprKind::ConstString(_)
        | HirExprKind::ConstColor { .. }
        | HirExprKind::ConstNa
        | HirExprKind::ReadBuiltin { .. }
        | HirExprKind::ReadVar { .. }
        | HirExprKind::ReadInput { .. } => true,
        HirExprKind::ReadBuiltinDynamic { offset, .. }
        | HirExprKind::ReadVarDynamic { offset, .. } => order_insensitive(offset),
        HirExprKind::Unary { operand, .. } | HirExprKind::IntToFloat(operand) => {
            order_insensitive(operand)
        }
        HirExprKind::Binary { lhs, rhs, .. } => order_insensitive(lhs) && order_insensitive(rhs),
        HirExprKind::Ternary {
            cond,
            then_e,
            else_e,
        } => order_insensitive(cond) && order_insensitive(then_e) && order_insensitive(else_e),
        HirExprKind::CallPure { func, args } => {
            *func != PureFunc::MathRandom && args.iter().all(order_insensitive)
        }
        // A `ta.*` call keeps its state per call site, which no other
        // statement reads or writes, so over order-insensitive arguments it
        // gives the same value before or after a hoisted user function
        // (`plot(ta.sma(close, 14), color = f())` needs no slot).
        HirExprKind::TaCall { source, .. } => order_insensitive(source),
        HirExprKind::TaCallDynamic { source, length, .. } => {
            order_insensitive(source) && order_insensitive(length)
        }
        HirExprKind::TaPivotDynamic {
            source,
            left,
            right,
            ..
        } => order_insensitive(source) && order_insensitive(left) && order_insensitive(right),
        HirExprKind::CallTaState { args, .. } => args.iter().all(order_insensitive),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// The nodes that [`order_insensitive`] has visited.
        pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
        /// The nodes that [`Analyzer::finds_hoisting`] has visited.
        pub(super) static SEARCHED: Cell<usize> = const { Cell::new(0) };
    }

    /// What is taken for settled is.
    pub(super) fn assert_settled(value: &HirExpr) {
        let visits = VISITS.get();
        assert!(order_insensitive(value), "{value:?}");
        VISITS.set(visits);
    }

    /// What is looked up is what a new search finds. This takes the time that the table
    /// saves, so only the first expressions of a long script are checked.
    pub(super) fn assert_known(analyzer: &Analyzer<'_>, parts: &HoistingParts, arg: &ast::Expr) {
        if analyzer.analyzed_expressions > 5_000 {
            return;
        }
        let searched = SEARCHED.get();
        let found = analyzer.finds_hoisting(arg, &mut HoistingParts::new());
        assert_eq!(parts.get(&std::ptr::from_ref(arg)), Some(&found), "{arg:?}");
        SEARCHED.set(searched);
    }

    /// `body` analyzed, and the nodes visited for it.
    fn analyzed(body: &str) -> (Vec<HirStmt>, usize) {
        let source = format!("//@version=6\nindicator(\"t\")\n{body}\n");
        let parsed = pinewasm_parse::parse(&source);
        let mut analyzer = Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        );
        VISITS.set(0);
        let statements = analyzer.analyze_script(&parsed.program);
        assert!(analyzer.arg_order_hoisting.is_empty(), "{body}");
        assert!(analyzer.diagnostics.finish().is_empty(), "{body}");
        (statements, VISITS.get())
    }

    fn sum(term: &str, terms: usize) -> String {
        vec![term; terms].join(" + ")
    }

    /// Each term of a sum used to be walked once for every later one. The value of
    /// `q` has 2,800 nodes.
    #[test]
    fn a_long_chain_of_operators_is_walked_once() {
        let helpers = format!("p(x) => {}\nq(x) => {}", sum("x", 40), sum("p(x)", 35));
        for chain in [
            sum("q(close)", 35),
            sum("(q(close) + 1)", 35),
            sum("q(close) + close", 35),
            sum("q(close) + array.first(a) + array.last(a)", 35),
            sum("q(close) + (q(close) + array.first(a))", 17),
            format!("{}q(close){}", "(".repeat(34), " * q(close))".repeat(34)),
            format!(
                "{}q(close){}",
                "math.max(".repeat(34),
                ", q(close))".repeat(34)
            ),
        ] {
            let (_, visits) = analyzed(&format!(
                "{helpers}\na = array.new<float>(3, 1.0)\nplot({chain})"
            ));
            assert!(visits < 35 * 2_800 * 2, "{visits} visits: {chain}");
        }
    }

    /// A statement that analyzes the arguments of its call itself leaves nothing
    /// behind. A later expression can be at the same address, and would take what was
    /// found about the old one for its own.
    #[test]
    fn what_was_found_is_dropped_with_the_statement() {
        let functions = "p(x) => x\nq(x) => [x, x]\nr(x, y) => [x, y]\n";
        for statement in [
            "plot(close + 1, 'a')",
            "plot(p(close), 'a', color = close > 1 ? color.red : color.blue)",
            "log.info('{0} {1}', p(close), close + p(open))",
            "alertcondition(p(close) > 1, 'a', 'b')",
            "label.new(bar_index, p(close), str.tostring(p(open)))",
            "[a, b] = r(p(close), close + p(open))",
            "[a, b, c] = ta.bb(p(close), 5, 2)",
            "[a, b] = request.security('', 'D', [p(close), open + close])",
            "x = math.max(p(close), close + p(open))",
            "for i in array.from(1, 2)\n    log.info('{0} {1}', p(i), close + p(open))",
            "if close > p(open)\n    log.info('{0} {1}', p(close), close + p(open))",
        ] {
            analyzed(&format!("{functions}{statement}\nplot(close)"));
        }
    }

    /// Every operator and call used to walk its operands again, and so all that is in
    /// them, to find out whether one of them hoists statements.
    #[test]
    fn a_long_expression_is_searched_once() {
        let nested = |before: &str, after: &str, depth: usize| {
            format!("{}close{}", before.repeat(depth), after.repeat(depth))
        };
        for (expression, nodes) in [
            (sum("close", 190), 379),
            (sum("close", 189) + " + p(close)", 380),
            (format!("p(close) + {}", sum("close", 189)), 380),
            (nested("(", " + close)", 95), 286),
            (nested("(close + ", ")", 95), 286),
            (nested("math.max(", ", close)", 95), 191),
            (nested("math.max(close, ", ")", 95), 191),
            (nested("nz(close, ", ") + close", 60), 241),
        ] {
            SEARCHED.set(0);
            analyzed(&format!("p(x) => x\nplot({expression})"));
            let searched = SEARCHED.get();
            assert!(searched <= nodes, "{searched} of {nodes}: {expression}");
        }
    }
}
