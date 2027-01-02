//! The check of the functions and methods that no call reaches.
//!
//! The analyzer reads the body of a function where a call expands it, because
//! only a call gives the parameters their types. A body that no call reaches
//! would therefore never be read. After the statements,
//! [`Analyzer::check_uncalled_functions`] walks each such body once, in the
//! script and in every linked library, and reports what follows from names
//! and scopes alone, with the reports that a call would give. Only an
//! `indicator(...)` used as a value differs: a call reports `E0212` for it.
//!
//! - a `:=` whose target cannot be assigned (`E0217`);
//! - an output or declaration call that a local scope may not hold (`E0254`,
//!   `E0214`);
//! - a `request.*` call whose result is not used (`E0242`);
//! - an unknown name (`E0201`, `E0202`, `E0237`, `E0238`, `E0239`, `E0243`);
//! - recursion (`E0224`).
//!
//! What depends on the type of a value is left to a call: fields, methods,
//! arguments and declared types. Where a name could be legal the walk is
//! silent, so it refuses no body that a call could accept. It is silent too
//! where a call refuses a name that is legal in Pine. That is a method that calls
//! the built-in one of its own name with the same parameters, and `m(x)`, which
//! a call reads as the function or the output `m` where a method `m` can be
//! meant.
//!
//! The walk only reads the analysis and adds errors to it, so it changes nothing
//! in a script that compiles. No list of the script or of a library is searched
//! again for a name that was looked up before, so the work follows the size of
//! the bodies.

use crate::drawings::drawing_list;
use crate::exprs::{declared_above, head_segment};
use crate::stmts::Unassignable;
use crate::*;
use pinewasm_hir::footprint;
use std::cell::RefCell;

/// A definition that no call reached.
struct Uncalled {
    def: Rc<ast::FuncDef>,
    /// What a report of recursion calls it.
    display: String,
}

/// The names that the bodies of one namespace, the script or a library, can use
/// besides those that the analyzer finds by name.
struct Namespace<'a> {
    /// The global variables, each at its first declaration.
    globals: &'a HashMap<String, Span>,
    /// The methods of the namespace, by name alone.
    methods: &'a HashSet<String>,
    /// The functions and methods of each library, and whether one of that name
    /// is exported.
    exports: &'a [HashMap<String, bool>],
    /// The names of the methods that each library exports.
    exported_methods: &'a [HashSet<String>],
    /// The libraries that the namespace imports.
    imports: Vec<usize>,
    /// The aliases of imports whose library was not supplied. What such a
    /// library holds is not known.
    unresolved: HashSet<String>,
    /// The types and enums that names were found to be, and the receivers that
    /// written types were found to be. The analyzer looks at each type of a
    /// library for a name, so each name is looked up once.
    types: RefCell<HashMap<String, Option<String>>>,
    enums: RefCell<HashMap<String, Option<String>>>,
    receivers: RefCell<HashMap<String, Option<String>>>,
}

/// The answer to `name` in `found`, worked out with `find` the first time.
fn found_once(
    found: &RefCell<HashMap<String, Option<String>>>,
    name: &str,
    find: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    if let Some(answer) = found.borrow().get(name) {
        return answer.clone();
    }
    let answer = find(name);
    let mut found = found.borrow_mut();
    found.insert(name.to_string(), answer.clone());
    answer
}

/// What a visible name of a body is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Binding {
    /// A variable that `:=` may change.
    Local,
    /// The parameter at this position.
    Parameter(usize),
    /// The counter of a `for`.
    Counter,
    /// A variable declared `const`.
    Const,
}

