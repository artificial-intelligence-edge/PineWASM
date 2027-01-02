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

/// A symbol or timeframe of a request in a loop that stays the same for the run.
#[derive(Debug, Clone)]
pub(crate) struct LoopedArgument {
    /// `symbol` or `timeframe`.
    name: &'static str,
    value: HirExpr,
    /// Whether the loop may not change what the string reads. Otherwise every
    /// pass uses the value from before the loop, and a change is `W0016`.
    strict: bool,
    span: Span,
}

/// What is known about a loop when the strings requested in it are checked.
#[derive(Default)]
pub(crate) struct LoopFacts {
    /// What the variables that it assigns to hold before it, where that is known.
    pub(crate) before: HashMap<SymbolId, HostDescription>,
    /// Its bounds are constants that allow a single pass.
    pub(crate) single_pass: bool,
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
        if self.reads_text_call(&choice) {
            return HostDescription::Unsupported;
        }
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
        // A tree has no text functions. Where the compiler knows what one gives, the
        // string still is read each time the call runs, which also finds the chart's
        // own symbol and the feeds that the host supplies on demand.
        if expr.ty != Type::String
            || expr.qualifier == Qualifier::Series
            || self.reads_text_call(expr)
        {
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
        // A string of constants and inputs keeps the value that its variables
        // have before a loop around the request. No rule says so for any other
        // string, and for a `?:` with statements in an arm, so the loop may
        // not change them.
        if !from_inputs || described.arm_statements {
            self.newer_calls.push(Newer::WorkedOut(name, span));
            if self.loop_depth > 0 || self.repeated_operand_depth > 0 {
                self.looped_arguments.push(LoopedArgument {
                    name,
                    value: expr.clone(),
                    strict: true,
                    span,
                });
            }
        }
        Ok(encoded)
    }

    /// Note the fixed string `value` of a request in a loop, for
    /// [`Self::check_looped_arguments`]. The strings of the request that the loop
    /// may not change are noted already, since `since`.
    pub(crate) fn note_fixed_string(
        &mut self,
        since: usize,
        name: &'static str,
        value: &HirExpr,
        span: Span,
    ) {
        let in_a_loop = self.loop_depth > 0 || self.repeated_operand_depth > 0;
        let noted = &self.looped_arguments[since..];
        if in_a_loop && noted.iter().all(|argument| argument.name != name) {
            self.looped_arguments.push(LoopedArgument {
                name,
                value: value.clone(),
                strict: false,
                span,
            });
        }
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

    /// What the variables that a loop assigns to hold before it.
    pub(crate) fn values_before_loop(
        &self,
        changed: &HashSet<SymbolId>,
    ) -> HashMap<SymbolId, HostDescription> {
        let described = changed.iter().filter_map(|variable| {
            let symbol = &self.symbols[variable.0 as usize];
            let read = HirExpr {
                kind: HirExprKind::ReadVar {
                    symbol: *variable,
                    offset: 0,
                },
                ty: symbol.ty.clone(),
                qualifier: symbol.qualifier,
                span: symbol.decl_span,
            };
            let value = self.describe_small_request_expr(&read)?;
            Some((*variable, value))
        });
        described.collect()
    }

    /// Whether the bounds of a counted loop are constants that allow one pass.
    pub(crate) fn allows_one_pass(&self, start: &HirExpr, end: &HirExpr, step: &HirExpr) -> bool {
        let number = |value: &HirExpr| match self.fold_const(value) {
            Ok(ConstValue::Int(value)) => Some(value as f64),
            Ok(ConstValue::Float(value)) => Some(value),
            _ => None,
        };
        let (Some(start), Some(end), Some(step)) = (number(start), number(end), number(step))
        else {
            return false;
        };
        (end - start).abs() < step
    }

    /// Check each symbol and timeframe noted since `noted` against what the loop
    /// around its request changes. `statements` are the loop's, in the order in which
    /// a pass runs them, and `symbols` is the number of symbols that there were before
    /// it. A strict one that reads such a variable is refused (`E0242`). For any other
    /// one, `W0016` tells that a later pass does not request the new value.
    pub(crate) fn check_looped_arguments(
        &mut self,
        noted: usize,
        symbols: usize,
        statements: &[&[HirStmt]],
        facts: &LoopFacts,
    ) {
        if self.looped_arguments.len() <= noted {
            return;
        }
        let mut writes = HashMap::new();
        for statements in statements {
            note_writes(statements, &mut writes);
        }
        let arguments = self.looped_arguments.split_off(noted);
        // The variables from before the loop that each fixed string comes from.
        let origins: Vec<_> = arguments
            .iter()
            .map(|argument| {
                if argument.strict {
                    Vec::new()
                } else {
                    written_origins(&argument.value, symbols, &writes)
                }
            })
            .collect();
        let wanted: HashSet<_> = origins.iter().flatten().copied().collect();
        let later = if wanted.is_empty() || facts.single_pass {
            HashMap::new()
        } else {
            let values = LoopValues {
                analyzer: self,
                facts,
                symbols,
                writes: &writes,
                wanted,
            };
            values.changed_on_the_next_pass(statements)
        };
        let mut kept = Vec::new();
        for (argument, origins) in arguments.into_iter().zip(origins) {
            if argument.strict {
                match changed_read(&argument.value, symbols, &writes) {
                    Some(changed) => self.refuse_looped_argument(&argument, changed),
                    None => kept.push(argument),
                }
                continue;
            }
            let change = origins
                .into_iter()
                .find_map(|origin| Some((origin, *later.get(&origin)?)));
            match change {
                Some((changed, at)) => self.warn_looped_argument(&argument, changed, at),
                None => kept.push(argument),
            }
        }
        // A loop around this one can change what the others read.
        if self.loop_depth > 0 || self.repeated_operand_depth > 0 {
            self.looped_arguments.append(&mut kept);
        }
    }

    /// How a message names a variable that a requested string reads.
    fn read_by_request(&self, variable: SymbolId) -> String {
        let variable = &self.symbols[variable.0 as usize];
        if variable.synthetic {
            "a value".to_owned()
        } else {
            format!("`{}`", variable.name)
        }
    }

    fn refuse_looped_argument(&mut self, argument: &LoopedArgument, changed: SymbolId) {
        let read = self.read_by_request(changed);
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

    /// `W0016`. An inlined helper is analyzed once per call, so each warning is
    /// given once.
    fn warn_looped_argument(&mut self, argument: &LoopedArgument, changed: SymbolId, at: Span) {
        let name = argument.name;
        let read = self.read_by_request(changed);
        let message = format!(
            "`request.security` {name} comes from {read}, which the loop changes after the request"
        );
        let once = (argument.span, message.clone());
        if !self.looped_argument_warnings.insert(once) {
            return;
        }
        self.diagnostics.push(
            Diagnostic::warning(codes::W0016, message)
                .with_label(
                    argument.span,
                    "every pass requests the value from before the loop",
                )
                .with_label(at, "a later pass does not request this value")
                .with_note(format!(
                    "to keep the first {name}, copy it to a variable before the loop and request \
                     the copy; to request several, write a request for each, or read a price in a \
                     `for ... in` loop over an array of them"
                )),
        );
    }
}

/// The values that variables have when a loop starts its next pass.
struct LoopValues<'a, 'r> {
    analyzer: &'a Analyzer<'r>,
    facts: &'a LoopFacts,
    /// The number of symbols that there were before the loop.
    symbols: usize,
    writes: &'a HashMap<SymbolId, Writes<'a>>,
    /// The variables to follow.
    wanted: HashSet<SymbolId>,
}

/// The variables that may not hold their value from before the loop, each with a
/// write that changes it.
type Changed = HashMap<SymbolId, Span>;

/// What has changed where the statements of a loop leave them.
#[derive(Default)]
struct LoopExits {
    breaks: Changed,
    continues: Changed,
}

impl LoopValues<'_, '_> {
    /// What has changed when another pass starts, after a pass ran `statements`. Empty
    /// if none can start.
    fn changed_on_the_next_pass(&self, statements: &[&[HirStmt]]) -> Changed {
        let mut exits = LoopExits::default();
        let mut reached = Some(Changed::new());
        for (part, statements) in statements.iter().enumerate() {
            reached = reached.and_then(|changed| self.run(statements, changed, &mut exits));
            // A `continue` in the body goes on with the test of the loop.
            if part == 0 && !exits.continues.is_empty() {
                let continues = std::mem::take(&mut exits.continues);
                reached.get_or_insert_default().extend(continues);
            }
        }
        reached.unwrap_or_default()
    }

    /// What has changed after `statements`, or `None` if nothing runs after them.
    fn run(
        &self,
        statements: &[HirStmt],
        mut changed: Changed,
        exits: &mut LoopExits,
    ) -> Option<Changed> {
        for statement in statements {
            match statement {
                HirStmt::Assign {
                    symbol,
                    value,
                    span,
                    ..
                } if self.wanted.contains(symbol) => {
                    if matches!(value.kind, HirExprKind::ReadVar { symbol: read, offset: 0 } if read == *symbol)
                    {
                        continue;
                    }
                    if self.restores(*symbol, value) {
                        changed.remove(symbol);
                    } else {
                        changed.insert(*symbol, *span);
                    }
                }
                HirStmt::If {
                    cond,
                    then_branch,
                    else_branch,
                    ..
                } => {
                    let (then_branch, else_branch) = match self.constant_test(cond) {
                        Some(true) => (Some(then_branch), None),
                        Some(false) => (None, Some(else_branch)),
                        None => (Some(then_branch), Some(else_branch)),
                    };
                    let first =
                        then_branch.and_then(|branch| self.run(branch, changed.clone(), exits));
                    let second = else_branch.and_then(|branch| self.run(branch, changed, exits));
                    changed = match (first, second) {
                        (Some(mut first), Some(second)) => {
                            first.extend(second);
                            first
                        }
                        (first, second) => first.or(second)?,
                    };
                }
                // One pass is enough: a path through several of them ends with the same
                // writes as one that leaves the loop after the last pass that writes.
                HirStmt::For { body, .. } | HirStmt::While { body, .. } => {
                    let mut inner = LoopExits::default();
                    let end = self.run(body, changed.clone(), &mut inner);
                    changed.extend(end.into_iter().flatten());
                    changed.extend(inner.breaks);
                    changed.extend(inner.continues);
                }
                HirStmt::Break { .. } => {
                    exits.breaks.extend(changed);
                    return None;
                }
                HirStmt::Continue { .. } => {
                    exits.continues.extend(changed);
                    return None;
                }
                HirStmt::RuntimeError { .. } => return None,
                _ => {}
            }
        }
        Some(changed)
    }

    /// Whether `value` is what `variable` holds before the loop.
    fn restores(&self, variable: SymbolId, value: &HirExpr) -> bool {
        self.facts.before.get(&variable).is_some_and(|before| {
            self.stays(value)
                && self.analyzer.describe_small_request_expr(value).as_ref() == Some(before)
        })
    }

    /// The value of a condition that is the same constant on every pass.
    fn constant_test(&self, cond: &HirExpr) -> Option<bool> {
        match self.analyzer.fold_const(cond) {
            Ok(ConstValue::Bool(value)) if self.stays(cond) => Some(value),
            _ => None,
        }
    }

    /// Whether the loop changes nothing that `value` reads.
    fn stays(&self, value: &HirExpr) -> bool {
        changed_read(value, self.symbols, self.writes).is_none()
    }
}

/// What some statements write to a variable.
#[derive(Default)]
struct Writes<'s> {
    /// The most of them that one pass over the statements can run.
    times: usize,
    /// What the value depends on.
    values: Vec<&'s HirExpr>,
    /// What the variable is declared with.
    declared: Option<&'s HirExpr>,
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
            HirStmt::Assign {
                symbol,
                value,
                init,
                ..
            } => {
                let write = writes.entry(*symbol).or_default();
                if *init {
                    write.declared = Some(value);
                }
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
                        both.declared = both.declared.or(write.declared);
                    } else {
                        branch.insert(symbol, write);
                    }
                }
                for (symbol, write) in branch {
                    let all = writes.entry(symbol).or_default();
                    all.times += write.times;
                    all.values.extend(write.values);
                    all.declared = all.declared.or(write.declared);
                }
            }
            HirStmt::For { body, .. } | HirStmt::While { body, .. } => note_writes(body, writes),
            _ => {}
        }
    }
}