/// An error in a body.
enum Finding<'a> {
    Unassignable(&'a ast::Ident, Unassignable),
    GlobalOnlyCall(&'static str, Span),
    BareRequest(&'a str, Span),
    IndicatorCall(Span),
    UnknownIdentifier {
        ident: &'a ast::Ident,
        declared_below: bool,
    },
    UnknownFunction {
        callee: &'a ast::Ident,
        declared_below: bool,
    },
    UnknownEnumMember {
        enum_name: String,
        member: &'a str,
        span: Span,
    },
    UnknownDrawingMember {
        kind: DrawKind,
        callee: &'a ast::Ident,
    },
    UnknownTypeMember {
        type_name: String,
        member: &'a str,
        span: Span,
    },
    /// A method of a list of drawings, such as `line.all`.
    UnknownListMethod {
        kind: DrawKind,
        method: &'a str,
        span: Span,
    },
    MissingExport {
        alias: &'a str,
        fname: &'a str,
        defined: bool,
        span: Span,
    },
}

/// A call in a body of a function that has one definition.
#[derive(Clone, Copy)]
struct CallEdge {
    /// The definition that is called.
    callee: Span,
    call: Span,
}

impl<'r> Analyzer<'r> {
    /// Check every function and method whose body no call analyzed, in the
    /// script and in every linked library. Run this after the statements, when
    /// every call has been analyzed, so that a body is reported by its calls or
    /// here, never by both.
    pub(crate) fn check_uncalled_functions(&mut self, program: &ast::Program) {
        let exports: Vec<HashMap<String, bool>> = (0..self.libs.units.len())
            .map(|unit| self.library_exports(unit))
            .collect();
        let exported_methods: Vec<HashSet<String>> = self
            .lib_methods
            .iter()
            .map(|methods| {
                let exported = methods
                    .iter()
                    .filter(|(_, defs)| defs.iter().any(|def| def.exported));
                exported.map(|((_, name), _)| name.clone()).collect()
            })
            .collect();
        for unit in std::iter::once(None).chain((0..self.libs.units.len()).map(Some)) {
            let uncalled = self.uncalled_definitions(unit);
            if uncalled.is_empty() {
                continue;
            }
            let globals = match unit {
                None => global_names(program.items.iter().filter_map(|item| match item {
                    ast::Item::Stmt(stmt) => Some(stmt),
                    _ => None,
                })),
                Some(unit) => global_names(&self.libs.units[unit].globals),
            };
            let unresolved = match unit {
                None => {
                    let aliases = program.items.iter().filter_map(|item| match item {
                        ast::Item::Import(import) => Some(&import.alias.name),
                        _ => None,
                    });
                    let resolved = &self.libs.main_aliases;
                    aliases
                        .filter(|alias| !resolved.contains_key(*alias))
                        .cloned()
                        .collect()
                }
                // Such an import inside a library stops the compile earlier.
                Some(_) => HashSet::new(),
            };
            // A library's names mean what they mean in the library.
            if let Some(unit) = unit {
                self.lib_ctx.push(LibFrame { unit });
            }
            let methods = self.current_methods().into_iter().flat_map(HashMap::keys);
            let methods = methods.map(|(_, name)| name.clone()).collect();
            let names = Namespace {
                globals: &globals,
                methods: &methods,
                exports: &exports,
                exported_methods: &exported_methods,
                imports: self.imported_units(),
                unresolved,
                types: RefCell::default(),
                enums: RefCell::default(),
                receivers: RefCell::default(),
            };
            let mut calls = Vec::with_capacity(uncalled.len());
            for Uncalled { def, .. } in &uncalled {
                let mut walk = Walk::new(self, &names, def);
                walk.block(&def.body);
                let Walk {
                    findings, edges, ..
                } = walk;
                calls.push(edges);
                for finding in findings {
                    self.report_finding(finding);
                }
            }
            self.report_uncalled_recursion(&uncalled, &calls);
            if unit.is_some() {
                self.lib_ctx.pop();
            }
        }
    }

    /// The names of a library's functions and methods, and whether one of that
    /// name is exported.
    fn library_exports(&self, unit: usize) -> HashMap<String, bool> {
        let mut exports = HashMap::new();
        let functions = self.lib_functions[unit].iter();
        let methods = self.lib_methods[unit].iter();
        for (name, defs) in functions.chain(methods.map(|((_, name), defs)| (name, defs))) {
            *exports.entry(name.clone()).or_default() |= defs.iter().any(|def| def.exported);
        }
        exports
    }

    /// The methods of the current namespace.
    fn current_methods(&self) -> Option<&HashMap<(String, String), Overloads>> {
        match self.lib_ctx.last() {
            Some(frame) => self.lib_methods.get(frame.unit),
            None => Some(&self.methods),
        }
    }

    /// The definitions of the script, or of a library, whose bodies no call
    /// analyzed, in source order.
    fn uncalled_definitions(&self, unit: Option<usize>) -> Vec<Uncalled> {
        let (functions, methods) = match unit {
            None => (&self.functions, &self.methods),
            Some(unit) => (&self.lib_functions[unit], &self.lib_methods[unit]),
        };
        let functions = functions.iter().map(|(name, defs)| (None, name, defs));
        let methods = methods
            .iter()
            .map(|((receiver, name), defs)| (Some(receiver), name, defs));
        let mut uncalled = Vec::new();
        for (receiver, name, defs) in functions.chain(methods) {
            for def in defs {
                if !self.analyzed_functions.contains(&def.span) {
                    uncalled.push(Uncalled {
                        def: Rc::clone(def),
                        display: match receiver {
                            Some(receiver) => format!("{receiver}.{name}"),
                            None => name.clone(),
                        },
                    });
                }
            }
        }
        uncalled.sort_by_key(|uncalled| uncalled.def.span.start);
        uncalled
    }

    /// Whether values of the type with the key `receiver` have a built-in method
    /// `method`.
    fn is_built_in_method(&self, receiver: &str, method: &str) -> bool {
        if self.types.contains_key(receiver) && method == "copy" {
            return true;
        }
        // The name of a collection type is what comes before its elements.
        let namespace = receiver.split('<').next().unwrap_or(receiver);
        let function = format!("{namespace}.{method}");
        self.registry.lookup_function(&function).is_some()
            || pinewasm_hir::drawing::drawing_function_spec(&function).is_some()
            || is_footprint_function(&function)
    }

    fn report_finding(&mut self, finding: Finding<'_>) {
        match finding {
            Finding::Unassignable(target, why) => self.report_unassignable(target, why),
            Finding::GlobalOnlyCall(name, span) => self.report_global_only_call(name, span),
            Finding::BareRequest(name, span) => self.report_bare_request(name, span),
            Finding::IndicatorCall(span) => self.report_local_indicator_call(span),
            Finding::UnknownIdentifier {
                ident,
                declared_below,
            } => self.report_unknown_identifier(ident, declared_below),
            Finding::UnknownFunction {
                callee,
                declared_below,
            } => self.report_unknown_function(callee, declared_below),
            Finding::UnknownEnumMember {
                enum_name,
                member,
                span,
            } => self.report_unknown_enum_member(&enum_name, member, span),
            Finding::UnknownDrawingMember { kind, callee } => {
                let member = callee.name.rsplit('.').next().unwrap_or_default();
                self.report_unknown_drawing_member(kind, member, callee.span);
            }
            Finding::UnknownTypeMember {
                type_name,
                member,
                span,
            } => self.report_unknown_type_member(&type_name, member, span, None),
            Finding::UnknownListMethod { kind, method, span } => {
                let list = Type::Array(Box::new(Type::Object(kind.type_name().to_string())));
                self.report_unknown_method(&list.describe(), "array", method, span);
            }
            Finding::MissingExport {
                alias,
                fname,
                defined,
                span,
            } => self.report_missing_export(alias, fname, defined, span),
        }
    }

    /// Report each call that closes a cycle among `uncalled`, whose bodies hold
    /// `calls`. A call of a definition that a call analyzed is not followed:
    /// what that one calls was analyzed with it. The search keeps its own
    /// stack, because a chain of calls can be as long as the source.
    fn report_uncalled_recursion(&mut self, uncalled: &[Uncalled], calls: &[Vec<CallEdge>]) {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum State {
            New,
            OnPath,
            Done,
        }
        let places: HashMap<Span, usize> = uncalled
            .iter()
            .enumerate()
            .map(|(place, uncalled)| (uncalled.def.span, place))
            .collect();
        let mut states = vec![State::New; uncalled.len()];
        let mut closing = Vec::new();
        for start in 0..uncalled.len() {
            if states[start] != State::New {
                continue;
            }
            states[start] = State::OnPath;
            // Each function on the path, with the number of its calls that were followed.
            let mut path = vec![(start, 0)];
            while let Some((place, followed)) = path.last_mut() {
                let Some(edge) = calls[*place].get(*followed) else {
                    states[*place] = State::Done;
                    path.pop();
                    continue;
                };
                *followed += 1;
                let Some(&callee) = places.get(&edge.callee) else {
                    continue;
                };
                match states[callee] {
                    State::New => {
                        states[callee] = State::OnPath;
                        path.push((callee, 0));
                    }
                    State::OnPath => closing.push((edge.call, callee)),
                    State::Done => {}
                }
            }
        }
        closing.sort_by_key(|(call, _)| (call.start, call.end));
        for (call, callee) in closing {
            self.report_recursion(&uncalled[callee].display, call);
        }
    }
}

/// The variables that top-level statements declare, each at its first declaration.
fn global_names<'a>(stmts: impl IntoIterator<Item = &'a ast::Stmt>) -> HashMap<String, Span> {
    let mut globals = HashMap::new();
    let mut declare = |name: &ast::Ident| {
        if name.name != DISCARD_NAME {
            globals.entry(name.name.clone()).or_insert(name.span);
        }
    };
    for stmt in stmts {
        match stmt {
            ast::Stmt::Assign { name, .. } => declare(name),
            ast::Stmt::Destructure { targets, .. } => targets.iter().for_each(&mut declare),
            _ => {}
        }
    }
    globals
}

/// The walk of one body. It follows the analyzer: the order in which a
/// statement reads and declares names, where a scope starts, and which meaning
/// of a name comes first.
struct Walk<'a, 'n, 'r> {
    analyzer: &'n Analyzer<'r>,
    names: &'n Namespace<'n>,
    def: &'a ast::FuncDef,
    /// The scopes of the body, innermost last. The first one holds the parameters.
    scopes: Vec<HashMap<&'a str, Binding>>,
    findings: Vec<Finding<'a>>,
    edges: Vec<CallEdge>,
}