/// A variable that `value` depends on and that a loop changes. The loop makes
/// `writes`, and `symbols` variables were declared before it. One of those is
/// changed by any write, and one that the loop declares by a second write. What
/// the loop writes once is followed to what it reads.
fn changed_read(
    value: &HirExpr,
    symbols: usize,
    writes: &HashMap<SymbolId, Writes<'_>>,
) -> Option<SymbolId> {
    let mut seen = HashSet::new();
    let mut pending = vec![value];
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
            pending.extend(&write.values);
        });
        if changed.is_some() {
            return changed;
        }
    }
    None
}

/// The variables from before a loop that `value` comes from and that the loop writes.
/// The loop makes `writes`, and `symbols` variables were declared before it. A variable
/// that the loop declares starts again on each pass, and a request whose string is
/// fixed is ahead of any other write to it, so only its declaration is followed.
fn written_origins(
    value: &HirExpr,
    symbols: usize,
    writes: &HashMap<SymbolId, Writes<'_>>,
) -> Vec<SymbolId> {
    let mut seen = HashSet::new();
    let mut origins = Vec::new();
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        visit_expr(value, &mut |expr| {
            let HirExprKind::ReadVar { symbol, offset: 0 } = &expr.kind else {
                return;
            };
            let Some(write) = writes.get(symbol).filter(|_| seen.insert(*symbol)) else {
                return;
            };
            if (symbol.0 as usize) < symbols {
                origins.push(*symbol);
            } else if let Some(declared) = write.declared {
                pending.push(declared);
            } else {
                pending.extend(&write.values);
            }
        });
    }
    origins
}