impl<'a, 'n, 'r> Walk<'a, 'n, 'r> {
    fn new(analyzer: &'n Analyzer<'r>, names: &'n Namespace<'n>, def: &'a ast::FuncDef) -> Self {
        let parameters = def.params.iter().enumerate();
        Walk {
            analyzer,
            names,
            def,
            scopes: vec![parameters
                .map(|(place, param)| (param.name.name.as_str(), Binding::Parameter(place)))
                .filter(|(name, _)| *name != DISCARD_NAME)
                .collect()],
            findings: Vec::new(),
            edges: Vec::new(),
        }
    }

    // -- names --------------------------------------------------------------

    fn local(&self, name: &str) -> Option<Binding> {
        let mut scopes = self.scopes.iter().rev();
        scopes.find_map(|scope| scope.get(name).copied())
    }

    /// Whether the global `name` is declared above the function (`Some(true)`)
    /// or below it.
    fn global(&self, name: &str) -> Option<bool> {
        let declaration = self.names.globals.get(name)?;
        Some(declared_above(*declaration, self.def.span))
    }

    /// Whether `name` is a variable that the body can see.
    fn is_variable(&self, name: &str) -> bool {
        self.local(name).is_some() || self.global(name) == Some(true)
    }

    /// Whether the variable that a dotted or plain name starts with is a global
    /// declared below the function.
    fn declared_below(&self, name: &str) -> bool {
        self.global(head_segment(name)) == Some(false)
    }

    /// Whether a dotted name starts with the alias of an import whose library was
    /// not supplied.
    fn is_unresolved(&self, name: &str) -> bool {
        let alias = name.split_once('.').map(|(alias, _)| alias);
        alias.is_some_and(|alias| self.names.unresolved.contains(alias))
    }

    /// Whether an imported library exports a method `name`, or may export one
    /// because it was not supplied.
    fn may_import_method(&self, name: &str) -> bool {
        let mut imports = self.names.imports.iter();
        !self.names.unresolved.is_empty()
            || imports.any(|&unit| self.names.exported_methods[unit].contains(name))
    }

    /// The targets of a tuple replace what the scope had under their names.
    fn redeclare(&mut self, name: &'a ast::Ident, binding: Binding) {
        if name.name != DISCARD_NAME {
            let scope = self.scopes.last_mut().expect("a body has a scope");
            scope.insert(&name.name, binding);
        }
    }

    /// `=` declares a name once in a scope; the first declaration stays.
    fn declare(&mut self, name: &'a ast::Ident, binding: Binding) {
        if name.name != DISCARD_NAME {
            let scope = self.scopes.last_mut().expect("a body has a scope");
            scope.entry(&name.name).or_insert(binding);
        }
    }

    // -- statements ---------------------------------------------------------

    fn block(&mut self, stmts: &'a [ast::Stmt]) {
        self.block_with(&[], stmts);
    }

    /// A block whose scope starts with `declared`.
    fn block_with(&mut self, declared: &[(&'a ast::Ident, Binding)], stmts: &'a [ast::Stmt]) {
        self.scopes.push(HashMap::new());
        for (name, binding) in declared {
            self.declare(name, *binding);
        }
        for (index, stmt) in stmts.iter().enumerate() {
            self.stmt(stmt);
            // The last statement is the value of the block.
            if index + 1 < stmts.len() {
                self.bare_request(stmt);
            }
        }
        self.scopes.pop();
    }

    /// Find a statement that is a `request.*` call.
    fn bare_request(&mut self, stmt: &'a ast::Stmt) {
        let ast::Stmt::Expr { expr, span } = stmt else {
            return;
        };
        if let Some(name) = self.analyzer.bare_request(expr) {
            // A variable can have the name of the namespace.
            if !self.is_variable(head_segment(name)) {
                self.findings.push(Finding::BareRequest(name, *span));
            }
        }
    }

    fn stmt(&mut self, stmt: &'a ast::Stmt) {
        match stmt {
            ast::Stmt::Assign {
                name,
                value,
                annotation,
                ..
            } => {
                self.expr(value);
                let qualifier = annotation.as_ref().and_then(|a| a.qualifier);
                let is_const = qualifier == Some(ast::TypeQualifier::Const);
                self.declare(
                    name,
                    if is_const {
                        Binding::Const
                    } else {
                        Binding::Local
                    },
                );
            }
            ast::Stmt::Reassign { name, value, .. } => {
                self.expr(value);
                self.reassign(name);
            }
            ast::Stmt::Destructure { targets, value, .. } => {
                self.expr(value);
                for target in targets {
                    self.redeclare(target, Binding::Local);
                }
            }
            ast::Stmt::Expr { expr, .. } => self.expr(expr),
            ast::Stmt::If(stmt) => {
                self.branches(&stmt.cond, &stmt.then_branch, stmt.else_branch.as_deref());
            }
            ast::Stmt::Once(once) => {
                if let Some(cond) = &once.cond {
                    self.expr(cond);
                }
                self.block(&once.body);
            }
            ast::Stmt::For(stmt) => {
                self.expr(&stmt.start);
                self.expr(&stmt.end);
                if let Some(step) = &stmt.step {
                    self.expr(step);
                }
                self.block_with(&[(&stmt.counter, Binding::Counter)], &stmt.body);
            }
            ast::Stmt::ForIn(stmt) => {
                self.expr(&stmt.iterable);
                let names = stmt.index.iter().chain([&stmt.element]);
                let names: Vec<_> = names.map(|name| (name, Binding::Local)).collect();
                self.block_with(&names, &stmt.body);
            }
            ast::Stmt::While(stmt) => {
                self.expr(&stmt.cond);
                self.block(&stmt.body);
            }
            ast::Stmt::Switch(switch) => self.switch(switch),
            ast::Stmt::Break { .. } | ast::Stmt::Continue { .. } => {}
        }
    }

    fn branches(
        &mut self,
        cond: &'a ast::Expr,
        then_branch: &'a [ast::Stmt],
        else_branch: Option<&'a [ast::Stmt]>,
    ) {
        self.expr(cond);
        self.block(then_branch);
        if let Some(else_branch) = else_branch {
            self.block(else_branch);
        }
    }

    fn switch(&mut self, switch: &'a ast::SwitchStmt) {
        if let Some(subject) = &switch.subject {
            self.expr(subject);
        }
        for arm in &switch.arms {
            if let Some(label) = &arm.label {
                self.expr(label);
            }
            self.block(&arm.body);
        }
    }

    fn reassign(&mut self, target: &'a ast::Ident) {
        let name = target.name.as_str();
        // A field of a variable: whether it can be written depends on its type.
        if name.contains('.') && self.is_variable(head_segment(name)) {
            return;
        }
        let why = match self.local(name) {
            Some(Binding::Local) => return,
            Some(Binding::Parameter(_)) => Unassignable::Parameter,
            Some(Binding::Counter) => Unassignable::Counter,
            Some(Binding::Const) => Unassignable::Const,
            None if self.global(name) == Some(true) => Unassignable::Global,
            None => match self.analyzer.registry.lookup_series(name) {
                Some(series) => Unassignable::BuiltIn(series),
                None => Unassignable::Unknown {
                    declared_below: self.declared_below(name),
                },
            },
        };
        self.findings.push(Finding::Unassignable(target, why));
    }

    // -- expressions --------------------------------------------------------

    fn expr(&mut self, expr: &'a ast::Expr) {
        match expr {
            ast::Expr::Int { .. }
            | ast::Expr::Float { .. }
            | ast::Expr::Bool { .. }
            | ast::Expr::Na { .. }
            | ast::Expr::Str { .. }
            | ast::Expr::Color { .. } => {}
            ast::Expr::Ident(ident) => self.value(ident),
            ast::Expr::Unary { operand, .. } => self.expr(operand),
            ast::Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ast::Expr::Ternary {
                cond,
                then_e,
                else_e,
                ..
            } => {
                self.expr(cond);
                self.expr(then_e);
                self.expr(else_e);
            }
            ast::Expr::Call {
                callee,
                args,
                type_args,
                generic,
                span,
            } => {
                // An element type makes the call a constructor of a collection.
                if type_args.is_empty() {
                    self.callee(callee, args, *generic, *span);
                }
                // The arguments of a misplaced declaration are not read.
                let called = self.findings.last();
                if !matches!(called, Some(Finding::IndicatorCall(at)) if at == span) {
                    self.args(args);
                }
            }
            // Which method this is depends on the type of the receiver.
            ast::Expr::MethodCall { receiver, args, .. } => {
                self.expr(receiver);
                self.args(args);
            }
            ast::Expr::FieldAccess { receiver, .. } => self.expr(receiver),
            ast::Expr::History { target, offset, .. } => {
                self.expr(target);
                self.expr(offset);
            }
            ast::Expr::Group { inner, .. } => self.expr(inner),
            ast::Expr::If(expr) => {
                self.branches(&expr.cond, &expr.then_branch, expr.else_branch.as_deref());
            }
            ast::Expr::Switch(switch) => self.switch(switch),
            ast::Expr::Loop(stmt) => self.stmt(stmt),
            ast::Expr::Tuple { elements, .. } => {
                for element in elements {
                    self.expr(element);
                }
            }
        }
    }

    fn args(&mut self, args: &'a [ast::CallArg]) {
        for arg in args {
            self.expr(&arg.value);
        }
    }

    /// `name` where a value belongs. The order is that of
    /// [`Analyzer::analyze_ident`].
    fn value(&mut self, ident: &'a ast::Ident) {
        let name = ident.name.as_str();
        if self.enum_member(name, ident.span) || self.is_variable(head_segment(name)) {
            return;
        }
        let registry = self.analyzer.registry;
        if drawing_list(name).is_some()
            || registry.lookup_series(name).is_some()
            || registry.lookup_constant(name).is_some()
            || registry.lookup_function(name).is_some()
            || self.analyzer.current_functions().contains_key(name)
            || self.is_unresolved(name)
        {
            return;
        }
        self.findings.push(Finding::UnknownIdentifier {
            ident,
            declared_below: self.declared_below(name),
        });
    }

    /// Whether the part of `name` before its last dot is an enum. The enum may
    /// lack the member. That is no error if a variable has the name of the enum.
    fn enum_member(&mut self, name: &'a str, span: Span) -> bool {
        let Some((enum_name, member)) = name.rsplit_once('.') else {
            return false;
        };
        let find = |name: &str| self.analyzer.enum_type_name(name);
        let Some(enum_name) = found_once(&self.names.enums, enum_name, find) else {
            return false;
        };
        let variant = self.analyzer.enums[&enum_name].variant_index(member);
        if variant.is_none() && !self.is_variable(head_segment(name)) {
            self.findings.push(Finding::UnknownEnumMember {
                enum_name,
                member,
                span,
            });
        }
        true
    }

    /// The name of a called function. The order is that of
    /// [`Analyzer::analyze_call_expr`].
    fn callee(
        &mut self,
        callee: &'a ast::Ident,
        args: &'a [ast::CallArg],
        generic: bool,
        span: Span,
    ) {
        let analyzer = self.analyzer;
        let name = callee.name.as_str();
        if let Some((_, alias, function)) = analyzer.library_call(name, generic) {
            // A variable and a type of that name come before the library.
            if self.is_variable(alias) {
                self.own_method_edge(alias, function, span, false);
            } else if let Some(type_name) = analyzer.declared_type(alias) {
                self.findings.push(Finding::UnknownTypeMember {
                    type_name,
                    member: function,
                    span: callee.span,
                });
            }
            return;
        }
        if DrawKind::from_array_constructor_name(name).is_some() {
            return;
        }
        if let Some((prefix, "new" | "copy")) = name.rsplit_once('.') {
            // A record can have the name of a drawing namespace.
            let record = |ty: String| ty != prefix;
            if ObjectTypeDecl::is_builtin_name(prefix)
                && analyzer.object_type_name(prefix).is_some_and(record)
            {
                return;
            }
        }
        if let Some((kind, _)) = analyzer.split_drawing_callee(name) {
            // A variable can have the name of the namespace, and so can an import
            // that is missing. What a known import exports is settled above.
            let shadowed = self.is_variable(head_segment(name)) || self.is_unresolved(name);
            if !shadowed && pinewasm_hir::drawing::drawing_function_spec(name).is_none() {
                self.findings
                    .push(Finding::UnknownDrawingMember { kind, callee });
            }
            return;
        }
        if is_footprint_function(name) || is_cast_name(name) {
            return;
        }
        if let Some((prefix, member)) = name.rsplit_once('.') {
            let find = |name: &str| analyzer.object_type_name(name);
            if let Some(type_name) = found_once(&self.names.types, prefix, find) {
                if matches!(member, "new" | "copy") {
                    return;
                }
                if self.is_variable(head_segment(name)) {
                    // A variable can have the name of its type.
                    self.own_method_edge(prefix, member, span, false);
                } else {
                    self.findings.push(Finding::UnknownTypeMember {
                        type_name,
                        member,
                        span: callee.span,
                    });
                }
                return;
            }
        }
        // A method can be called like a function, so this may be a call of one.
        let own_method = self.names.methods.contains(name);
        if let Some(function) = analyzer.registry.lookup_function(name) {
            match function.kind {
                _ if own_method => {}
                BuiltinFunctionKind::Plot
                | BuiltinFunctionKind::Display(_)
                | BuiltinFunctionKind::AlertCondition => {
                    let finding = Finding::GlobalOnlyCall(function.name, span);
                    self.findings.push(finding);
                }
                BuiltinFunctionKind::Indicator => {
                    self.findings.push(Finding::IndicatorCall(span));
                }
                _ => {}
            }
            return;
        }
        if let Some((receiver, method)) = name.rsplit_once('.') {
            // A method of a variable, of a field of one, or of an enum member.
            if self.is_variable(head_segment(receiver)) {
                self.own_method_edge(receiver, method, span, false);
                return;
            }
            if self.enum_member(receiver, callee.span) || self.built_in_receiver(receiver, method) {
                return;
            }
            // An import does not hide the list. Every other method is unknown.
            if let Some(kind) = drawing_list(receiver) {
                self.findings.push(Finding::UnknownListMethod {
                    kind,
                    method,
                    span: callee.span,
                });
                return;
            }
        }
        if let Some((alias, fname)) = name.split_once('.') {
            if let Some(unit) = analyzer.resolve_alias(alias) {
                let exported = self.names.exports[unit].get(fname);
                if exported != Some(&true) {
                    self.findings.push(Finding::MissingExport {
                        alias,
                        fname,
                        defined: exported.is_some(),
                        span: callee.span,
                    });
                }
                return;
            }
            if self.is_unresolved(name) {
                return;
            }
        }
        if let Some(defs) = analyzer.current_functions().get(name) {
            if !own_method {
                self.edge(defs, span);
            }
            return;
        }
        if own_method {
            if let Some(ast::CallArg {
                name: None,
                value: ast::Expr::Ident(receiver),
                ..
            }) = args.first()
            {
                self.own_method_edge(&receiver.name, name, span, true);
            }
            return;
        }
        // A value that is called is known; that it is no function is left to a call.
        if analyzer.registry.lookup_series(name).is_some()
            || analyzer.registry.lookup_constant(name).is_some()
            || self.is_variable(name)
        {
            return;
        }
        self.findings.push(Finding::UnknownFunction {
            callee,
            declared_below: self.declared_below(name),
        });
    }

    /// Note a call of a lone definition. Which one of several a call means
    /// depends on the types of its arguments.
    fn edge(&mut self, defs: &[Rc<ast::FuncDef>], call: Span) {
        if let [def] = defs {
            let callee = def.span;
            self.edges.push(CallEdge { callee, call });
        }
    }

    /// Whether `receiver` is a built-in variable or constant and `method` can be
    /// one of its methods. Whether the types fit is left to a call.
    fn built_in_receiver(&self, receiver: &str, method: &str) -> bool {
        let registry = self.analyzer.registry;
        if drawing_list(receiver).is_some() {
            if registry
                .lookup_function(&format!("array.{method}"))
                .is_some()
            {
                return true;
            }
        } else if registry.lookup_series(receiver).is_none()
            && registry.lookup_constant(receiver).is_none()
            && registry
                .lookup_function(receiver)
                .is_none_or(|function| function.variable_ta().is_none())
        {
            return false;
        }
        self.names.methods.contains(method) || self.may_import_method(method)
    }

    /// Note a call of a method on a parameter whose type is written in the
    /// definition. A built-in or imported method of that name is left out: a
    /// method can replace it, and then this may be a call of the replaced one. The
    /// call is `receiver.method(...)`, or `method(receiver, ...)` in the `function_form`.
    fn own_method_edge(&mut self, receiver: &str, method: &str, call: Span, function_form: bool) {
        let Some(Binding::Parameter(place)) = self.local(receiver) else {
            return;
        };
        let declared = self.def.params[place].ty.as_ref();
        let of_method = self.def.receiver.as_ref().filter(|_| place == 0);
        let Some(ty) = declared.or(of_method) else {
            return;
        };
        let analyzer = self.analyzer;
        let find = |_: &str| analyzer.receiver_type_key(ty);
        let Some(receiver_type) = found_once(&self.names.receivers, &ty.describe(), find) else {
            return;
        };
        let methods = analyzer.current_methods();
        let of_type = |receiver: &str| methods?.get(&(receiver.to_string(), method.to_string()));
        // In the function form an `int` receiver reaches a `float` method too. With
        // both, the one that a call means depends on the other arguments.
        let widened = of_type("float").filter(|_| function_form && receiver_type == "int");
        let ((Some(defs), None) | (None, Some(defs))) = (of_type(&receiver_type), widened) else {
            return;
        };
        if !analyzer.is_built_in_method(&receiver_type, method) && !self.may_import_method(method) {
            self.edge(defs, call);
        }
    }
}

/// Whether `name` is one of the functions of the footprint namespaces, which
/// the registry does not hold.
pub(crate) fn is_footprint_function(name: &str) -> bool {
    match name.split_once('.') {
        Some(("request", "footprint")) => true,
        Some((footprint::FOOTPRINT_TYPE, member)) => {
            member == "get_row_by_price" || footprint::footprint_field(member).is_some()
        }
        Some((footprint::VOLUME_ROW_TYPE, member)) => footprint::volume_row_field(member).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn parsed(source: &str) -> ast::Program {
        let parsed = pinewasm_parse::parse(source);
        let errors = parsed.diagnostics.iter().filter(|d| d.is_error());
        assert_eq!(errors.count(), 0, "{:?}\n{source}", parsed.diagnostics);
        parsed.program
    }

    fn analyzer() -> Analyzer<'static> {
        Analyzer::new(
            BuiltinRegistry::standard_ref(),
            ImportedLibraries::default(),
        )
    }

    fn errors(analyzer: Analyzer<'_>) -> Vec<Diagnostic> {
        let found = analyzer.diagnostics.finish().into_iter();
        found.filter(Diagnostic::is_error).collect()
    }

    /// Every version 6 script of the repository that compiles without other
    /// sources, by its path.
    fn accepted_scripts() -> Vec<(String, ast::Program)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut scripts = Vec::new();
        for folder in [
            "tests/compile-pass",
            "tests/regression",
            "benchmarks/workloads",
            "crates/pinewasm_migrate/tests/scripts",
        ] {
            for entry in std::fs::read_dir(root.join(folder)).expect("a folder of scripts") {
                let path = entry.expect("a file").path();
                if path.extension().is_none_or(|extension| extension != "pine") {
                    continue;
                }
                let source = std::fs::read_to_string(&path).expect("a script");
                let parsed = pinewasm_parse::parse(&source);
                if parsed.diagnostics.iter().any(Diagnostic::is_error) {
                    continue;
                }
                let mut first = analyzer();
                first.analyze_script(&parsed.program);
                if errors(first).is_empty() {
                    scripts.push((path.display().to_string(), parsed.program));
                }
            }
        }
        assert!(scripts.len() >= 60, "{} scripts", scripts.len());
        scripts
    }

    /// The walk must not refuse what a call accepts. So it reads every body here
    /// as if nothing had called it.
    #[test]
    fn the_walk_accepts_every_body_that_the_analyzer_accepts() {
        let mut bodies = 0;
        for (path, program) in accepted_scripts() {
            let mut analyzer = analyzer();
            analyzer.analyze_script(&program);
            analyzer.analyzed_functions.clear();
            bodies += analyzer.uncalled_definitions(None).len();
            analyzer.check_uncalled_functions(&program);
            assert_eq!(errors(analyzer), [], "{path}");
        }
        assert!(bodies >= 60, "{bodies} bodies");
    }

    /// The statements of a script read as the body of a function. Only the
    /// outputs do not belong there.
    #[test]
    fn the_walk_accepts_the_statements_of_every_script_but_the_outputs() {
        for (path, mut program) in accepted_scripts() {
            let mut body = Vec::new();
            program.items.retain(|item| match item {
                ast::Item::Stmt(stmt) => {
                    body.push(stmt.clone());
                    false
                }
                _ => true,
            });
            let name = |name: &str| ast::Ident {
                name: name.to_string(),
                span: Span::dummy(),
            };
            program.items.push(ast::Item::FuncDef(ast::FuncDef {
                name: name("whole_script"),
                params: Vec::new(),
                body,
                receiver: None,
                exported: false,
                span: Span::dummy(),
            }));
            let mut analyzer = analyzer();
            analyzer.seed_drawing_types();
            analyzer.seed_footprint_types();
            analyzer.collect_enums(&program);
            analyzer.collect_types(&program);
            analyzer.collect_functions(&program);
            // The functions of the script read globals that are not there now.
            let functions = analyzer.functions.iter();
            let functions = functions.filter(|(name, _)| *name != "whole_script");
            let methods = analyzer.methods.values().chain(functions.map(|(_, f)| f));
            let spans: Vec<Span> = methods.flatten().map(|def| def.span).collect();
            analyzer.analyzed_functions.extend(spans);
            analyzer.check_uncalled_functions(&program);
            for error in errors(analyzer) {
                assert_eq!(
                    error.code.as_deref(),
                    Some(codes::E0254),
                    "{path}: {error:?}"
                );
            }
        }
    }

    #[test]
    fn every_built_in_name_is_known_to_the_walk() {
        let registry = BuiltinRegistry::standard_ref();
        let series = registry.series().map(|(name, _)| name.to_string());
        let constants = registry.constants().map(|c| c.name.to_string());
        let functions: Vec<String> = registry.functions().map(|f| f.name.to_string()).collect();
        let drawings = pinewasm_hir::drawing::drawing_function_surface();
        let footprints = footprint::FOOTPRINT_FIELDS.iter().map(|f| ("footprint", f));
        let rows = footprint::VOLUME_ROW_FIELDS
            .iter()
            .map(|f| ("volume_row", f));
        let fields = footprints.chain(rows);
        let values: Vec<String> = series
            .chain(constants)
            .chain(functions.iter().cloned())
            .collect();
        let calls: Vec<String> = functions
            .into_iter()
            .chain(drawings.iter().map(|spec| spec.name.clone()))
            .chain(fields.map(|(ns, field)| format!("{ns}.{}", field.name)))
            .collect();
        assert!(values.len() > 700 && calls.len() > 500);
        let values = values.iter().map(|name| format!("    x := {name}\n"));
        let calls = calls.iter().map(|name| format!("    x := {name}()\n"));
        let lines: String = values.chain(calls).collect();
        let program = parsed(&format!("//@version=6\nf() =>\n    x = 1\n{lines}    1\n"));
        let mut analyzer = analyzer();
        analyzer.analyze_script(&program);
        let mut refused = std::collections::BTreeSet::new();
        for error in errors(analyzer) {
            let code = error.code.as_deref();
            assert!(
                matches!(code, Some(codes::E0254 | codes::E0214)),
                "{error:?}"
            );
            refused.insert(error.message);
        }
        // Eleven outputs and `indicator`.
        assert_eq!(refused.len(), 12, "{refused:?}");
    }
}
