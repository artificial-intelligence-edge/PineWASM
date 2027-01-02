//! Call dispatch and expansion: collection method-call desugaring, call-site
//! resolution, user-function and library-call inlining, and the cast /
//! pure-builtin / `timestamp` call families.

use crate::drawings::drawing_list;
use crate::exprs::{declared_below_note, head_segment};
use crate::*;
use pinewasm_hir::footprint::{
    FpField, FOOTPRINT_FIELDS, FOOTPRINT_TYPE, VOLUME_ROW_FIELDS, VOLUME_ROW_TYPE,
};
use pinewasm_hir::TickerFunc;
use std::borrow::Cow;

/// Resolve the fast path for a user-function call with exactly one collected
/// candidate. Its parameter and argument checks still run during expansion.
pub(crate) fn singleton_overload_index(candidate_count: usize) -> Option<usize> {
    if candidate_count == 1 {
        Some(0)
    } else {
        None
    }
}

/// What a method call resolves to when a built-in method can have its name.
enum BuiltinOverload {
    /// The user's methods to select from.
    User(MethodSet),
    /// A built-in method has the name, and no user's method fits. This is
    /// the analyzed built-in call.
    Builtin(HirExpr),
}

/// Whether the built-in object type `name` has the functions of its namespace
/// as methods (`fp.poc()`).
fn is_footprint_type(name: &str) -> bool {
    matches!(name, FOOTPRINT_TYPE | VOLUME_ROW_TYPE)
}

/// The accessors of a footprint object type: those that read a field, and the
/// one that looks for a row.
fn footprint_accessors(type_name: &str) -> (&'static [FpField], Option<&'static str>) {
    match type_name {
        FOOTPRINT_TYPE => (FOOTPRINT_FIELDS, Some("get_row_by_price")),
        VOLUME_ROW_TYPE => (VOLUME_ROW_FIELDS, None),
        _ => (&[], None),
    }
}

fn is_footprint_accessor(type_name: &str, method: &str) -> bool {
    let (fields, row_scan) = footprint_accessors(type_name);
    row_scan == Some(method) || fields.iter().any(|field| field.name == method)
}

impl<'r> Analyzer<'r> {
    /// Resolve a built-in value's type without reading it. Method selection
    /// and argument ordering both need this before any body can be inlined.
    pub(crate) fn builtin_receiver_type(&self, name: &str) -> Option<Type> {
        if let Some(series) = self.registry.lookup_series(name) {
            return Some(series.value_type());
        }
        if let Some(constant) = self.registry.lookup_constant(name) {
            return Some(constant.ty.clone());
        }
        let func = self.registry.lookup_function(name)?;
        func.variable_ta().map(|_| func.ret.clone())
    }

    /// Try a method on a named value after looking up the full function
    /// name. Unknown methods on collections are reported here as E0235.
    pub(crate) fn try_method_call(
        &mut self,
        callee: &ast::Ident,
        args: &[ast::CallArg],
        span: Span,
    ) -> Option<HirExpr> {
        let (prefix, method) = callee.name.rsplit_once('.')?;
        // A direct built-in receiver (`close.f()`, `barstate.isfirst.f()`)
        // has no symbol. Keep local bindings, import aliases and complete
        // built-in names ahead of this interpretation. Pass the original
        // identifier through expansion so its normal read checks still run.
        let head = prefix.split('.').next()?;
        let binding = self.lookup_variable(head);
        // Under an alias `math`, `math.pi.f()` still has the built-in as its receiver,
        // unless the library exports an enum with that member.
        let receiver_in_library = || match prefix.rsplit_once('.') {
            Some((owner, _)) => self.enum_type_name(owner).is_some(),
            None => true,
        };
        if binding.is_none() && !(self.resolve_alias(head).is_some() && receiver_in_library()) {
            if let Some(ty) = self.builtin_receiver_type(prefix) {
                if self.builtin_receiver_type(&callee.name).is_some() {
                    return None;
                }
                let key = (Self::value_type_key(&ty), method.to_string());
                let found = vec![self.find_method(&key)?];
                return Some(self.expand_method_call(prefix, &key, found, args, span, false));
            }
        }
        // A field chain on a value, or an enum member (`Side.up.label()`), is
        // an expression receiver, not a namespace.
        if prefix.contains('.') {
            // A drawing list (`line.all.size()`) is a receiver too. An import
            // named `line` changes nothing: `line.all` still reads the list.
            if binding.is_none() && drawing_list(prefix).is_none() {
                // The receiver is an enum member: everything before its last
                // segment names the enum, possibly through an import alias
                // (`lib.Trend.up.sign()`).
                let (enum_name, _) = prefix.rsplit_once('.')?;
                self.enum_type_name(enum_name)?;
            }
            return Some(self.analyze_method_call_expr(
                &ast::Expr::Ident(ast::Ident {
                    name: prefix.to_string(),
                    span: callee.span,
                }),
                &ast::Ident {
                    name: method.to_string(),
                    span: callee.span,
                },
                args,
                span,
                false,
            ));
        }
        let symbol_id = binding?;
        let recv_ty = self.symbols[symbol_id.0 as usize].ty.clone();

        // A user-defined method declared on the receiver's type wins over
        // a builtin of the same name: `obj.f(args)` inlines the method template
        // with the receiver prepended as the first argument. This covers UDT
        // receivers (`Point.length()`) and user methods on collections
        // (`array<float>` receivers).
        let method_key = (Self::value_type_key(&recv_ty), method.to_string());
        if let Some(found) = self.find_method(&method_key) {
            let found = vec![found];
            return Some(self.expand_method_call(prefix, &method_key, found, args, span, false));
        }

        if let Some(result) =
            self.try_drawing_method_call(prefix, callee.span, &recv_ty, method, args, span)
        {
            return Some(result);
        }

        let namespace = match &recv_ty {
            Type::Array(_) => "array",
            Type::Matrix(_) => "matrix",
            Type::Map(..) => "map",
            // An object receiver with no matching user-defined method: report an
            // unknown-method error with a did-you-mean over the type's methods.
            Type::Object(type_name) => {
                let type_name = type_name.clone();
                return Some(
                    self.object_method_fallback(&type_name, prefix, method, args, callee, span),
                );
            }
            // The prefix is a value but not a collection: not a method call.
            _ => return None,
        };
        // Reconstruct the namespace function name and resolve it. The method
        // name is exactly the segment after the namespace dot in the builtin's
        // name (`array.push` -> method `push`), so this reuses the same
        // registry entries as the namespace form — identical lowering.
        let full_name = format!("{namespace}.{method}");
        match self.registry.lookup_function(&full_name) {
            Some(func) => {
                if let BuiltinFunctionKind::Collection(cf) = func.kind {
                    // Prepend the receiver as the first positional argument,
                    // then hand off to the shared collection analyzer so the
                    // method form lowers identically to the namespace form.
                    let receiver_arg = ast::CallArg {
                        name: None,
                        value: ast::Expr::Ident(ast::Ident {
                            name: prefix.to_string(),
                            span: callee.span,
                        }),
                        span: callee.span,
                    };
                    let mut full_args = Vec::with_capacity(args.len() + 1);
                    full_args.push(receiver_arg);
                    full_args.extend_from_slice(args);
                    Some(self.analyze_collection_call(cf, &full_args, span))
                } else {
                    // The reconstructed name resolves to a non-collection
                    // builtin (should not happen for these namespaces): treat
                    // as not-a-method-call.
                    None
                }
            }
            None => {
                // The receiver IS a collection value but the method is unknown
                // for its type: E0235 with a did-you-mean over that type's
                // methods.
                let mut diag = Diagnostic::error(
                    codes::E0235,
                    format!("unknown method `{method}` on {}", recv_ty.describe()),
                )
                .with_label(callee.span, "not a method of this collection type");
                if let Some(suggestion) = self.suggest_method(namespace, method) {
                    diag = diag.with_note(format!("did you mean `{suggestion}`?"));
                }
                self.diagnostics.push(diag);
                for arg in args {
                    let _ = self.analyze_expr(&arg.value);
                }
                Some(self.error_expr(span))
            }
        }
    }

    /// Route a drawing object's method form through the same analyzer as its
    /// namespace function (`ln.set_xy1(x, y)` → `line.set_xy1(ln, x, y)`).
    /// Only members whose first parameter is the receiver object qualify;
    /// constructors and unrelated namespace functions remain non-methods.
    pub(crate) fn try_drawing_method_call(
        &mut self,
        receiver_name: &str,
        receiver_span: Span,
        receiver_ty: &Type,
        method: &str,
        args: &[ast::CallArg],
        span: Span,
    ) -> Option<HirExpr> {
        let Type::Object(type_name) = receiver_ty else {
            return None;
        };
        let full_name = format!("{type_name}.{method}");
        let spec = pinewasm_hir::drawing::drawing_function_spec(&full_name)?;
        if !spec.overloads.iter().any(|overload| {
            overload
                .first()
                .is_some_and(|param| param.ty == *receiver_ty)
        }) {
            return None;
        }
        let receiver_arg = ast::CallArg {
            name: None,
            value: ast::Expr::Ident(ast::Ident {
                name: receiver_name.to_string(),
                span: receiver_span,
            }),
            span: receiver_span,
        };
        let mut full_args = Vec::with_capacity(args.len() + 1);
        full_args.push(receiver_arg);
        full_args.extend_from_slice(args);
        let callee = ast::Ident {
            name: full_name,
            span,
        };
        self.analyze_drawing_call(&callee, &full_args, span)
    }

    /// A method on an object receiver with no user-defined method of that
    /// name. `obj.copy()` is the method form of `Type.copy(obj)`, and a
    /// `footprint` or `volume_row` accessor called on its object is the method
    /// form of the namespace call (`fp.poc()` is `footprint.poc(fp)`). Any
    /// other name is an unknown method.
    fn object_method_fallback(
        &mut self,
        type_name: &str,
        receiver: &str,
        method: &str,
        args: &[ast::CallArg],
        callee: &ast::Ident,
        span: Span,
    ) -> HirExpr {
        let receiver = ast::CallArg {
            name: None,
            value: ast::Expr::Ident(ast::Ident {
                name: receiver.to_string(),
                span: callee.span,
            }),
            span: callee.span,
        };
        if method == "copy" && args.is_empty() {
            return self.analyze_object_copy(type_name, &[receiver], span);
        }
        if is_footprint_type(type_name) {
            let accessor = ast::Ident {
                name: format!("{type_name}.{method}"),
                span: callee.span,
            };
            let mut full_args = Vec::with_capacity(args.len() + 1);
            full_args.push(receiver);
            full_args.extend_from_slice(args);
            if let Some(result) = self.analyze_footprint_call(&accessor, &full_args, span) {
                return result;
            }
        }
        self.unknown_object_method(type_name, method, args, callee, span)
    }

    /// Report an unknown method on an object receiver (`E0237`), analyzing the
    /// argument expressions for their own errors and offering a did-you-mean
    /// over the methods declared for this receiver type and, for a footprint
    /// object, its built-in accessors.
    pub(crate) fn unknown_object_method(
        &mut self,
        type_name: &str,
        method: &str,
        args: &[ast::CallArg],
        callee: &ast::Ident,
        span: Span,
    ) -> HirExpr {
        let mut diag = Diagnostic::error(
            codes::E0237,
            format!(
                "type `{}` has no method `{method}`",
                ObjectTypeDecl::display_name(type_name)
            ),
        )
        .with_label(callee.span, "unknown method on this object type");
        let methods = &self.methods;
        let (accessors, row_scan) = footprint_accessors(type_name);
        if let Some(suggestion) = self.suggestions.among(method, || {
            methods
                .keys()
                .map(|(ty, name)| (ty == type_name).then_some(name.as_str()))
                .chain(accessors.iter().map(|accessor| Some(accessor.name)))
                .chain(row_scan.map(Some))
        }) {
            diag = diag.with_note(format!("did you mean `{suggestion}`?"));
        }
        self.diagnostics.push(diag);
        for arg in args {
            let _ = self.analyze_expr(&arg.value);
        }
        self.error_expr(span)
    }

    /// Best-effort "did you mean" over the method names available on a
    /// collection namespace (`array`/`map`/`matrix`), for an unknown method.
    pub(crate) fn suggest_method(&mut self, namespace: &str, method: &str) -> Option<String> {
        let registry = self.registry;
        // The search works over the bare method names (the part after the
        // namespace dot); reconstruct the full form for the message.
        self.suggestions
            .among(method, || registry.collection_methods(namespace))
            .map(|bare| format!("{namespace}.{bare}"))
    }

    pub(crate) fn analyze_call_expr(
        &mut self,
        callee: &ast::Ident,
        args: &[ast::CallArg],
        type_args: &[ast::Ident],
        generic: bool,
        span: Span,
        allow_tuple: bool,
    ) -> HirExpr {
        if let Some(name) = callee.name.strip_prefix(BUILTIN_IDENT_PREFIX) {
            return self.analyze_compiler_built_call(name, callee.span, args, span, allow_tuple);
        }
        if self.library_call(&callee.name, generic).is_some() {
            return self.analyze_library_call(callee, args, span);
        }
        // A method of an object named like a namespace, unless the namespace has a
        // member of that name.
        if !self.reject_hidden_namespace_member(callee)
            && self.starts_with_namespace_object(&callee.name)
            && !self.is_record_constructor(&callee.name)
        {
            if let Some(result) = self.try_method_call(callee, args, span) {
                return result;
            }
        }
        if matches!(
            self.registry.lookup_function(&callee.name).map(|f| f.kind),
            Some(BuiltinFunctionKind::Ta(_))
        ) {
            self.warn_stateful_call_in_conditional(&callee.name, span);
        }
        if callee.name.starts_with("request.")
            && self.reject_non_dynamic_request_context(&callee.name, span)
        {
            for arg in args {
                let _ = self.analyze_expr(&arg.value);
            }
            return self.error_expr(span);
        }
        // Collections-of-UDTs: a generic constructor whose element type is
        // a user-defined type carries structured `type_args` on the call node
        // (`array.new<Point>`, `map.new<string, Point>`); all-scalar generics
        // were rewritten by the parser to their named registry constructors
        // (`array.new_float`) and carry none. Intercepted before the registry
        // lookup; the UDT name is validated here.
        if !type_args.is_empty() {
            return self.analyze_object_collection_ctor(type_args, args, callee, span);
        }
        // Named drawing-array shorthand constructors: `array.new_line()`,
        // `array.new_label()`, `array.new_box()`, `array.new_table()`,
        // `array.new_linefill()` — thin aliases of the generic
        // `array.new<line>()` etc., producing a fresh `array<drawing>`.
        // Intercepted before the registry lookup (these are not registered
        // functions); reuses the object-array constructor with the drawing
        // type's `type_id`.
        if let Some(kind) = DrawKind::from_array_constructor_name(&callee.name) {
            let type_name = kind.type_name();
            let type_id = self
                .types
                .get(type_name)
                .expect("drawing types are seeded")
                .type_id;
            return self.analyze_object_array_constructor(type_id, type_name, args, span);
        }
        // A record can shadow a built-in namespace. Only resolve the
        // written constructor and copy here. A method on an actual drawing
        // still dispatches by its receiver's type, even across imports.
        if let Some((name, member @ ("new" | "copy"))) = callee.name.rsplit_once('.') {
            if ObjectTypeDecl::is_builtin_name(name) {
                if let Some(record) = self.object_type_name(name).filter(|ty| ty != name) {
                    return if member == "new" {
                        self.analyze_object_new(&record, args, span)
                    } else {
                        self.analyze_object_copy(&record, args, span)
                    };
                }
            }
        }
        // Stateful drawing namespaces (`chart.point.*`, `line.*`, `label.*`,
        // `box.*`): intercepted before the user-defined-type path and the registry lookup so
        // the drawing member forms (`new`/setters/getters/`delete`/`copy`) win
        // over the generic `Name.new`/`Name.copy` handling for the seeded
        // synthetic drawing types.
        if let Some(result) = self.analyze_drawing_call(callee, args, span) {
            return result;
        }
        // Order-flow footprint namespaces (`request.footprint`, `footprint.*`,
        // `volume_row.*`): intercepted before the registry lookup so the
        // object-accessor forms win. These read the optional host footprint
        // table (or `na`/empty/`false`).
        if let Some(result) = self.analyze_footprint_call(callee, args, span) {
            return result;
        }
        // Type-cast builtins (`int`/`float`/`bool`/`string`/`color`
        // and the drawing casts `line`/`label`/`box`/`table`/`linefill`).
        // Intercepted before the registry lookup: the scalar casts share names
        // with the type keywords / `color`, and the drawing casts share names
        // with the seeded drawing object types. `line.new(...)` etc. keep their
        // dot, so `split_drawing_callee` already claimed those above; only the
        // bare `line(x)` cast form reaches here.
        if is_cast_name(&callee.name) {
            return self.analyze_cast_call(&callee.name, args, span);
        }
        if callee.name == "ta.vwap" {
            if allow_tuple && Self::ta_vwap_bands(args) {
                let call = self.analyze_ta_vwap_tuple_call(args, span);
                return self.forward_ta_tuple(call, span);
            }
            return self.analyze_ta_vwap_function_call(args, span);
        }
        // Object construction: `Name.new(...)` / `Name.copy(obj)` where `Name` is a
        // collected user-defined type. Intercepted before the registry lookup
        // (these are not registered functions) so the type name wins.
        if let Some((type_name, method)) = callee.name.rsplit_once('.') {
            if let Some(type_name) = self.object_type_name(type_name) {
                let type_name = type_name.as_str();
                match method {
                    "new" => return self.analyze_object_new(type_name, args, span),
                    "copy" => return self.analyze_object_copy(type_name, args, span),
                    _ => return self.analyze_type_member_call(type_name, callee, args, span),
                }
            }
        }
        match self.registry.lookup_function(&callee.name) {
            Some(func) => {
                match func.kind {
                    // `plot()`/`hline()` are the two effect calls that also
                    // yield a value: a plot id, whose only use is as a
                    // `fill()` endpoint. Capturing one emits the plot and
                    // returns a `plot`-typed handle.
                    BuiltinFunctionKind::Plot
                    | BuiltinFunctionKind::Display(DisplayKind::Hline) => {
                        self.analyze_plot_handle_call(func.kind, callee, args, span)
                    }
                    // Global-only calls in a local block's tail position get
                    // the same diagnostic as in statement position.
                    BuiltinFunctionKind::AlertCondition | BuiltinFunctionKind::Display(_)
                        if self.in_local_scope() =>
                    {
                        self.report_global_only_call(func.name, span);
                        for arg in args {
                            let _ = self.analyze_expr(&arg.value);
                        }
                        self.error_expr(span)
                    }
                    BuiltinFunctionKind::Indicator
                    | BuiltinFunctionKind::MaxBarsBack
                    | BuiltinFunctionKind::Log(_)
                    | BuiltinFunctionKind::Alert
                    | BuiltinFunctionKind::AlertCondition
                    | BuiltinFunctionKind::Display(_)
                    | BuiltinFunctionKind::RuntimeErrorFn
                    | BuiltinFunctionKind::Order(_) => {
                        // Effect functions produce void; using them inside an
                        // expression is an error.
                        self.error(
                            codes::E0212,
                            format!("`{}` does not produce a value", func.name),
                            span,
                            "effect calls cannot be used inside expressions",
                        );
                        for arg in args {
                            let _ = self.analyze_expr(&arg.value);
                        }
                        self.error_expr(span)
                    }
                    BuiltinFunctionKind::Ta(ta) if allow_tuple && ta.is_tuple() => {
                        let call = self.analyze_ta_tuple_call(func, ta, args, span);
                        self.forward_ta_tuple(call, span)
                    }
                    BuiltinFunctionKind::Ta(ta) if ta.is_engine() => {
                        self.analyze_ta_engine_call(func, ta, args, span)
                    }
                    BuiltinFunctionKind::Ta(ta) => self.analyze_ta_call(func, ta, args, span),
                    BuiltinFunctionKind::Pure(PureFunc::TimestampExchange) => {
                        self.analyze_timestamp_call(args, span)
                    }
                    BuiltinFunctionKind::Pure(pure) => {
                        self.analyze_pure_call(func, pure, args, span)
                    }
                    BuiltinFunctionKind::Collection(cf) => {
                        self.analyze_collection_call(cf, args, span)
                    }
                    BuiltinFunctionKind::MapConstructor { key, val } => {
                        self.analyze_map_constructor(key.to_type(), val.to_type(), args, span)
                    }
                    BuiltinFunctionKind::MatrixConstructor { elem } => {
                        self.analyze_matrix_constructor(elem.to_type(), args, span)
                    }
                    BuiltinFunctionKind::Input(kind) => {
                        self.analyze_input_call(func, kind, args, span)
                    }
                    BuiltinFunctionKind::InputGeneric => {
                        self.analyze_input_generic_call(func, args, span)
                    }
                    // The last expression of a function may pass the tuple on;
                    // a call written as a statement may not.
                    BuiltinFunctionKind::Security
                        if allow_tuple && self.discarded_call != Some(span) =>
                    {
                        self.analyze_security_tail_call(args, span)
                    }
                    BuiltinFunctionKind::Security => self.analyze_security_call(args, span),
                    BuiltinFunctionKind::Request(func) => {
                        self.analyze_request_call(func, args, span)
                    }
                    BuiltinFunctionKind::SecurityLowerTf
                        if allow_tuple && self.discarded_call != Some(span) =>
                    {
                        self.analyze_security_lower_tf_tail_call(args, span)
                    }
                    BuiltinFunctionKind::SecurityLowerTf => {
                        self.analyze_security_lower_tf_call(args, span)
                    }
                    BuiltinFunctionKind::PivotPointLevels => {
                        self.analyze_pivot_point_levels_call(args, span)
                    }
                    BuiltinFunctionKind::TimeFunction { close } => self.analyze_time_function_call(
                        if close { "time_close" } else { "time" },
                        if close {
                            PureFunc::TimeClose
                        } else {
                            PureFunc::TimeOpen
                        },
                        args,
                        span,
                    ),
                }
            }
            None => {
                // Method-call syntax: `receiver.method(args)` where the
                // receiver is a collection **value** (an array/matrix/map-typed
                // variable). It desugars to the namespace form with the
                // receiver as the first argument (`a.push(x)` ≡
                // `array.push(a, x)`). Detected here (after the registry miss)
                // so the namespace form wins for a dotted name that is itself a
                // registered builtin.
                if let Some(result) = self.try_method_call(callee, args, span) {
                    return result;
                }
                // An `alias.name(...)` call through an import: the alias
                // resolves in the *current* namespace (the main script's
                // imports, or — inside a library body — that library's own
                // imports). The exported function's body is inlined with the
                // library's namespace active, so its free names never resolve
                // against the importer. A private (non-exported) or unknown
                // name is `E0243`.
                if let Some((alias, fname)) = callee.name.split_once('.') {
                    if let Some(unit) = self.resolve_alias(alias) {
                        return self.expand_lib_call(unit, alias, fname, callee, args, span);
                    }
                }
                // A user-defined function in the current namespace: inline-expand
                // it at this call site.
                if self.current_functions().contains_key(&callee.name) {
                    let result = self.expand_function_call(callee, args, span);
                    // A function whose body ends in a tuple cannot be used as a
                    // scalar value: it must be destructured (`[a, b] = f(...)`).
                    // In a tuple position (the tail of a function body or of a
                    // conditional value block) the call forwards its tuple.
                    if !allow_tuple && matches!(result.kind, HirExprKind::Tuple { .. }) {
                        self.diagnostics.push(
                            Diagnostic::error(
                                codes::E0225,
                                format!(
                                    "`{}` returns a tuple; destructure it with `[...] = {}(...)`",
                                    callee.name, callee.name
                                ),
                            )
                            .with_label(
                                span,
                                "a tuple-returning call cannot be used as a scalar value",
                            ),
                        );
                        return self.error_expr(span);
                    }
                    return result;
                }
                // A method called as a function (`m(x, ...)`): the receiver is
                // the first argument.
                if let Some(result) = self.try_method_as_function(callee, args, span) {
                    return result;
                }
                if self.registry.lookup_series(&callee.name).is_some()
                    || self.registry.lookup_constant(&callee.name).is_some()
                    || self.lookup_variable(&callee.name).is_some()
                {
                    self.error(
                        codes::E0203,
                        format!("`{}` is not a function", callee.name),
                        callee.span,
                        "this name is a value, not a function",
                    );
                } else {
                    let declared_below = self
                        .global_declared_below_function(head_segment(&callee.name))
                        .is_some();
                    self.report_unknown_function(callee, declared_below);
                }
                for arg in args {
                    let _ = self.analyze_expr(&arg.value);
                }
                self.error_expr(span)
            }
        }
    }

    /// Analyze `Type.member(...)` with a member other than `new` and `copy`: a method
    /// call on a variable with the name of the type, or an error. Not part of
    /// `analyze_call_expr`, whose frame is on the stack once per nested call.
    #[inline(never)]
    fn analyze_type_member_call(
        &mut self,
        type_name: &str,
        callee: &ast::Ident,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let (prefix, member) = callee.name.rsplit_once('.').unwrap_or_default();
        if self.type_called_by(prefix, member).is_none() {
            if let Some(result) = self.try_method_call(callee, args, span) {
                return result;
            }
        }
        let in_namespace = self.lookup_variable(prefix).is_some()
            && self.registry.is_builtin_type_or_namespace(prefix);
        if !self.reject_hidden_namespace_member(callee) {
            self.report_unknown_type_member(
                type_name,
                member,
                callee.span,
                in_namespace.then_some(prefix),
            );
        }
        for arg in args {
            let _ = self.analyze_expr(&arg.value);
        }
        self.error_expr(span)
    }

    /// Report a call of a name that no function has (`E0202`). `declared_below`
    /// tells that a global of that name is declared below the calling function.
    pub(crate) fn report_unknown_function(&mut self, callee: &ast::Ident, declared_below: bool) {
        let mut diag =
            Diagnostic::error(codes::E0202, format!("unknown function `{}`", callee.name))
                .with_label(callee.span, "not a known built-in function");
        if let Some(suggestion) = self.suggestions.builtin(self.registry, &callee.name) {
            diag = diag.with_note(format!("did you mean `{suggestion}`?"));
        }
        if declared_below {
            diag = diag.with_note(declared_below_note(head_segment(&callee.name)));
        } else if callee.name.contains('.') {
            diag = diag.with_note(NAMESPACE_NOTE);
        }
        self.diagnostics.push(diag);
    }

    /// Report a call `Type.member(...)` other than `new` and `copy` (`E0237`).
    /// `namespace` is the name of a variable and of a built-in namespace, if the
    /// type has such a name.
    pub(crate) fn report_unknown_type_member(
        &mut self,
        type_name: &str,
        member: &str,
        span: Span,
        namespace: Option<&str>,
    ) {
        let mut diag = Diagnostic::error(
            codes::E0237,
            format!(
                "type `{}` has no method `{member}`",
                ObjectTypeDecl::display_name(type_name)
            ),
        )
        .with_label(
            span,
            "a user-defined type supports `.new(...)` and `.copy(obj)`",
        );
        if let Some(name) = namespace {
            diag = diag.with_note(format!(
                "`{name}` is also the name of a built-in namespace; rename the variable to call its methods"
            ));
        }
        self.diagnostics.push(diag);
    }

    /// Report an output call outside the global scope (`E0254`).
    pub(crate) fn report_global_only_call(&mut self, name: &str, span: Span) {
        self.error(
            codes::E0254,
            format!("Cannot use \"{name}\" in local scope"),
            span,
            if name == "alertcondition" {
                "alertcondition() is only allowed in global scope"
            } else {
                "plot-family calls are only allowed in global scope"
            },
        );
    }

    /// Report a call through an import alias of a function that the library
    /// does not export, or does not define at all (`E0243`).
    pub(crate) fn report_missing_export(
        &mut self,
        alias: &str,
        fname: &str,
        defined: bool,
        span: Span,
    ) {
        if defined {
            self.error(
                codes::E0243,
                format!("`{fname}` is not exported by library `{alias}`"),
                span,
                "only functions declared with `export` are callable through an import alias",
            );
        } else {
            self.error(
                codes::E0243,
                format!("library `{alias}` has no exported function `{fname}`"),
                span,
                "the library does not define a function of this name",
            );
        }
    }

    /// Report a call that makes the function `name` recursive (`E0224`).
    pub(crate) fn report_recursion(&mut self, name: &str, span: Span) {
        self.error(
            codes::E0224,
            format!("function `{name}` is recursive"),
            span,
            "recursion (direct or mutual) is not supported",
        );
    }

    /// Report a method that a value of the type `desc` does not have (`E0237`).
    /// `namespace` holds the built-in functions that the type has as methods, if
    /// it has any.
    pub(crate) fn report_unknown_method(
        &mut self,
        desc: &str,
        namespace: &str,
        method: &str,
        span: Span,
    ) {
        let mut diag = Diagnostic::error(
            codes::E0237,
            format!("type `{desc}` has no method `{method}`"),
        )
        .with_label(span, "unknown method on this value");
        if !namespace.is_empty() {
            if let Some(suggestion) = self.suggest_method(namespace, method) {
                diag = diag.with_note(format!("did you mean `{suggestion}`?"));
            }
        }
        self.diagnostics.push(diag);
    }

    /// Analyze a chained method call `receiver.method(args)`, where the
    /// receiver is an arbitrary expression (typically the result of a preceding
    /// call — `obj.a().b()`). The receiver is bound to a hidden `%recvN`
    /// variable so it evaluates exactly once and can be referenced by name, then
    /// the call dispatches exactly like `obj.method(args)`. A method call on a
    /// non-object / non-collection receiver, or an unknown method, is `E0237`.
    pub(crate) fn analyze_method_call_expr(
        &mut self,
        receiver: &ast::Expr,
        method: &ast::Ident,
        args: &[ast::CallArg],
        span: Span,
        function_form: bool,
    ) -> HirExpr {
        let Some((recv_name, recv_ty)) = self.bind_method_receiver(receiver, span) else {
            for arg in args {
                let _ = self.analyze_expr(&arg.value);
            }
            return self.error_expr(span);
        };
        let key = (Self::value_type_key(&recv_ty), method.name.clone());
        let found = if function_form {
            Self::widen_receiver(&key, |key| self.find_method(key))
        } else {
            self.find_method(&key).map(|found| vec![found])
        };
        if let Some(found) = found {
            return self.expand_method_call(&recv_name, &key, found, args, span, function_form);
        }
        if let Some(result) = self.try_drawing_method_call(
            &recv_name,
            method.span,
            &recv_ty,
            &method.name,
            args,
            span,
        ) {
            return result;
        }
        let namespace = match &recv_ty {
            Type::Array(_) => "array",
            Type::Matrix(_) => "matrix",
            Type::Map(..) => "map",
            _ => "",
        };
        if self
            .registry
            .lookup_function(&format!("{namespace}.{}", method.name))
            .is_some()
        {
            let callee = ast::Ident {
                name: format!("{recv_name}.{}", method.name),
                span: method.span,
            };
            if let Some(result) = self.try_method_call(&callee, args, span) {
                return result;
            }
        }
        match &recv_ty {
            Type::Object(type_name) => {
                let type_name = type_name.clone();
                self.object_method_fallback(
                    &type_name,
                    &recv_name,
                    &method.name,
                    args,
                    method,
                    span,
                )
            }
            other => {
                let desc = other.describe();
                self.report_unknown_method(&desc, namespace, &method.name, method.span);
                for arg in args {
                    let _ = self.analyze_expr(&arg.value);
                }
                self.error_expr(span)
            }
        }
    }

    /// Bind a method receiver expression to a synthetic `%recvN` variable so it
    /// evaluates exactly once and is nameable (the dispatch path re-reads it by
    /// name; a `%`-prefixed name never collides with a user identifier).
    /// Returns that name and the receiver's type, or `None` when the receiver
    /// does not analyze (its own errors are already reported).
    pub(crate) fn bind_method_receiver(
        &mut self,
        receiver: &ast::Expr,
        span: Span,
    ) -> Option<(String, Type)> {
        let uid = self.method_recv_counter;
        self.method_recv_counter += 1;
        let recv_name = format!("%recv{uid}");
        let bind = ast::Stmt::Assign {
            name: ast::Ident {
                name: recv_name.clone(),
                span,
            },
            value: receiver.clone(),
            is_var: false,
            is_varip: false,
            annotation: None,
            span,
        };
        if let Some(s) = self.analyze_stmt(&bind) {
            self.pending_stmts.push(s);
        }
        let recv_id = self.lookup_variable(&recv_name)?;
        let recv_ty = self.symbols[recv_id.0 as usize].ty.clone();
        (!recv_ty.is_error()).then_some((recv_name, recv_ty))
    }
}

#[cfg(test)]
mod singleton_overload_index_tests {
    use super::singleton_overload_index;

    #[test]
    fn selects_only_a_single_collected_candidate() {
        assert_eq!(singleton_overload_index(0), None);
        assert_eq!(singleton_overload_index(1), Some(0));
        assert_eq!(singleton_overload_index(2), None);
        assert_eq!(singleton_overload_index(usize::MAX), None);
    }
}

impl<'r> Analyzer<'r> {
    /// The function table of the *current* namespace: the active library
    /// unit's functions while inlining a library body, else the main script's
    /// functions.
    pub(crate) fn current_functions(&self) -> &FunctionTable {
        match self.lib_ctx.last() {
            Some(frame) => &self.lib_functions[frame.unit],
            None => &self.functions,
        }
    }

    /// Resolve an import alias in the *current* namespace to its arena unit
    /// index: the active library's own imports while inlining a library
    /// body, else the main script's import aliases. Returns `None` when the
    /// alias is not a resolved import here.
    pub(crate) fn resolve_alias(&self, alias: &str) -> Option<usize> {
        match self.lib_ctx.last() {
            Some(frame) => self.libs.units[frame.unit].imports.get(alias).copied(),
            None => self.libs.main_aliases.get(alias).copied(),
        }
    }

    /// The library function or method that the call `name(...)` means although
    /// `name` is also a built-in: an import alias may be the name of a built-in
    /// namespace (`import me/M/1 as math`), and what the library exports then takes
    /// the place of the built-in with that name. Gives the library's unit, the alias
    /// and the name in the library.
    ///
    /// `None` for any other name, which the usual order resolves: a built-in that the
    /// library does not replace, and a library function that is no built-in too. Code
    /// that asks the registry about a call in a script must ask this first, or use
    /// [`Self::builtin_function`].
    ///
    /// `generic` tells that the call has type arguments: `array.new<float>()` is no
    /// call of `new_float`, although the parser gives it that name.
    pub(crate) fn library_call<'n>(
        &self,
        name: &'n str,
        generic: bool,
    ) -> Option<(usize, &'n str, &'n str)> {
        let (alias, function) = name.split_once('.').filter(|_| !generic)?;
        let unit = self.resolve_alias(alias)?;
        (self.libs.units[unit].exported.contains(function)
            && self.names_builtin_call(name)
            // As with any alias, `new` and `copy` of a type with that name come first.
            && !(matches!(function, "new" | "copy") && self.declared_type(alias).is_some()))
        .then_some((unit, alias, function))
    }

    /// Analyze a call of the built-in `name` that the compiler built, under the name
    /// that messages show. Like [`Self::analyze_library_call`], this is not part of
    /// `analyze_call_expr`, whose frame is on the stack once per nested call.
    #[inline(never)]
    fn analyze_compiler_built_call(
        &mut self,
        name: &str,
        name_span: Span,
        args: &[ast::CallArg],
        span: Span,
        allow_tuple: bool,
    ) -> HirExpr {
        let callee = ast::Ident {
            name: name.to_string(),
            span: name_span,
        };
        // As for a call with type arguments, no library function takes its place.
        self.analyze_call_expr(&callee, args, &[], true, span, allow_tuple)
    }

    /// Analyze a call that [`Self::library_call`] accepts.
    #[inline(never)]
    fn analyze_library_call(
        &mut self,
        callee: &ast::Ident,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        // As with any alias, a value of that name comes first.
        if let Some(result) = self.try_method_call(callee, args, span) {
            return result;
        }
        match self.library_call(&callee.name, false) {
            // As with any alias, a type of that name has no other function here.
            Some((_, alias, fname)) if self.declared_type(alias).is_some() => {
                self.unknown_type_function(alias, fname, args, callee, span)
            }
            Some((unit, alias, fname)) => {
                self.expand_lib_call(unit, alias, fname, callee, args, span)
            }
            None => self.error_expr(span),
        }
    }

    /// Report the call `Type.function(...)` of a function that types do not have.
    /// Like [`Self::analyze_library_call`], this is not part of `analyze_call_expr`.
    #[inline(never)]
    fn unknown_type_function(
        &mut self,
        type_name: &str,
        function: &str,
        args: &[ast::CallArg],
        callee: &ast::Ident,
        span: Span,
    ) -> HirExpr {
        self.report_unknown_type_member(type_name, function, callee.span, None);
        for arg in args {
            let _ = self.analyze_expr(&arg.value);
        }
        self.error_expr(span)
    }

    /// The object type `name` that the current source declares.
    pub(crate) fn declared_type(&self, name: &str) -> Option<String> {
        self.object_type_name(name).filter(|name| {
            let info = self.types.get(name);
            info.is_some_and(|info| info.name_span != Span::dummy())
        })
    }

    /// Whether the call `value.method(...)` with this name is a method call on a
    /// variable. The variable then hides an import alias with its name.
    pub(crate) fn names_method_receiver(&self, name: &str) -> bool {
        let Some((receiver, method)) = name.split_once('.') else {
            return false;
        };
        let Some(id) = self.lookup_variable(receiver) else {
            return false;
        };
        let ty = &self.symbols[id.0 as usize].ty;
        matches!(
            ty,
            Type::Array(_) | Type::Matrix(_) | Type::Map(..) | Type::Object(_)
        ) || self
            .find_method(&(Self::value_type_key(ty), method.to_string()))
            .is_some()
    }

    /// Whether a call of `name` is taken for a built-in, or for a wrong use of a
    /// built-in namespace, before import aliases are looked at.
    pub(crate) fn names_builtin_call(&self, name: &str) -> bool {
        const NAMESPACES: [&str; 4] = ["request.", "input.", "footprint.", "volume_row."];
        self.registry.lookup_function(name).is_some()
            || self.split_drawing_callee(name).is_some()
            || DrawKind::from_array_constructor_name(name).is_some()
            || NAMESPACES.iter().any(|prefix| name.starts_with(prefix))
    }

    /// The registered built-in that the call `name(...)` means here: none where a
    /// library function takes its place ([`Self::library_call`]). A name that the
    /// compiler built (`builtin_ident`) always means the built-in.
    pub(crate) fn builtin_function(
        &self,
        name: &str,
        generic: bool,
    ) -> Option<&'r BuiltinFunction> {
        if let Some(name) = name.strip_prefix(BUILTIN_IDENT_PREFIX) {
            return self.registry.lookup_function(name);
        }
        if self.library_call(name, generic).is_some() {
            return None;
        }
        self.registry.lookup_function(name)
    }

    /// What the writes in `body`, code of the *current* namespace, tell about its
    /// variables.
    fn scan_body_writes(&self, body: &[ast::Stmt]) -> persistent_writes::BodyScan {
        persistent_writes::scan_body(body, self.registry, &|name| {
            self.library_call(name, false).is_some()
        })
    }

    /// Expand an imported `alias.fn(...)` call. The exported function's
    /// body is inlined with the callee library's namespace active — its own
    /// function table, its own imports, and its own global scope — so free names
    /// in the body resolve against the library, never the importer. Among a
    /// name's overloads only exported ones are callable, and the call picks one
    /// with [`Self::select_overload`]. A name with no exported function may name
    /// an exported method, called as a function with its receiver first
    /// (`alias.m(x, ...)`); the receiver's type picks the method, as for
    /// `x.m(...)`. A name that exists but is not exported, or is unknown in the
    /// library, is `E0243`.
    /// Arguments are evaluated in the *caller's* scope (the importer's, or the
    /// enclosing library's), matching a local call.
    pub(crate) fn expand_lib_call(
        &mut self,
        unit: usize,
        alias: &str,
        fname: &str,
        callee: &ast::Ident,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let functions = self.lib_functions[unit]
            .get(fname)
            .cloned()
            .unwrap_or_default();
        let candidates: Overloads = functions.iter().filter(|d| d.exported).cloned().collect();
        let methods: Vec<bool> = self
            .lib_methods
            .get(unit)
            .into_iter()
            .flat_map(|table| table.iter())
            .filter(|((_, method), _)| method == fname)
            .flat_map(|(_, defs)| defs.iter().map(|def| def.exported))
            .collect();
        if candidates.is_empty() && methods.contains(&true) {
            return self.expand_lib_method_as_function(unit, alias, fname, callee, args, span);
        }
        if candidates.is_empty() {
            let defined = !(functions.is_empty() && methods.is_empty());
            self.report_missing_export(alias, fname, defined, callee.span);
            for arg in args {
                let _ = self.analyze_expr(&arg.value);
            }
            return self.error_expr(span);
        }
        let display = format!("{alias}.{fname}");
        self.with_own_staged_args(|this| {
            let mut args = Cow::Borrowed(args);
            let index = match this.choose_overload(&candidates, &mut args, false) {
                Ok(index) => index,
                Err(None) => return this.error_expr(span),
                Err(Some(miss)) => return this.overload_miss(&display, miss, &args, span),
            };
            // Build (once, lazily) the library's global scope. The library
            // namespace is activated by `expand_def_scoped` for the body only — not
            // for the argument evaluation, which must resolve in the caller's
            // namespace (the importer's, or the enclosing library's).
            let global_scope = this.library_global_scope(unit);
            let lib = Some((unit, global_scope));
            this.expand_def_scoped(&display, &candidates[index], &args, span, lib)
        })
    }

    /// Expand `alias.m(x, ...)`, an exported library method called as a
    /// function: the receiver `x` is bound once, and its type picks the method
    /// exactly as `x.m(...)` would. A missing receiver, or no exported method
    /// of that name for the receiver's type, is an error.
    fn expand_lib_method_as_function(
        &mut self,
        unit: usize,
        alias: &str,
        fname: &str,
        callee: &ast::Ident,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let Some((receiver, rest)) = args.split_first().filter(|(r, _)| r.name.is_none()) else {
            self.error(
                codes::E0224,
                format!("`{alias}.{fname}` is a method; pass its receiver as the first argument"),
                span,
                "call it as `x.method(...)` or `alias.method(x, ...)`",
            );
            for arg in args {
                let _ = self.analyze_expr(&arg.value);
            }
            return self.error_expr(span);
        };
        let Some((recv_name, recv_ty)) = self.bind_method_receiver(&receiver.value, span) else {
            for arg in rest {
                let _ = self.analyze_expr(&arg.value);
            }
            return self.error_expr(span);
        };
        let key = (Self::value_type_key(&recv_ty), fname.to_string());
        let found = Self::widen_receiver(&key, |key| self.exported_methods(unit, key));
        let Some(found) = found else {
            self.error(
                codes::E0243,
                format!(
                    "library `{alias}` has no exported method `{fname}` for {}",
                    recv_ty.describe()
                ),
                callee.span,
                "no exported method of this name takes a receiver of this type",
            );
            for arg in rest {
                let _ = self.analyze_expr(&arg.value);
            }
            return self.error_expr(span);
        };
        self.expand_method_call(&recv_name, &key, found, rest, span, true)
    }

    /// Return the library unit's global scope, analyzing its top-level
    /// global statements into the main HIR body on first use and caching the
    /// resulting name→symbol bindings. A library global is analyzed **once** so
    /// its slot is shared across every call site (library-scoped state, like a
    /// module-level `var`), and its init statements run once in the main body.
    /// The globals are analyzed with the library's own namespace active, so a
    /// global initializer that calls a sibling function or references another
    /// global resolves against the library.
    pub(crate) fn library_global_scope(&mut self, unit: usize) -> HashMap<String, SymbolId> {
        if let Some(cached) = self.lib_globals.get(&unit) {
            return cached.clone();
        }
        // Guard against an import cycle reached through a global initializer:
        // seed an empty cache entry before analyzing, so a re-entrant request
        // for the same unit returns the (partial) scope instead of recursing.
        self.lib_globals.insert(unit, HashMap::new());
        let globals = self.libs.units[unit].globals.clone();
        // A library initializes its own persistent bindings before the
        // script. Their earlier reads can still observe a later bar's write.
        self.lib_ctx.push(LibFrame { unit });
        let scan = self.scan_body_writes(&globals);
        self.lib_ctx.pop();
        self.persistent_write_plan.include(scan);
        // Analyze the globals with the library namespace active and its scope as
        // the sole (global) scope, so names resolve library-locally.
        let (stmts, scope) = self.ahead_of_script(|this| {
            this.lib_ctx.push(LibFrame { unit });
            let mut stmts = Vec::new();
            for stmt in &globals {
                this.analyze_stmt_into(stmt, &mut stmts);
            }
            this.note_library_flow(&stmts);
            this.lib_ctx.pop();
            stmts
        });
        // The library's global init statements run at the very top of the main
        // body (before the main script's own statements), so their slots are
        // initialized before any call site reads them.
        self.lib_global_stmts.extend(stmts);
        self.lib_globals.insert(unit, scope.clone());
        scope
    }

    /// Analyze code that runs on every bar ahead of the script, whatever code is the
    /// first to need it. It sees no variable of the script. Returns what `analyze`
    /// returns, and the variables in its scope.
    pub(crate) fn ahead_of_script<R>(
        &mut self,
        analyze: impl FnOnce(&mut Self) -> R,
    ) -> (R, HashMap<String, SymbolId>) {
        let saved_scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
        // These statements belong to the top level, even when first requested by a
        // helper. The caller's function boundary belongs to the saved scope stack.
        let saved_function_scope_bases = std::mem::take(&mut self.function_scope_bases);
        // They are emitted before all caller statements. Analyze them in their own
        // unconditional context, then restore the caller's scheduling and assignment
        // context.
        let saved_branch_depth = std::mem::replace(&mut self.branch_depth, 0);
        let saved_request_branch_depth = std::mem::replace(&mut self.request_branch_depth, 0);
        let saved_changing_controls = std::mem::replace(&mut self.changing_controls, 0);
        let saved_conditional_stateful_context = self.conditional_stateful_context.take();
        let saved_ternary_branch_depth = std::mem::replace(&mut self.ternary_branch_depth, 0);
        let saved_guarded_operand_depth = std::mem::replace(&mut self.guarded_operand_depth, 0);
        let saved_conditional_operand_depth =
            std::mem::replace(&mut self.conditional_operand_depth, 0);
        let saved_repeated_operand_depth = std::mem::replace(&mut self.repeated_operand_depth, 0);
        let saved_loop_depth = std::mem::replace(&mut self.loop_depth, 0);
        let saved_loops_around = std::mem::take(&mut self.loops_around);
        let saved_stateful_constructs = self.stateful_constructs;
        // They are the chart's own code, also where a requested expression or the end of a
        // loop is the first to need them. They run before what the script changes.
        let saved_inside_request = std::mem::replace(&mut self.inside_request, false);
        let saved_in_request_expression = std::mem::replace(&mut self.in_request_expression, false);
        let saved_earlier_changes = std::mem::take(&mut self.earlier_changes);
        let (newer, variables) = (self.newer_calls.len(), self.symbols.len() as u32);
        let saved_assignment_controls = std::mem::take(&mut self.assignment_controls);
        let saved_in_var_initializer = std::mem::replace(&mut self.in_var_initializer, false);
        let saved_defer_tuple_na = std::mem::replace(&mut self.defer_tuple_na, false);
        let result = analyze(self);
        let scope = std::mem::replace(&mut self.scopes, saved_scopes)
            .pop()
            .unwrap_or_default();
        self.function_scope_bases = saved_function_scope_bases;
        self.branch_depth = saved_branch_depth;
        self.request_branch_depth = saved_request_branch_depth;
        self.changing_controls = saved_changing_controls;
        self.conditional_stateful_context = saved_conditional_stateful_context;
        self.ternary_branch_depth = saved_ternary_branch_depth;
        self.guarded_operand_depth = saved_guarded_operand_depth;
        self.conditional_operand_depth = saved_conditional_operand_depth;
        self.repeated_operand_depth = saved_repeated_operand_depth;
        self.loop_depth = saved_loop_depth;
        self.loops_around = saved_loops_around;
        self.stateful_constructs = saved_stateful_constructs;
        self.inside_request = saved_inside_request;
        self.in_request_expression = saved_in_request_expression;
        self.earlier_changes = saved_earlier_changes;
        self.newer_calls.truncate(newer);
        self.library_variables
            .push(variables..self.symbols.len() as u32);
        self.assignment_controls = saved_assignment_controls;
        self.in_var_initializer = saved_in_var_initializer;
        self.defer_tuple_na = saved_defer_tuple_na;
        (result, scope)
    }

    /// Inline-expand a user-defined function call at this call site
    /// (per-call-site instantiation). Each argument is evaluated
    /// **once** into a hidden temp bound to the parameter; the body is analyzed
    /// afresh in a scope where params resolve to those temps, so every stateful
    /// construct in the body (`ta.*`, materialized history, `var`, `if`/`switch`
    /// result slots) gets fresh per-site state; the body's last-statement value
    /// is returned to the caller. The body's statements are pushed to
    /// `pending_stmts` so they run before the enclosing statement.
    pub(crate) fn expand_function_call(
        &mut self,
        callee: &ast::Ident,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let defs = self.current_functions()[&callee.name].clone();
        self.with_own_staged_args(|this| {
            let mut args = Cow::Borrowed(args);
            match this.choose_overload(&defs, &mut args, false) {
                Ok(index) => this.expand_def(&callee.name, &defs[index], &args, span),
                Err(None) => this.error_expr(span),
                Err(Some(miss)) => this.overload_miss(&callee.name, miss, &args, span),
            }
        })
    }

    /// Expand a user-defined method call `obj.f(args)`. The receiver `recv` (a variable
    /// name) is prepended as the first positional argument, the call picks one
    /// of the overloads [`Self::find_method`] returned with
    /// [`Self::choose_method`], and that method template is inlined exactly like a plain
    /// function — so a method body gets fresh per-call-site state (`var`/`ta.*`)
    /// and reference semantics on the receiver object flow through the ordinary
    /// argument temp. A method imported from a library runs in that library's
    /// namespace, like `alias.fn(...)`. In the `function_form`, `f(obj, args)`,
    /// the name is the user's alone and never falls back to a built-in method.
    pub(crate) fn expand_method_call(
        &mut self,
        recv: &str,
        key: &(String, String),
        found: FoundMethods,
        args: &[ast::CallArg],
        span: Span,
        function_form: bool,
    ) -> HirExpr {
        self.with_own_staged_args(|this| {
            this.expand_method_overload(recv, key, found, args, span, function_form)
        })
    }

    /// Choose an overload and expand it in `call`. A nested call has its own
    /// staging area. Drop any unconsumed argument statements on errors,
    /// including a rejected signature.
    fn with_own_staged_args<T>(&mut self, call: impl FnOnce(&mut Self) -> T) -> T {
        let enclosing = std::mem::take(&mut self.method_arg_stmts);
        let result = call(self);
        self.method_arg_stmts = enclosing;
        result
    }

    fn expand_method_overload(
        &mut self,
        recv: &str,
        key: &(String, String),
        mut found: FoundMethods,
        args: &[ast::CallArg],
        span: Span,
        function_form: bool,
    ) -> HirExpr {
        // Prepend the receiver as the first argument (binds the typed receiver
        // parameter). Method arguments are positional after the receiver.
        let receiver_arg = ast::CallArg {
            name: None,
            value: ast::Expr::Ident(ast::Ident {
                name: recv.to_string(),
                span,
            }),
            span,
        };
        let mut full_args = Vec::with_capacity(args.len() + 1);
        full_args.push(receiver_arg);
        full_args.extend_from_slice(args);
        // An `int` receiver, the only one with a second set, has no built-in method.
        if !function_form {
            let first = std::mem::take(&mut found[0]);
            match self.builtin_method_overload(recv, key, first, &mut full_args, span) {
                BuiltinOverload::User(first) => found[0] = first,
                BuiltinOverload::Builtin(result) => return result,
            }
        }
        let mut full_args = Cow::Owned(full_args);
        let (set, selected) = self.choose_method(&found, &mut full_args);
        let (defs, unit) = &found[set];
        // A distinct call-stack display name (`Type.method`) so a method that
        // recurses on itself is caught, without colliding with a plain function.
        // An `int` receiver may have reached a `float` method. Name that one.
        let receiver = match defs.first().and_then(|def| def.receiver.as_ref()) {
            Some(declared) if key.0 == "int" => fmt_field_type_key(declared),
            _ => key.0.clone(),
        };
        let display = format!("{receiver}.{}", key.1);
        let def = match selected {
            Ok(index) => defs[index].clone(),
            Err(None) => return self.error_expr(span),
            Err(Some(miss)) => return self.overload_miss(&display, miss, &full_args[1..], span),
        };
        match *unit {
            Some(unit) => {
                let global_scope = self.library_global_scope(unit);
                self.expand_def_scoped(&display, &def, &full_args, span, Some((unit, global_scope)))
            }
            None => self.expand_def(&display, &def, &full_args, span),
        }
    }

    /// A user method overrides a matching signature. Other argument lists
    /// can still select a built-in method on the same receiver. `first` holds
    /// the methods that [`Self::find_method`] found. When none of them fits,
    /// those of the other imported libraries come before the built-in.
    fn builtin_method_overload(
        &mut self,
        recv: &str,
        key: &(String, String),
        first: MethodSet,
        args: &mut [ast::CallArg],
        span: Span,
    ) -> BuiltinOverload {
        let Some((ty, collection)) = self.builtin_method(recv, &key.1) else {
            return BuiltinOverload::User(first);
        };
        // Leave the built-in's ordinary argument analysis untouched if
        // shape or known types already rule out every user method.
        let mut types = self.inferred_arg_types(args);
        let mut fits = self.fitting_methods(key, &first, args, &types);
        if fits.is_some() && !types.iter().all(Option::is_some) {
            // An analysis error is final, never a signature mismatch.
            let unknown = self.unknown_arg_types(args);
            if !self.stage_method_args(args, &unknown) {
                return BuiltinOverload::Builtin(self.error_expr(span));
            }
            for (ty, arg) in types.iter_mut().zip(args.iter()) {
                if ty.is_none() {
                    *ty = self.inferred_arg_type(&arg.value);
                }
            }
            fits = self.fitting_methods(key, &first, args, &types);
        }
        if let Some(found) = fits {
            return BuiltinOverload::User(found);
        }
        // The caller expected a user method, whose parameter stores
        // normally sequence argument effects. Restore the builtin frame.
        let result = self.with_ordered_call_args(args, |this| match collection {
            Some(func) => Some(this.analyze_collection_call(func, args, span)),
            None => match &ty {
                Type::Object(name) if is_footprint_type(name) => {
                    let accessor = ast::Ident {
                        name: format!("{name}.{}", key.1),
                        span,
                    };
                    this.analyze_footprint_call(&accessor, args, span)
                }
                _ => this.try_drawing_method_call(recv, span, &ty, &key.1, &args[1..], span),
            },
        });
        result.map_or(BuiltinOverload::User(first), BuiltinOverload::Builtin)
    }

    /// The methods of the first namespace that has one for `args`: `first`,
    /// or those of an imported library after it.
    fn fitting_methods(
        &mut self,
        key: &(String, String),
        first: &MethodSet,
        args: &[ast::CallArg],
        types: &[Option<Type>],
    ) -> Option<MethodSet> {
        if self.any_method_fits(&first.0, args, types) {
            return Some(first.clone());
        }
        self.find_methods(key)
            .into_iter()
            .skip(1)
            .find(|(defs, _)| {
                // Each of them is compared with the arguments, in each call.
                self.count_in_function(defs.len());
                self.any_method_fits(defs, args, types)
            })
    }

    /// Whether one of `defs` can bind `args`, as far as their types are
    /// known.
    fn any_method_fits(
        &self,
        defs: &[Rc<ast::FuncDef>],
        args: &[ast::CallArg],
        types: &[Option<Type>],
    ) -> bool {
        defs.iter().any(|def| {
            accepts_call_args(def, args) && self.overload_type_score(def, args, types).is_some()
        })
    }

    /// The type of the receiver `recv` when it has a built-in method called
    /// `method`, with the collection function behind it. A method of a drawing
    /// or a footprint object has none.
    fn builtin_method(&self, recv: &str, method: &str) -> Option<(Type, Option<CollectionFunc>)> {
        let id = self.lookup_variable(recv)?;
        let ty = self.symbols[id.0 as usize].ty.clone();
        let namespace = match &ty {
            Type::Array(_) => "array",
            Type::Matrix(_) => "matrix",
            Type::Map(..) => "map",
            Type::Object(name) => name.as_str(),
            _ => return None,
        };
        let name = format!("{namespace}.{method}");
        if is_footprint_type(namespace) {
            return is_footprint_accessor(namespace, method).then_some((ty, None));
        }
        if matches!(ty, Type::Object(_)) {
            pinewasm_hir::drawing::drawing_function_spec(&name)?;
            return Some((ty, None));
        }
        match self.registry.lookup_function(&name)?.kind {
            BuiltinFunctionKind::Collection(func) => Some((ty, Some(func))),
            _ => None,
        }
    }

    /// The overload that a function or method call with `args` picks. Overloads
    /// such as `Scene.add(Mesh)` and `Scene.add(Label3D)` are told apart only by
    /// argument types that may not follow from the source alone
    /// (`s.add(Mesh.new())`, `f(ta.sma(close, 2))`), and others only by an
    /// argument's qualifier. Where [`Self::select_overload`] needs one of them,
    /// evaluate each such argument once into a hidden variable, which has both,
    /// and choose again. `Err(None)` is an argument whose own error is reported.
    ///
    /// Call it in [`Self::with_own_staged_args`], together with what reads the
    /// arguments.
    fn choose_overload(
        &mut self,
        defs: &[Rc<ast::FuncDef>],
        args: &mut Cow<'_, [ast::CallArg]>,
        method: bool,
    ) -> Result<usize, Option<OverloadMiss>> {
        let mut selected = self.select_overload(defs, args);
        if matches!(
            selected,
            Err(OverloadMiss::Ambiguous
                | OverloadMiss::SameParameters
                | OverloadMiss::CrossedQualifiers)
        ) {
            let unknown = self.unknown_arg_types(args);
            if !unknown.is_empty() {
                self.stage_overloaded_args(defs, args, unknown, method)?;
                selected = self.select_overload(defs, args);
            }
        }
        if let Err(OverloadMiss::UnknownQualifiers(unknown)) = selected {
            self.stage_overloaded_args(defs, args, unknown, method)?;
            selected = self.select_overload(defs, args);
        }
        selected.map_err(Some)
    }

    /// Stage the arguments at `positions`. `Err(None)` when one has an error.
    fn stage_overloaded_args(
        &mut self,
        defs: &[Rc<ast::FuncDef>],
        args: &mut Cow<'_, [ast::CallArg]>,
        mut positions: Vec<usize>,
        method: bool,
    ) -> Result<(), Option<OverloadMiss>> {
        // Hosts number the inputs of a script in the order of their analysis.
        // Keep the order that a function with one definition has: that of the
        // parameters, with the inputs of the other arguments in their place. A
        // method call keeps the numbers it has always had.
        if !method {
            let others = (0..args.len()).filter(|i| !positions.contains(i));
            let inputs: Vec<usize> = others
                .filter(|&i| self.may_create_input(&args[i].value))
                .collect();
            positions.extend(inputs);
            if let Some(def) = defs.iter().find(|def| accepts_call_args(def, args)) {
                positions.sort_by_key(|&i| param_index_for_arg(def, i, &args[i]));
            }
        }
        if self.stage_method_args(args.to_mut(), &positions) {
            Ok(())
        } else {
            Err(None)
        }
    }

    /// Whether `expr` calls an `input` function, or a function or a method whose
    /// body may call one.
    fn may_create_input(&self, expr: &ast::Expr) -> bool {
        let may = |expr: &ast::Expr| self.may_create_input(expr);
        match expr {
            ast::Expr::Int { .. }
            | ast::Expr::Float { .. }
            | ast::Expr::Bool { .. }
            | ast::Expr::Na { .. }
            | ast::Expr::Str { .. }
            | ast::Expr::Color { .. }
            | ast::Expr::Ident(_) => false,
            ast::Expr::Unary { operand, .. } => may(operand),
            ast::Expr::Group { inner, .. } => may(inner),
            ast::Expr::FieldAccess { receiver, .. } => may(receiver),
            ast::Expr::Binary { lhs, rhs, .. } => may(lhs) || may(rhs),
            ast::Expr::History { target, offset, .. } => may(target) || may(offset),
            ast::Expr::Ternary {
                cond,
                then_e,
                else_e,
                ..
            } => may(cond) || may(then_e) || may(else_e),
            ast::Expr::Call {
                callee,
                args,
                generic,
                ..
            } => {
                let name = callee.name.as_str();
                let builtin = is_cast_name(name) || self.builtin_function(name, *generic).is_some();
                !builtin
                    || name == "input"
                    || name.starts_with("input.")
                    || args.iter().any(|arg| may(&arg.value))
            }
            _ => true,
        }
    }

    /// The type of each argument that [`Self::inferred_arg_type`] can tell.
    fn inferred_arg_types(&self, args: &[ast::CallArg]) -> Vec<Option<Type>> {
        args.iter()
            .map(|arg| self.inferred_arg_type(&arg.value))
            .collect()
    }

    /// The arguments whose type is not known before analysis and could be.
    fn unknown_arg_types(&self, args: &[ast::CallArg]) -> Vec<usize> {
        (0..args.len())
            .filter(|&i| {
                // A bare `na` or a ternary with only `na` arms needs the selected
                // parameter's type. Staging it as an untyped assignment loses that
                // context. A single missing arm instead takes its sibling's type, so
                // the argument can still distinguish overloads.
                let value = &args[i].value;
                self.inferred_arg_type(value).is_none() && !Self::is_only_na(value)
            })
            .collect()
    }

    /// Resolve the arguments at `positions` once, in that order, into typed
    /// hidden variables. Delay the setup of each until the winning binder reads
    /// the variable. This keeps an earlier inline read ahead of a later call,
    /// and lets named arguments run in the signature's order, including
    /// built-in fallback.
    fn stage_method_args(&mut self, args: &mut [ast::CallArg], positions: &[usize]) -> bool {
        // Discovery is not consumption by the enclosing call. Nested
        // expressions still build their own argument-order frames.
        let frames = std::mem::take(&mut self.arg_order_frames);
        let mark = self.diagnostics.mark();
        let mut ok = true;
        for &index in positions {
            let arg = &mut args[index];
            let span = arg.value.span();
            let saved = std::mem::take(&mut self.pending_stmts);
            let bound = self.bind_method_receiver(&arg.value, span);
            let setup = std::mem::replace(&mut self.pending_stmts, saved);
            if let Some((name, _)) = bound {
                self.method_arg_stmts.insert(name.clone(), setup);
                arg.value = ast::Expr::Ident(ast::Ident { name, span });
            } else {
                ok = false;
            }
        }
        self.arg_order_frames = frames;
        ok && !self.diagnostics.errors_since(mark)
    }

    /// The set in `found` that a method call uses, and the overload in it. The
    /// first set goes first. Only when none of its methods can take `args` does
    /// the call use the next one, the `float` methods for an `int` receiver. A
    /// call that neither can take keeps the first set's error. The result is
    /// that of [`Self::choose_overload`].
    fn choose_method(
        &mut self,
        found: &FoundMethods,
        args: &mut Cow<'_, [ast::CallArg]>,
    ) -> (usize, Result<usize, Option<OverloadMiss>>) {
        let mut set = 0;
        if let [(exact, _), (widened, _)] = found.as_slice() {
            let deciding = self.args_that_choose_a_set(exact, widened, args);
            if !deciding.is_empty() {
                if let Err(miss) = self.stage_overloaded_args(exact, args, deciding, false) {
                    return (0, Err(miss));
                }
            }
            // An argument whose type is still not known counts as a match.
            let types = self.inferred_arg_types(args);
            if !self.any_method_fits(exact, args, &types)
                && self.any_method_fits(widened, args, &types)
            {
                set = 1;
            }
        }
        (set, self.choose_overload(&found[set].0, args, true))
    }

    /// The arguments whose type is not known before analysis and could rule out
    /// every method of `exact` but not every one of `widened`.
    fn args_that_choose_a_set(
        &mut self,
        exact: &[Rc<ast::FuncDef>],
        widened: &[Rc<ast::FuncDef>],
        args: &[ast::CallArg],
    ) -> Vec<usize> {
        // Each of them is compared with the arguments, in each call.
        self.count_in_function(exact.len() + widened.len());
        let mut unknown = self.unknown_arg_types(args);
        if unknown.is_empty() {
            return unknown;
        }
        let types = self.inferred_arg_types(args);
        let fitting = |defs: &[Rc<ast::FuncDef>]| -> Vec<Rc<ast::FuncDef>> {
            let fits = |def: &&Rc<ast::FuncDef>| {
                self.any_method_fits(std::slice::from_ref(*def), args, &types)
            };
            defs.iter().filter(fits).cloned().collect()
        };
        let (exact, widened) = (fitting(exact), fitting(widened));
        if exact.is_empty() {
            return Vec::new();
        }
        unknown.retain(|&j| {
            let declared = |def: &Rc<ast::FuncDef>| {
                let ty = param_for_arg(def, j, &args[j])?.ty.as_ref()?;
                Some(self.declared_type_key(ty))
            };
            let taken: Vec<Option<String>> = exact.iter().map(declared).collect();
            widened.iter().map(declared).any(|other| {
                !taken.iter().any(|ty| match ty.as_deref() {
                    None => true,
                    Some("float") if other.as_deref() == Some("int") => true,
                    _ => *ty == other,
                })
            })
        });
        unknown
    }

    /// What `find` returns for `key`, then for a `float` receiver when `key`
    /// has an `int`. `None` when neither has a method. This is for the function form
    /// `f(x, ...)`, where the receiver is an argument that widens like any other. In
    /// `x.f(...)` the method has to be one for `int`. Only the receiver itself widens,
    /// never a collection's elements.
    fn widen_receiver(
        key: &(String, String),
        find: impl Fn(&(String, String)) -> Option<MethodSet>,
    ) -> Option<FoundMethods> {
        let mut found: FoundMethods = find(key).into_iter().collect();
        if key.0 == Type::Int.describe() {
            found.extend(find(&(Type::Float.describe(), key.1.clone())));
        }
        (!found.is_empty()).then_some(found)
    }

    /// The methods declared for exactly `key`. The current
    /// namespace is searched first (the main script's methods, or the active
    /// library's own methods), then the methods exported by the libraries it
    /// imports, in arena order. The unit is `Some` for an imported method,
    /// whose body must run in that library's namespace.
    pub(crate) fn find_method(&self, key: &(String, String)) -> Option<MethodSet> {
        self.own_methods(key).or_else(|| {
            self.imported_units()
                .into_iter()
                .find_map(|unit| self.exported_methods(unit, key))
        })
    }

    /// The methods of every namespace that has them, in the search order of
    /// [`Self::find_method`].
    fn find_methods(&self, key: &(String, String)) -> Vec<MethodSet> {
        let imported = self.imported_units().into_iter();
        self.own_methods(key)
            .into_iter()
            .chain(imported.filter_map(|unit| self.exported_methods(unit, key)))
            .collect()
    }

    fn own_methods(&self, key: &(String, String)) -> Option<MethodSet> {
        let own = match self.lib_ctx.last() {
            Some(frame) => self.lib_methods.get(frame.unit)?.get(key)?,
            None => self.methods.get(key)?,
        };
        (!own.is_empty()).then(|| (own.clone(), None))
    }

    fn exported_methods(&self, unit: usize, key: &(String, String)) -> Option<MethodSet> {
        let defs: Overloads = self
            .lib_methods
            .get(unit)?
            .get(key)?
            .iter()
            .filter(|def| def.exported)
            .cloned()
            .collect();
        (!defs.is_empty()).then_some((defs, Some(unit)))
    }

    /// The arena units the current namespace imports, ascending and distinct.
    pub(crate) fn imported_units(&self) -> Vec<usize> {
        let mut units: Vec<usize> = match self.lib_ctx.last() {
            Some(frame) => self.libs.units[frame.unit]
                .imports
                .values()
                .copied()
                .collect(),
            None => self.libs.main_aliases.values().copied().collect(),
        };
        units.sort_unstable();
        units.dedup();
        units
    }

    /// Expand `m(x, ...)` when `m` names no function but a method of the
    /// current namespace (the main script's methods, or the active library's
    /// own): Pine lets a method be called as a function, with its receiver as
    /// the first argument. The receiver is bound once and its type picks the
    /// method, exactly as for `x.m(...)`, so a receiver of the wrong type is an
    /// error rather than a call to another type's method. `None` when the
    /// namespace has no method of that name.
    pub(crate) fn try_method_as_function(
        &mut self,
        callee: &ast::Ident,
        args: &[ast::CallArg],
        span: Span,
    ) -> Option<HirExpr> {
        if callee.name.contains('.') {
            return None;
        }
        let has_method = match self.lib_ctx.last() {
            Some(frame) => self
                .lib_methods
                .get(frame.unit)
                .is_some_and(|table| table.keys().any(|(_, m)| *m == callee.name)),
            None => self.methods.keys().any(|(_, m)| *m == callee.name),
        };
        if !has_method {
            return None;
        }
        let Some((receiver, rest)) = args.split_first().filter(|(r, _)| r.name.is_none()) else {
            self.error(
                codes::E0224,
                format!(
                    "`{}` is a method; pass its receiver as the first argument",
                    callee.name
                ),
                span,
                "call it as `x.method(...)` or `method(x, ...)`",
            );
            for arg in args {
                let _ = self.analyze_expr(&arg.value);
            }
            return Some(self.error_expr(span));
        };
        Some(self.analyze_method_call_expr(&receiver.value, callee, rest, span, true))
    }

    /// The overload in `defs` that a call with `args` resolves to. A lone
    /// definition is always chosen (its own checks report a mismatch). Among
    /// several, only those whose parameters can bind `args` qualify, and when
    /// more than one does, the declared parameter types decide against the
    /// argument types [`Self::inferred_arg_type`] can tell without analysis: a
    /// known mismatch disqualifies, and an exact match outranks an `int`
    /// argument for a `float` parameter. Candidates that declare the same types
    /// are told apart by [`Self::closest_by_qualifier`]. The choice must not be a
    /// guess: a tie, or remaining candidates that declare different types for an
    /// argument whose type is not known, is [`OverloadMiss::Ambiguous`].
    pub(crate) fn select_overload(
        &mut self,
        defs: &[Rc<ast::FuncDef>],
        args: &[ast::CallArg],
    ) -> Result<usize, OverloadMiss> {
        if let Some(index) = singleton_overload_index(defs.len()) {
            return Ok(index);
        }
        // Each of them is compared with the arguments, in each call.
        self.count_in_function(defs.len());
        let fitting: Vec<usize> = (0..defs.len())
            .filter(|&i| accepts_call_args(&defs[i], args))
            .collect();
        match fitting.as_slice() {
            [] => return Err(OverloadMiss::NoneFits),
            [only] => return Ok(*only),
            _ => {}
        }
        let types = self.inferred_arg_types(args);
        let scored: Vec<(usize, u32)> = fitting
            .iter()
            .filter_map(|&i| Some((i, self.overload_type_score(&defs[i], args, &types)?)))
            .collect();
        let Some(top) = scored.iter().map(|&(_, score)| score).max() else {
            return Err(OverloadMiss::NoneFits);
        };
        // An argument of unknown type could still overturn the choice when the
        // remaining candidates declare different types for it.
        for (j, arg) in args.iter().enumerate() {
            if types[j].is_some() {
                continue;
            }
            let mut declared = scored
                .iter()
                .map(|&(i, _)| param_for_arg(&defs[i], j, arg).and_then(|p| p.ty.as_ref()));
            let first = declared
                .next()
                .flatten()
                .map(|ty| self.declared_type_key(ty));
            if declared.any(|ty| ty.map(|ty| self.declared_type_key(ty)) != first) {
                return Err(OverloadMiss::Ambiguous);
            }
        }
        let best = scored.iter().filter(|&&(_, score)| score == top);
        let best: Vec<usize> = best.map(|&(i, _)| i).collect();
        match best.as_slice() {
            [only] => Ok(*only),
            _ => self.closest_by_qualifier(defs, &best, args),
        }
    }

    /// The one of the overloads `tied`, which match the argument types equally
    /// well, whose declared qualifiers are the closest to those of `args`. An
    /// overload cannot take an argument with a stronger qualifier than it
    /// declares. Of those that can, the winner declares the weakest qualifier
    /// for every argument.
    fn closest_by_qualifier(
        &self,
        defs: &[Rc<ast::FuncDef>],
        tied: &[usize],
        args: &[ast::CallArg],
    ) -> Result<usize, OverloadMiss> {
        let mut deciding = Vec::new();
        for (j, arg) in args.iter().enumerate() {
            let declared = |&i: &usize| {
                let def = &defs[i];
                let index = param_index_for_arg(def, j, arg)?;
                let ty = declared_param_type(def, index)?;
                Some((
                    self.declared_type_key(ty),
                    declared_value_qualifier(def, index),
                ))
            };
            let first = declared(&tied[0]);
            let mut differs = false;
            for other in tied[1..].iter().map(declared) {
                if first.as_ref().map(|(ty, _)| ty) != other.as_ref().map(|(ty, _)| ty) {
                    return Err(OverloadMiss::Ambiguous);
                }
                differs |= first != other;
            }
            if differs {
                deciding.push(j);
            }
        }
        if deciding.is_empty() {
            return Err(OverloadMiss::SameParameters);
        }
        let found: Vec<_> = deciding
            .iter()
            .map(|&j| self.arg_qualifier(&args[j].value))
            .collect();
        let unknown = deciding.iter().zip(&found).filter(|(_, q)| q.is_none());
        let unknown: Vec<usize> = unknown.map(|(&j, _)| j).collect();
        if !unknown.is_empty() {
            let context = |&j: &usize| Self::is_only_na(&args[j].value);
            return Err(if unknown.iter().any(context) {
                OverloadMiss::Ambiguous
            } else {
                OverloadMiss::UnknownQualifiers(unknown)
            });
        }
        // What each overload declares for the deciding arguments.
        let declared = tied.iter().map(|&i| {
            let qualifiers = deciding.iter().map(|&j| {
                param_index_for_arg(&defs[i], j, &args[j])
                    .and_then(|index| declared_value_qualifier(&defs[i], index))
            });
            (i, qualifiers.collect::<Vec<_>>())
        });
        let declared: Vec<_> = declared.collect();
        let takes = |declared: &[Option<Qualifier>]| {
            let mut pairs = declared.iter().zip(&found);
            pairs.all(|(declared, found)| declared >= found)
        };
        let able: Vec<_> = declared.iter().filter(|(_, d)| takes(d)).collect();
        if able.is_empty() {
            return Err(OverloadMiss::NoneFits);
        }
        // The weakest that any of them declares, for each argument.
        let closest: Vec<_> = (0..deciding.len())
            .map(|k| able.iter().filter_map(|(_, declared)| declared[k]).min())
            .collect();
        let mut winners = able.iter().filter(|(_, declared)| *declared == closest);
        match (winners.next(), winners.next()) {
            (Some((winner, _)), None) => Ok(*winner),
            (Some(_), Some(_)) => Err(OverloadMiss::SameParameters),
            (None, _) => Err(OverloadMiss::CrossedQualifiers),
        }
    }

    /// The qualifier of a call argument when it follows from the source alone:
    /// that of a literal or a variable. A wrong one would silently pick the
    /// wrong overload, so a variable that may change is series, wherever in its
    /// scope that happens. In a function, a `:=` that always runs gives it the
    /// qualifier of the value instead. A typed parameter without a written
    /// qualifier has that of its argument, and is at least simple.
    fn arg_qualifier(&self, expr: &ast::Expr) -> Option<Qualifier> {
        match Self::ungroup_expr(expr) {
            ast::Expr::Int { .. }
            | ast::Expr::Float { .. }
            | ast::Expr::Bool { .. }
            | ast::Expr::Na { .. }
            | ast::Expr::Str { .. }
            | ast::Expr::Color { .. } => Some(Qualifier::Const),
            ast::Expr::Ident(ident) => {
                let id = self.lookup_variable(&ident.name)?;
                Some(if self.symbol_is_temporal(id) {
                    Qualifier::Series
                } else {
                    let known = self.symbols[id.0 as usize].qualifier;
                    known
                        .max(self.names.overload_qualifier(id))
                        .max(self.parameter_overload_qualifier(id))
                })
            }
            _ => None,
        }
    }

    /// The type of a call argument when it follows from the source alone,
    /// without analyzing it (which would evaluate it): literals, variables in
    /// scope, built-in series and constants, casts, pure built-ins with a fixed
    /// result type, history references, and arithmetic, comparison, logic and
    /// ternaries over those, typed as the analyzer types them (`int / int` is
    /// `int`). `None` otherwise, including `na`.
    fn inferred_arg_type(&self, expr: &ast::Expr) -> Option<Type> {
        match expr {
            ast::Expr::Int { .. } => Some(Type::Int),
            ast::Expr::Float { .. } => Some(Type::Float),
            ast::Expr::Bool { .. } => Some(Type::Bool),
            ast::Expr::Str { .. } => Some(Type::String),
            ast::Expr::Color { .. } => Some(Type::Color),
            ast::Expr::Group { inner, .. } => self.inferred_arg_type(inner),
            ast::Expr::History { target, .. } => self.inferred_arg_type(target),
            ast::Expr::Ident(ident) => {
                if let Some(id) = self.lookup_variable(&ident.name) {
                    let ty = self.symbols[id.0 as usize].ty.clone();
                    return (!ty.is_error()).then_some(ty);
                }
                if let Some(series) = self.registry.lookup_series(&ident.name) {
                    return Some(if series.is_bool() {
                        Type::Bool
                    } else if series.is_int() {
                        Type::Int
                    } else if series.is_string() {
                        Type::String
                    } else {
                        Type::Float
                    });
                }
                self.registry
                    .lookup_constant(&ident.name)
                    .map(|constant| constant.ty.clone())
            }
            ast::Expr::Unary { op, operand, .. } => match op {
                ast::UnaryOp::Not => Some(Type::Bool),
                _ => self
                    .inferred_arg_type(operand)
                    .filter(|ty| matches!(ty, Type::Int | Type::Float)),
            },
            ast::Expr::Binary { op, lhs, rhs, .. } => match op {
                ast::BinaryOp::Lt
                | ast::BinaryOp::Le
                | ast::BinaryOp::Gt
                | ast::BinaryOp::Ge
                | ast::BinaryOp::Eq
                | ast::BinaryOp::Ne
                | ast::BinaryOp::And
                | ast::BinaryOp::Or => Some(Type::Bool),
                ast::BinaryOp::Add
                | ast::BinaryOp::Sub
                | ast::BinaryOp::Mul
                | ast::BinaryOp::Div
                | ast::BinaryOp::Rem => {
                    match (self.inferred_arg_type(lhs)?, self.inferred_arg_type(rhs)?) {
                        (Type::Int, Type::Int) => Some(Type::Int),
                        (Type::Int | Type::Float, Type::Int | Type::Float) => Some(Type::Float),
                        (Type::String, Type::String) if *op == ast::BinaryOp::Add => {
                            Some(Type::String)
                        }
                        _ => None,
                    }
                }
            },
            ast::Expr::Ternary { then_e, else_e, .. } => {
                match (
                    self.inferred_arg_type(then_e)?,
                    self.inferred_arg_type(else_e)?,
                ) {
                    (a, b) if a == b => Some(a),
                    (Type::Int | Type::Float, Type::Int | Type::Float) => Some(Type::Float),
                    _ => None,
                }
            }
            ast::Expr::Call { callee, .. } => {
                if let Some(ty) = cast_result_type(&callee.name) {
                    return Some(ty);
                }
                let function = self.builtin_function(&callee.name, false)?;
                match function.pure_result? {
                    PureResult::Float => Some(Type::Float),
                    PureResult::Bool => Some(Type::Bool),
                    PureResult::Int => Some(Type::Int),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Report a call that [`Self::select_overload`] could not resolve, and
    /// analyze its arguments for their own errors.
    fn overload_miss(
        &mut self,
        name: &str,
        miss: OverloadMiss,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let unclear = || format!("cannot tell which overload of `{name}` this call means");
        let (message, label) = match miss {
            OverloadMiss::NoneFits => (
                format!("no overload of `{name}` takes these {} argument(s)", args.len()),
                "check the number, names, types and qualifiers of the arguments",
            ),
            OverloadMiss::Ambiguous | OverloadMiss::UnknownQualifiers(_) => (
                unclear(),
                "give the deciding argument an explicit type, e.g. assign it to a `float` or `int` variable first",
            ),
            OverloadMiss::SameParameters => (
                unclear(),
                "several overloads take these arguments equally well; pass an argument that only one of them takes, or change an overload",
            ),
            OverloadMiss::CrossedQualifiers => (
                unclear(),
                "no overload has the closest qualifier for every argument; assign one of them to a `series` variable first, e.g. `series int x = 1`",
            ),
        };
        self.error(codes::E0224, message, span, label);
        for arg in args {
            let _ = self.analyze_expr(&arg.value);
        }
        self.error_expr(span)
    }

    /// Build [`Self::lib_functions`] from every library unit's functions.
    pub(crate) fn collect_library_functions(&mut self) {
        let shared = |defs: &Vec<ast::FuncDef>| defs.iter().cloned().map(Rc::new).collect();
        let tables = self.libs.units.iter().map(|unit| {
            let functions = unit.functions.iter();
            functions
                .map(|(name, defs)| (name.clone(), shared(defs)))
                .collect()
        });
        self.lib_functions = tables.collect();
    }

    /// Report each library export that calls an input directly, or a request
    /// although the library turns dynamic requests off, once, whether or not
    /// the script uses the export. This runs during analysis, where the imports of
    /// the library are known, and so that a bad input default still receives its
    /// own diagnostic.
    pub(crate) fn check_library_exports(&mut self) {
        // Function tables have no source order.
        let mut errors = Vec::new();
        for index in 0..self.libs.units.len() {
            self.lib_ctx.push(LibFrame { unit: index });
            let unit = &self.libs.units[index];
            let mut exports: Vec<_> = unit
                .functions
                .values()
                .flatten()
                .chain(&unit.methods)
                .filter(|def| def.exported)
                .collect();
            exports.sort_unstable_by_key(|def| def.span.start);
            let declaration = unit.declaration.as_ref();
            let no_requests = declaration.is_some_and(|library| !library.dynamic_requests);
            for def in exports {
                errors.extend(self.validate_exported_inputs(def));
                if no_requests {
                    errors.extend(self.library_request_errors(def));
                }
            }
            self.lib_ctx.pop();
        }
        self.diagnostics.extend(errors);
    }

    /// Build [`Self::lib_methods`] from every library unit's methods, keyed by
    /// receiver like a main-script method. A method whose receiver is a type
    /// the analyzer does not know at this point (a type the library declares
    /// itself) is left out. A second method with the same receiver type, name
    /// and signature is `E0224`, a redefinition. A method overloaded by its
    /// other parameters is kept beside the others, and a call picks one with
    /// [`Self::select_overload`].
    pub(crate) fn collect_library_methods(&mut self) {
        let mut tables = Vec::with_capacity(self.libs.units.len());
        let mut redefinitions = Diagnostics::new();
        for unit_index in 0..self.libs.units.len() {
            let unit = self.libs.units[unit_index].clone();
            self.lib_ctx.push(LibFrame { unit: unit_index });
            let mut table: HashMap<(String, String), Overloads> = HashMap::new();
            for def in &unit.methods {
                let Some(receiver) = &def.receiver else {
                    continue;
                };
                let Some(key) = self.receiver_type_key(receiver) else {
                    continue;
                };
                let map_key = (key, def.name.name.clone());
                let overloads = table.entry(map_key.clone()).or_default();
                if let Some(first) = overloads.iter().find(|first| same_signature(first, def)) {
                    redefinitions.push(
                        Diagnostic::error(
                            codes::E0224,
                            format!(
                                "method `{}` is already defined for `{}`",
                                def.name.name, map_key.0
                            ),
                        )
                        .with_label(def.name.span, "redefined here")
                        .with_label(first.name.span, "first defined here"),
                    );
                    continue;
                }
                overloads.push(Rc::new(def.clone()));
            }
            tables.push(table);
            self.lib_ctx.pop();
        }
        self.diagnostics.extend(redefinitions.finish());
        self.lib_methods = tables;
    }

    /// Hold to its declared type every typed parameter default that no call
    /// reached, in the script and in every linked library.
    ///
    /// A call that omits an argument evaluates the default and checks it
    /// against the declared type ([`Self::expand_def_scoped`]), so a default
    /// of the wrong type used to be an error only when some call omitted it:
    /// `f(int n = 2.5)` compiled when `f` was never called, or always called
    /// with `n`. A method's receiver cannot be omitted, so its default was
    /// never checked at all. This checks the defaults that are left, after
    /// the statements, when every call has been analyzed, so that a default
    /// is reported by the calls that reach it or here, never by both. A field
    /// default of the wrong type is likewise an error at its declaration
    /// (`collect_types`).
    ///
    /// Evaluating a default here would give it effects no call asked for, so
    /// only a default built from literals is typed ([`literal_type`]). Any
    /// other one is still checked only by a call that omits the argument.
    pub(crate) fn check_unevaluated_defaults(&mut self) {
        /// A literal default that no call reached.
        struct Unevaluated {
            /// The library unit that defines the function; `None` for the
            /// script's own.
            unit: Option<usize>,
            function: String,
            param: String,
            declared: ast::FieldType,
            default: Span,
            found: Type,
        }

        /// The literal defaults of `defs`, in source order, that are not in
        /// `evaluated`. A method's first parameter is declared by its
        /// receiver type.
        fn unevaluated(
            unit: Option<usize>,
            mut defs: Vec<&ast::FuncDef>,
            evaluated: &HashSet<Span>,
            out: &mut Vec<Unevaluated>,
        ) {
            // The definitions come out of hash maps.
            defs.sort_by_key(|def| def.span.start);
            for def in defs {
                for (index, param) in def.params.iter().enumerate() {
                    let receiver = if index == 0 {
                        def.receiver.as_ref()
                    } else {
                        None
                    };
                    let (Some(declared), Some(default)) =
                        (param.ty.as_ref().or(receiver), &param.default)
                    else {
                        continue;
                    };
                    if evaluated.contains(&default.span()) {
                        continue;
                    }
                    if let Some(found) = literal_type(default) {
                        out.push(Unevaluated {
                            unit,
                            function: def.name.name.clone(),
                            param: param.name.name.clone(),
                            declared: declared.clone(),
                            default: default.span(),
                            found,
                        });
                    }
                }
            }
        }

        // The definitions a call can expand: a rejected redefinition is in
        // none of these tables.
        let mut defaults = Vec::new();
        unevaluated(
            None,
            self.functions
                .values()
                .chain(self.methods.values())
                .flatten()
                .map(|def| &**def)
                .collect(),
            &self.evaluated_defaults,
            &mut defaults,
        );
        for (unit, functions) in self.lib_functions.iter().enumerate() {
            unevaluated(
                Some(unit),
                functions
                    .values()
                    .chain(
                        self.lib_methods
                            .get(unit)
                            .into_iter()
                            .flat_map(HashMap::values),
                    )
                    .flatten()
                    .map(|def| &**def)
                    .collect(),
                &self.evaluated_defaults,
                &mut defaults,
            );
        }

        for default in defaults {
            // A library's signature names its types in its own namespace.
            if let Some(unit) = default.unit {
                self.lib_ctx.push(LibFrame { unit });
            }
            let expected = self.resolve_declared_type_quietly(&default.declared);
            if default.unit.is_some() {
                self.lib_ctx.pop();
            }
            // A declared type that does not resolve holds the default to
            // nothing; a call that reaches the parameter reports the type.
            let Some(expected) = expected else {
                continue;
            };
            let widens = expected == Type::Float && default.found == Type::Int;
            if default.found != expected && !widens {
                self.report_mistyped_default(
                    &default.function,
                    &default.param,
                    default.default,
                    &expected,
                    &default.found,
                );
            }
        }
    }

    /// [`Self::resolve_field_type`] for a parameter's declared type, without
    /// its diagnostics: `None` when the type does not resolve.
    fn resolve_declared_type_quietly(&mut self, ty: &ast::FieldType) -> Option<Type> {
        let mark = self.diagnostics.mark();
        let resolved = self.resolve_field_type(ty, "");
        self.diagnostics.rollback(mark);
        resolved
    }

    /// Report a parameter default that does not have its parameter's declared
    /// type (`E0205`), at the default.
    fn report_mistyped_default(
        &mut self,
        function: &str,
        param: &str,
        default: Span,
        expected: &Type,
        found: &Type,
    ) {
        self.error(
            codes::E0205,
            format!(
                "`{function}` default for parameter `{param}` must be {}, found {}",
                expected.describe_beside(found),
                found.describe_beside(expected)
            ),
            default,
            format!("expected {}", expected.describe()),
        );
    }

    /// Shared inlining core for user functions and methods. `name` is the
    /// display/recursion-guard name; `def` is the AST template. See
    /// [`Self::expand_function_call`] for the semantics.
    pub(crate) fn expand_def(
        &mut self,
        name: &str,
        def: &ast::FuncDef,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        self.expand_def_scoped(name, def, args, span, None)
    }

    /// The compile-time integer value of an expression, when statically
    /// known: an int literal, checked integer arithmetic over known values,
    /// `math.max`, `math.min` or `nz` of known values, or a symbol carrying a
    /// propagated literal (`const_int` — an inlined function parameter bound
    /// to a literal argument). `None` for anything else; this is deliberately
    /// not a general constant folder.
    pub(crate) fn ast_const_int(&self, expr: &ast::Expr) -> Option<i64> {
        self.ast_known_int(expr).map(|(value, _)| value)
    }

    /// The built-in `math.max`, `math.min` or `nz` call `expr` is, when every
    /// argument is positional. A user function of that name, or a variable or
    /// import alias that makes `math.` mean something else, is not one. The
    /// caller still has to know each argument as an int.
    fn ast_known_int_call<'e>(&self, expr: &'e ast::Expr) -> Option<KnownIntCall<'e>> {
        let ast::Expr::Call {
            callee,
            args,
            type_args,
            ..
        } = expr
        else {
            return None;
        };
        if !type_args.is_empty()
            || args.iter().any(|arg| arg.name.is_some())
            || self.current_functions().contains_key(&callee.name)
        {
            return None;
        }
        match callee.name.as_str() {
            name @ ("math.max" | "math.min") if args.len() >= 2 && self.math_is_builtin() => {
                Some(KnownIntCall::Extreme {
                    max: name == "math.max",
                    args,
                })
            }
            "nz" => match args.as_slice() {
                [value] => Some(KnownIntCall::Nz {
                    value: &value.value,
                    replacement: None,
                }),
                [value, replacement] => Some(KnownIntCall::Nz {
                    value: &value.value,
                    replacement: Some(&replacement.value),
                }),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether `math.` names the built-in namespace here: no variable or
    /// import alias takes that name.
    fn math_is_builtin(&self) -> bool {
        self.lookup_variable("math").is_none() && self.resolve_alias("math").is_none()
    }

    /// Whether the value [`Self::ast_known_int`] gives `expr` comes through a
    /// `math.max`, `math.min` or `nz` call, directly or through a name.
    pub(crate) fn ast_folds_through_call(&self, expr: &ast::Expr) -> bool {
        match expr {
            ast::Expr::Group { inner, .. } => self.ast_folds_through_call(inner),
            ast::Expr::Unary { operand, .. } => self.ast_folds_through_call(operand),
            ast::Expr::Binary { lhs, rhs, .. } => {
                self.ast_folds_through_call(lhs) || self.ast_folds_through_call(rhs)
            }
            ast::Expr::Ident(ident) => self
                .lookup_variable(&ident.name)
                .is_some_and(|id| self.ints_folded_through_calls.contains(&id)),
            ast::Expr::Call { .. } => self.ast_known_int_call(expr).is_some(),
            _ => false,
        }
    }

    /// The statically known integer and whether it uses a Pine input's
    /// default: an int literal, a symbol with a known value, or groups, signs,
    /// checked `+ - * %`, `math.max`, `math.min` and `nz` over such values.
    pub(crate) fn ast_known_int(&self, expr: &ast::Expr) -> Option<(i64, bool)> {
        match expr {
            ast::Expr::Group { inner, .. } => self.ast_known_int(inner),
            ast::Expr::Unary {
                op: ast::UnaryOp::Neg,
                operand,
                ..
            } => {
                let (value, uses_input_default) = self.ast_known_int(operand)?;
                Some((value.checked_neg()?, uses_input_default))
            }
            ast::Expr::Unary {
                op: ast::UnaryOp::Pos,
                operand,
                ..
            } => self.ast_known_int(operand),
            ast::Expr::Binary { op, lhs, rhs, .. } => {
                let (lhs, lhs_uses_input_default) = self.ast_known_int(lhs)?;
                let (rhs, rhs_uses_input_default) = self.ast_known_int(rhs)?;
                let value = match op {
                    ast::BinaryOp::Add => lhs.checked_add(rhs),
                    ast::BinaryOp::Sub => lhs.checked_sub(rhs),
                    ast::BinaryOp::Mul => lhs.checked_mul(rhs),
                    ast::BinaryOp::Rem => lhs.checked_rem(rhs),
                    // Int division can retain a fractional runtime value.
                    _ => None,
                }?;
                Some((value, lhs_uses_input_default || rhs_uses_input_default))
            }
            ast::Expr::Int { value, .. } => Some((*value, false)),
            ast::Expr::Ident(ident) => {
                let id = self.lookup_variable(&ident.name)?;
                if self.changes_during_for_end(id) {
                    return None;
                }
                let value = self.symbols[id.0 as usize].const_int?;
                Some((value, self.ints_from_input_defaults.contains(&id)))
            }
            ast::Expr::Call { .. } => match self.ast_known_int_call(expr)? {
                KnownIntCall::Extreme { max, args } => {
                    let (first, rest) = args.split_first()?;
                    let mut folded = self.ast_known_int(&first.value)?;
                    for arg in rest {
                        let (value, uses_input_default) = self.ast_known_int(&arg.value)?;
                        folded = (
                            if max {
                                folded.0.max(value)
                            } else {
                                folded.0.min(value)
                            },
                            folded.1 || uses_input_default,
                        );
                    }
                    Some(folded)
                }
                // A known int is never `na`: an int input always has a value.
                // The replacement only has to be an int, so the call is one.
                KnownIntCall::Nz { value, replacement } => {
                    if let Some(replacement) = replacement {
                        self.ast_known_int(replacement)?;
                    }
                    self.ast_known_int(value)
                }
            },
            _ => None,
        }
    }

    /// The integer formula over inputs that [`Self::ast_known_int`] folds at
    /// the input defaults, arm by arm: groups, signs, `+ - * %`, `math.max`,
    /// `math.min`, int literals, symbols with a known value that does not come
    /// from an input default, direct int inputs and stamped formula aliases.
    /// `nz` contributes its value only when that is built from inputs,
    /// constants and their larger or smaller values. `None` when the
    /// expression has any other form, reads no input, has more than
    /// [`pinewasm_hir::TA_FORMULA_MAX_OPS`] operations or a constant beyond
    /// [`pinewasm_hir::TA_FORMULA_MAX_CONST`].
    pub(crate) fn ast_int_formula(
        &self,
        expr: &ast::Expr,
    ) -> Option<Vec<pinewasm_hir::TaFormulaOp>> {
        let mut ops = Vec::new();
        self.push_int_formula(expr, &mut ops)?;
        (pinewasm_hir::ta_formula_shape_error(&ops).is_none()).then_some(ops)
    }

    fn push_int_formula(
        &self,
        expr: &ast::Expr,
        ops: &mut Vec<pinewasm_hir::TaFormulaOp>,
    ) -> Option<()> {
        use pinewasm_hir::TaFormulaOp;
        let push_const = |ops: &mut Vec<TaFormulaOp>, value: i64| {
            (value.unsigned_abs() <= pinewasm_hir::TA_FORMULA_MAX_CONST as u64).then(|| {
                ops.push(TaFormulaOp::Const(value));
            })
        };
        match expr {
            ast::Expr::Group { inner, .. } => self.push_int_formula(inner, ops)?,
            ast::Expr::Unary {
                op: ast::UnaryOp::Neg,
                operand,
                ..
            } => {
                self.push_int_formula(operand, ops)?;
                ops.push(TaFormulaOp::Neg);
            }
            ast::Expr::Unary {
                op: ast::UnaryOp::Pos,
                operand,
                ..
            } => self.push_int_formula(operand, ops)?,
            ast::Expr::Binary { op, lhs, rhs, .. } => {
                let op = match op {
                    ast::BinaryOp::Add => TaFormulaOp::Add,
                    ast::BinaryOp::Sub => TaFormulaOp::Sub,
                    ast::BinaryOp::Mul => TaFormulaOp::Mul,
                    ast::BinaryOp::Rem => TaFormulaOp::Rem,
                    _ => return None,
                };
                self.push_int_formula(lhs, ops)?;
                self.push_int_formula(rhs, ops)?;
                ops.push(op);
            }
            ast::Expr::Int { value, .. } => push_const(ops, *value)?,
            ast::Expr::Ident(ident) => {
                let id = self.lookup_variable(&ident.name)?;
                if let Some(&(input, negated)) = self.ta_int_inputs.get(&id) {
                    ops.push(TaFormulaOp::Input(input));
                    if negated {
                        ops.push(TaFormulaOp::Neg);
                    }
                } else if let Some(formula) = self.ta_int_formulas.get(&id) {
                    ops.extend_from_slice(formula);
                } else if self.ints_from_input_defaults.contains(&id) {
                    // Calculated from an input with no recorded formula.
                    return None;
                } else {
                    push_const(ops, self.symbols[id.0 as usize].const_int?)?;
                }
            }
            ast::Expr::Call { .. } => match self.ast_known_int_call(expr)? {
                KnownIntCall::Extreme { max, args } => {
                    let op = if max {
                        TaFormulaOp::Max
                    } else {
                        TaFormulaOp::Min
                    };
                    let (first, rest) = args.split_first()?;
                    self.push_int_formula(&first.value, ops)?;
                    for arg in rest {
                        self.push_int_formula(&arg.value, ops)?;
                        ops.push(op);
                    }
                }
                KnownIntCall::Nz { value, .. } => {
                    let mut inner = Vec::new();
                    self.push_int_formula(value, &mut inner)?;
                    // A sign or `+ - * %` can overflow or divide by zero at
                    // a selected input. The value is then `na` and `nz` gives
                    // the replacement, but a formula can only fail there.
                    let never_na = inner.iter().all(|op| {
                        matches!(
                            op,
                            TaFormulaOp::Input(_)
                                | TaFormulaOp::Const(_)
                                | TaFormulaOp::Max
                                | TaFormulaOp::Min
                        )
                    });
                    if !never_na {
                        return None;
                    }
                    ops.append(&mut inner);
                }
            },
            _ => return None,
        }
        (ops.len() <= pinewasm_hir::TA_FORMULA_MAX_OPS).then_some(())
    }

    /// The formula of a value folded from input defaults, checked against
    /// that fold: evaluated at the declared defaults it must give `value`.
    pub(crate) fn default_derived_formula(
        &self,
        expr: &ast::Expr,
        value: i64,
    ) -> Option<Vec<pinewasm_hir::TaFormulaOp>> {
        let ops = self.ast_int_formula(expr)?;
        let at_defaults = pinewasm_hir::eval_ta_formula(&ops, |input| {
            match self.inputs.get(input as usize)?.defval {
                InputValue::Int(value) => Some(value),
                _ => None,
            }
        });
        let () = debug_assert_eq!(
            at_defaults,
            Some(value),
            "a TA formula must agree with the compile-time fold at the input defaults"
        );
        (at_defaults == Some(value)).then_some(ops)
    }

    /// Whether `expr` has a shape whose number may be folded at compile time
    /// for a fixed `ta.*` argument (see [`Self::ta_known_number`]): number
    /// literals, names, groups, unary `+`/`-`, `+ - * / %`, and positional
    /// calls of the built-ins `int`, `float`, `math.floor`, `math.ceil`,
    /// `math.round` (one argument), `math.min`, `math.max`, `math.abs` and
    /// `math.sqrt`. User, library, method and `input.*` calls never qualify:
    /// a call with side effects can still return a constant.
    pub(crate) fn ast_foldable_number(&self, expr: &ast::Expr) -> bool {
        match expr {
            ast::Expr::Int { .. } | ast::Expr::Float { .. } | ast::Expr::Ident(_) => true,
            ast::Expr::Group { inner, .. } => self.ast_foldable_number(inner),
            ast::Expr::Unary {
                op: ast::UnaryOp::Neg | ast::UnaryOp::Pos,
                operand,
                ..
            } => self.ast_foldable_number(operand),
            ast::Expr::Binary {
                op:
                    ast::BinaryOp::Add
                    | ast::BinaryOp::Sub
                    | ast::BinaryOp::Mul
                    | ast::BinaryOp::Div
                    | ast::BinaryOp::Rem,
                lhs,
                rhs,
                ..
            } => self.ast_foldable_number(lhs) && self.ast_foldable_number(rhs),
            ast::Expr::Call {
                callee,
                args,
                type_args,
                ..
            } => {
                let arity_ok = match callee.name.as_str() {
                    "int" | "float" | "math.floor" | "math.ceil" | "math.round" | "math.abs"
                    | "math.sqrt" => args.len() == 1,
                    "math.min" | "math.max" => args.len() >= 2,
                    _ => false,
                };
                arity_ok
                    && (!callee.name.starts_with("math.") || self.math_is_builtin())
                    && type_args.is_empty()
                    && args
                        .iter()
                        .all(|arg| arg.name.is_none() && self.ast_foldable_number(&arg.value))
            }
            _ => false,
        }
    }

    /// Inlining core shared by local functions, methods, and library functions.
    /// The body and every omitted parameter's default belong to the
    /// definition, so they resolve names in its scope
    /// ([`Self::enter_definition_scope`]): its parameters and locals, then the
    /// globals of the namespace it was written in, never the caller's locals.
    /// `lib`, when `Some((unit, global_scope))`, names a library definition's
    /// namespace (unit index + its global scope), so those names resolve
    /// against the library, not the importer. Arguments the caller writes are
    /// evaluated first, in the caller's scope and namespace. `None` inlines a
    /// local function/method.
    pub(crate) fn expand_def_scoped(
        &mut self,
        name: &str,
        def: &ast::FuncDef,
        args: &[ast::CallArg],
        span: Span,
        lib: Option<(usize, HashMap<String, SymbolId>)>,
    ) -> HirExpr {
        // Count the resolved call before inlining can turn its result into
        // a literal. Local functions, imports and methods share this path.
        self.user_function_values += 1;
        let imported = lib.is_some();
        let discard_result = self.discarded_call == Some(span);
        if discard_result {
            // Consume only this call's marker; argument calls still need values.
            self.discarded_call = None;
        }
        // Bind positional + named arguments to the definition's parameters
        // (E0228 on a duplicate or unknown parameter name), then the guards:
        // an expansion budget blown by an earlier call short-circuits (the
        // structured diagnostic was already reported); direct or mutual
        // recursion is E0224; a deep *acyclic* call chain (`f0` calls `f1` …
        // calls `fN`) inlines to few statements — under the node budget — yet
        // recurses once per link through the analyzer, so the inline nesting
        // depth is bounded; the argument count must lie between the count of
        // non-default params and all params (`binder::plan_def_args` also
        // decides, per parameter, whether it takes its argument or its
        // default); and a pathological deep/fan-out call graph must hit the
        // expansion budget, never a hang or OOM. The order of these steps is
        // the generic `binder::expand_protocol`, which is extracted and
        // proved; the diagnostics are `ExpandCtx`'s.
        let params = def.params.iter();
        let param_names: Vec<&str> = params.map(|param| param.name.name.as_str()).collect();
        let defaults: Vec<Option<&ast::Expr>> =
            def.params.iter().map(|p| p.default.as_ref()).collect();
        let shapes = binder_param_shapes(&def.params, args);
        let has_default = binder_param_has_defaults(&def.params);
        // The call-stack frame names the definition, not just the name, so one
        // overload may call another of the same name while direct or mutual
        // recursion of one definition is still caught.
        let frame = format!("{name}@{:?}", def.span);
        // A function is measured once. A call that is refused, for its arguments or
        // over the limit, must not cost a look at the whole function.
        let sizes = &mut self.definition_sizes;
        let size = sizes.entry(def.span);
        let nodes = *size.or_insert_with(|| expansion_size::definition_nodes(def));
        let mut ctx = ExpandCtx {
            an: self,
            name,
            frame: &frame,
            def,
            param_names: &param_names,
            args,
            span,
        };
        let (dense, plan) = match binder::expand_protocol(
            &mut ctx,
            has_default.len(),
            &shapes,
            &has_default,
            nodes,
        ) {
            binder::Expansion::Error => return self.error_expr(span),
            binder::Expansion::Inline(dense, plan) => (dense, plan),
        };
        let bound = Self::dense_exprs(args, &defaults, &dense);
        let args = bound.as_slice();

        // Evaluate each argument (or its default) **once** into a hidden temp,
        // and bind the parameter name to that temp. Real arguments evaluate in
        // the caller's scope. An omitted parameter's default is part of the
        // definition, so it evaluates in the definition's scope, like the body;
        // it still runs at this call site, before any parameter is bound.
        let mut bindings: Vec<(String, SymbolId)> = Vec::with_capacity(def.params.len());
        let mut ok = true;
        for (i, param) in def.params.iter().enumerate() {
            // The binder returns one plan entry for each parameter.
            let selected = plan[i];
            // A default arrives directly (the parameter lies past the dense
            // arguments) or through the dense list (a later named argument
            // skipped this parameter).
            let from_default = match selected {
                binder::ParamSource::Arg(j) => matches!(dense[j], binder::Choice::Default(_)),
                binder::ParamSource::Default => true,
            };
            let arg_expr: &ast::Expr = match selected {
                binder::ParamSource::Arg(j) => args[j],
                binder::ParamSource::Default => param
                    .default
                    .as_ref()
                    .expect("plan_def_args chooses a default only for a parameter that has one"),
            };
            if from_default {
                let nodes = expansion_size::expression_nodes(arg_expr);
                self.expansion_nodes = self.expansion_nodes.saturating_add(nodes);
            }
            if from_default && param.ty.is_some() {
                // This call holds the default to the declared type below, or
                // reports why it cannot, so `check_unevaluated_defaults`
                // leaves the default alone.
                self.evaluated_defaults.insert(arg_expr.span());
            }
            let declared_type = if let Some(ty) = &param.ty {
                match self.resolve_field_type(ty, "") {
                    Some(ty) => Some(ty),
                    None => {
                        ok = false;
                        continue;
                    }
                }
            } else {
                None
            };
            let caller_scopes =
                from_default.then(|| self.enter_definition_scope(def.span, span, lib.clone()));
            let names = self.names_found();
            let functions_before = self.user_function_values;
            let mut value = self.analyze_expr_expecting(arg_expr, declared_type.as_ref());
            // Facts read from the source expression must resolve its names in
            // the same scope as its value did.
            let arg_known_int = self.ast_known_int(arg_expr);
            let arg_through_call = arg_known_int.is_some() && self.ast_folds_through_call(arg_expr);
            let arg_ta_input = self.ast_ta_input(arg_expr);
            let arg_formula = match arg_known_int {
                Some((value, true)) if arg_ta_input.is_none() => {
                    self.default_derived_formula(arg_expr, value)
                }
                _ => None,
            };
            let arg_known_number = if self.ast_foldable_number(arg_expr) {
                self.ta_known_number(&value)
            } else {
                None
            };
            if let Some(caller_scopes) = caller_scopes {
                if imported {
                    self.check_exported_globals(def, names, span);
                }
                self.leave_definition_scope(caller_scopes);
            }
            let rendering_value = self.rendering_inline.last(&value);
            if value.ty.is_error() {
                ok = false;
                continue;
            }
            if value.ty == Type::Void {
                self.error(
                    codes::E0205,
                    format!("`{name}` argument `{}` cannot be void", param.name.name),
                    arg_expr.span(),
                    "expected a value",
                );
                ok = false;
                continue;
            }
            // A receiver keeps its declared type on the method, and lookup has
            // already matched it, except that an `int` may take a `float` method.
            let float_receiver = def.receiver.as_ref().is_some_and(|ty| {
                let float = ast::FieldTypeKind::Scalar(ast::AnnotatedType::Float);
                i == 0 && ty.kind == float
            });
            if float_receiver && value.ty == Type::Int {
                value = Self::coerce_int_to_float(value);
            }
            if let Some(expected) = declared_type {
                if expected == Type::Float && value.ty == Type::Int {
                    value = Self::coerce_int_to_float(value);
                } else if value.ty != expected {
                    if from_default {
                        // The mistake is in the definition, not in this call.
                        self.report_mistyped_default(
                            &def.name.name,
                            &param.name.name,
                            arg_expr.span(),
                            &expected,
                            &value.ty,
                        );
                    } else {
                        self.error(
                            codes::E0205,
                            format!(
                                "`{name}` argument `{}` must be {}, found {}",
                                param.name.name,
                                expected.describe_beside(&value.ty),
                                value.ty.describe_beside(&expected)
                            ),
                            arg_expr.span(),
                            format!("expected {}", expected.describe()),
                        );
                    }
                    ok = false;
                    continue;
                }
            }
            // Preserve source closure before a declared Simple/Series ceiling
            // strengthens the argument's qualifier. Host-valued literals are
            // not source-closed even when their binding has no input leaves.
            let source_closed_active_origin = self.source_closed_active_expr_is_proven(&value);
            let const_text = self.is_const_text(&value);
            // Keep the caller's direct integer input even when a series
            // parameter strengthens its qualifier. This also covers an
            // inline input.int(...) with no caller-side name.
            let arg_ta_input = arg_ta_input.or_else(|| {
                self.selected_ta_int_input(&value)
                    .map(|input| (input, false))
            });
            // An explicit value-type qualifier is both an argument ceiling
            // and the parameter's qualifier inside the function. Inheriting
            // a const argument for a `series` parameter would incorrectly
            // let its result enter simple/const-only builtin parameters.
            // Reference parameters retain reference qualification regardless
            // of a written qualifier. Only scalar/color/enum declarations enter
            // this value-type branch.
            let value_parameter = declared_param_type(def, i).is_some_and(|ty| {
                matches!(
                    &ty.kind,
                    ast::FieldTypeKind::Scalar(_) | ast::FieldTypeKind::Color
                ) || matches!(&ty.kind, ast::FieldTypeKind::Named(name) if self.enums.contains_key(name))
            });
            let written_qualifier = param.qualifier.filter(|_| value_parameter);
            let written_qualifier = written_qualifier.map(param_qualifier);
            let fixed_numeric_argument = if matches!(
                param.qualifier,
                None | Some(ast::ParamQualifier::Const | ast::ParamQualifier::Simple)
            ) {
                self.baked_ta_argument(arg_expr, &value)
            } else {
                None
            };
            // A written qualifier of a method's receiver limits it as well.
            if value_parameter {
                if let Some(qualifier) = written_qualifier {
                    let found = self.limited_qualifier(&value, qualifier);
                    if qualifier < Qualifier::Series {
                        self.defer_temporal_fixedness_at(
                            &value,
                            name,
                            &param.name.name,
                            arg_expr.span(),
                        );
                    }
                    if found > qualifier {
                        self.error(
                            codes::E0206,
                            format!(
                                "`{name}` argument `{}` must be {} or weaker, found {}",
                                param.name.name,
                                qualifier.describe(),
                                found.describe()
                            ),
                            arg_expr.span(),
                            format!("expected a {} value", qualifier.describe()),
                        );
                        ok = false;
                        continue;
                    }
                    value.qualifier = qualifier;
                }
            }
            let current_feed_symbol = self
                .chart_symbol_origin_for_expr(&value)
                .filter(|series| *series != BuiltinSeries::SyminfoBasecurrency);
            let current_chart_timeframe = self.current_chart_timeframe_for_expr(&value);
            let input_origin = if matches!(&value.kind, HirExprKind::ReadVar { symbol, .. }
                if self.symbols[symbol.0 as usize].persistent)
            {
                None
            } else {
                self.input_origin_for_expr(&value)
            };
            // A hidden temp that stores the argument value once per bar. The
            // parameter reads it (history on a parameter reads the temp's
            // slot, so `p[1]` works).
            let temp = self.allocate_synthetic_slot(value.ty.clone(), param.span);
            let temp_id = SymbolId(temp.0);
            self.note_sources(temp_id, names);
            if let Some(written) = written_qualifier {
                self.names.settle_qualifier(temp_id, written);
            }
            self.names.note_parameter(temp_id, &param.name.name);
            self.assignment_declaration_depths
                .insert(temp_id, (self.assignment_controls.len(), self.branch_depth));
            self.arrow_inline_parameters.insert(temp_id);
            if value_parameter && param.qualifier.is_none() {
                self.infer_parameter(&value, temp_id);
            }
            self.symbols[temp_id.0 as usize].qualifier = value.qualifier;
            // An int-literal argument (or one forwarded through another
            // literal-bound parameter) stamps its value on the temp, so
            // literal-required positions inside the body — `ta.*` engine
            // lengths — see through the inlining.
            self.symbols[temp_id.0 as usize].const_int = arg_known_int.map(|(value, _)| value);
            if let Some((_, true)) = arg_known_int {
                self.ints_from_input_defaults.insert(temp_id);
            }
            if arg_through_call {
                self.ints_folded_through_calls.insert(temp_id);
            }
            if let Some(formula) = arg_formula {
                self.ta_int_formulas.insert(temp_id, formula);
            }
            if let Some(value) = fixed_numeric_argument {
                self.ta_float_arguments.insert(temp_id, value);
            }
            // A calculated number reaches fixed `ta.*` arguments in the body.
            // As for forwarded floats, only a `const`, `simple` or unqualified
            // parameter may carry it into a float argument; ints follow
            // `const_int`, which ignores the qualifier.
            // The stamp follows the parameter's int-to-float widening, so a
            // float parameter folds float arithmetic as the VM runs it.
            if let Some(mut known) = arg_known_number {
                if value.ty == Type::Float {
                    if let InputValue::Int(int) = known.value {
                        known.value = InputValue::Float(int as f64);
                    }
                }
                known.float_ok &= matches!(
                    param.qualifier,
                    None | Some(ast::ParamQualifier::Const | ast::ParamQualifier::Simple)
                );
                self.known_numbers.insert(temp_id, known);
            }
            // Preserve typed constant values across parameter binding too;
            // request selectors and const metadata must see the same value
            // through a helper as they do through an ordinary alias.
            let persistent_argument = matches!(&value.kind, HirExprKind::ReadVar { symbol, .. }
                if self.symbols[symbol.0 as usize].persistent);
            if !persistent_argument {
                if const_text && value.qualifier != Qualifier::Const {
                    self.widened_const_texts.insert(temp_id);
                }
                if self.const_accessor_expr_is_stable(&value) {
                    self.const_accessor_stable_symbols.insert(temp_id);
                }
                self.keep_const_input_value(temp_id, &value);
                if self.user_function_values != functions_before
                    && self.const_input_values.contains_key(&temp_id)
                {
                    self.consts_from_user_functions.insert(temp_id);
                }
                if let Some(transparency) = self.const_color_transparency(&value) {
                    self.const_color_transparencies
                        .insert(temp_id, transparency);
                }
                let origin = self.active_origin(&value);
                if let Some(request) = self.request_input_expr_origin(&value, &origin) {
                    self.request_input_expr_origins.insert(temp_id, request);
                }
                self.record_active_origin(temp_id, origin, source_closed_active_origin);
            }
            // A request may reevaluate a supported numeric or boolean
            // expression in its secondary context. Keep the original rather
            // than treating the chart-bar temporary as an HTF price value.
            // Unsupported or persistent origins still fail normal lowering.
            if matches!(value.ty, Type::Bool | Type::Int | Type::Float) {
                self.htf_expr_origins.insert(temp_id, value.clone());
            }
            if let Some(origin) = arg_ta_input {
                self.ta_int_inputs.insert(temp_id, origin);
            }
            if let Some(series) = current_feed_symbol {
                self.current_feed_symbols.insert(temp_id, series);
            }
            if current_chart_timeframe {
                self.current_chart_timeframes.insert(temp_id);
            }
            if let Some(origin) = input_origin {
                self.input_origins.insert(temp_id, origin);
            }
            // Preserve dependency and source proof before the parameter body.
            self.temporal_binding(temp_id, &value);
            self.rendering_inline.attach(
                rendering_inline_provenance::Anchor::Assignment(temp_id, param.span),
                &value,
                rendering_value,
            );
            self.pending_stmts.push(HirStmt::Assign {
                symbol: temp_id,
                value,
                init: false,
                span: param.span,
            });
            bindings.push((param.name.name.clone(), temp_id));
        }
        if !ok {
            for (_, id) in bindings {
                self.inference.get_mut().close(id);
            }
            return self.error_expr(span);
        }

        // Analyze the body in the definition's scope, with a fresh scope binding
        // the parameters. The body's last statement supplies the return value;
        // its leading statements run for effect (pushed into the pending block
        // ahead of the value). Arguments were already evaluated above, in the
        // caller's scope and namespace.
        let caller_scopes = self.enter_definition_scope(def.span, span, lib);
        let body_names = self.names_found();
        // A parameter named `_` is bound but, like a variable, never enters
        // the scope.
        for (name, id) in &bindings {
            if name != DISCARD_NAME {
                self.scopes.last_mut().unwrap().insert(name.clone(), *id);
            }
            self.function_parameters.insert(*id);
        }
        self.call_stack.push(frame);
        if self.analyzed_functions.insert(def.span) {
            let scan = self.scan_body_writes(&def.body);
            self.persistent_write_plan.include_function(scan);
        }
        let (held, noted) = (self.held_requests.len(), self.earlier_changes.len());
        // A function body's trailing statement may be a tuple expression
        // (`... => [hi, lo]`); the caller decides whether the tuple is usable
        // (a destructure accepts it, a scalar context rejects it below).
        let result = if (discard_result
            && self.block_has_statement_tail(&def.body)
            && (Self::block_has_loop_tail(&def.body) || !Self::block_has_tuple_tail(&def.body)))
            || matches!(def.body.last(), Some(ast::Stmt::Once(_)))
        {
            // A helper called as a statement may end in a statement that has
            // no value (see `block_has_statement_tail`). Its effects still run
            // in the function's local scope. Once is always effect-only,
            // including in value contexts, where its Void result will be
            // rejected by the caller.
            let mut tails = Vec::new();
            Self::branch_tails(&def.body, &mut tails);
            Self::loop_tails(&def.body, &mut tails);
            let outer = std::mem::replace(&mut self.discarded_tails, tails);
            // Where this call ends a branch, the other branches can still type
            // an `na` that it returns.
            let deferred = std::mem::take(&mut self.defer_tuple_na);
            let block = self.analyze_block(&def.body, Qualifier::Const, false);
            self.discarded_tails = outer;
            let mut returned = self.check_discarded_branches(&def.body);
            if let Some(DiscardedTuple::Elements(types)) = &returned {
                if !deferred && types.contains(&None) {
                    self.analyze_na_literal(span, None);
                    returned = Some(DiscardedTuple::Failed);
                }
            }
            self.statement_body_tuple = returned;
            Some((
                block,
                HirExpr {
                    kind: HirExprKind::ConstNa,
                    ty: Type::Void,
                    qualifier: Qualifier::Const,
                    span,
                },
            ))
        } else {
            self.allow_tuple_expr = true;
            // Nothing reads the result of a call written as a statement, so a
            // bare `na` that no other branch gives a type may have any type.
            let unread = discard_result.then_some(&Type::Float);
            self.analyze_value_block(&def.body, def.span, unread)
        };
        if imported {
            self.check_exported_globals(def, body_names, span);
        }
        self.call_stack.pop();
        self.leave_definition_scope(caller_scopes);
        for (_, id) in &bindings {
            self.inference.get_mut().close(*id);
            self.function_parameters.remove(id);
        }

        let Some((block, value)) = result else {
            return self.error_expr(span);
        };
        self.keep_left_behind(held, noted, &block, Some(&value));
        // The body statements run before the enclosing statement, after the
        // argument-temp stores already pushed above.
        self.pending_stmts.extend(block);
        self.rendering_inline
            .call(&value, bindings.iter().map(|(_, id)| *id).collect());
        value
    }

    /// Check an export at a `call` through an import. The library can still
    /// call the same function itself, for example in code that only its own
    /// chart runs. Run this in the library's global scope, before restoring
    /// the caller. A bare mutation in the library's demonstration code does
    /// not run when the library is imported.
    fn check_exported_globals(
        &mut self,
        def: &ast::FuncDef,
        since: request_names::NameMark,
        call: Span,
    ) {
        if !def.exported {
            return;
        }
        match self.export_dependency_since(since, def.span) {
            None => {}
            Some(request_names::ExportDependency::Input(span)) => {
                self.diagnostics
                    .push(export_input_error(def, span).with_label(call, "called here"));
            }
            Some(request_names::ExportDependency::Object(id)) => {
                let object = &self.symbols[id.0 as usize];
                self.diagnostics.push(
                    Diagnostic::error(
                        codes::E0243,
                        format!(
                            "library export `{}` cannot depend on global object `{}`",
                            def.name.name, object.name
                        ),
                    )
                    .with_label(call, "called here")
                    .with_label(def.name.span, "exported here")
                    .with_label(object.decl_span, "global object declared here")
                    .with_note("pass the object as a parameter or create it inside the function"),
                );
            }
        }
    }

    /// Enter a definition's scope at one of its call sites, so its body or a
    /// default resolves names where the function was written rather than
    /// where it is called. This records the function's boundary and pushes an
    /// empty scope for its parameters; [`Self::lookup_variable`] then skips
    /// every caller scope below the boundary and continues in the global
    /// scope. A local definition was written at the top level of the caller's
    /// namespace, so that is the caller's global scope. A library definition
    /// (`lib`) swaps the stack to `[library globals]` and pushes its unit on
    /// `lib_ctx`, so its variables, calls and imports resolve in the library,
    /// never the importer. Pair with [`Self::leave_definition_scope`].
    fn enter_definition_scope(
        &mut self,
        definition: Span,
        call: Span,
        lib: Option<(usize, HashMap<String, SymbolId>)>,
    ) -> CallerScopes {
        let saved = lib.map(|(unit, globals)| {
            self.lib_ctx.push(LibFrame { unit });
            std::mem::replace(&mut self.scopes, vec![globals])
        });
        // The boundary indexes the stack the definition sees: after a
        // namespace swap, before its parameter scope.
        self.function_scope_bases.push(FunctionBoundary {
            base: self.scopes.len(),
            definition,
            call,
            history_guard: if self.in_conditional_branch() || self.ternary_branch_depth > 0 {
                Some(FunctionHistoryGuard::Branch)
            } else if self.conditional_stateful_context
                == Some(ConditionalStatefulContext::LazyBoolean)
            {
                Some(FunctionHistoryGuard::LazyBoolean)
            } else {
                None
            },
            warned_history: false,
        });
        self.scopes.push(HashMap::new());
        CallerScopes(saved)
    }

    pub(crate) fn site(&self, place: Span) -> Site {
        let calls = self.function_scope_bases.iter().map(|inlined| inlined.call);
        calls.chain([place]).collect()
    }

    /// Undo [`Self::enter_definition_scope`], restoring the caller's scopes
    /// and namespace.
    fn leave_definition_scope(&mut self, caller: CallerScopes) {
        self.scopes.pop();
        self.function_scope_bases.pop();
        if let Some(saved) = caller.0 {
            self.scopes = saved;
            self.lib_ctx.pop();
        }
    }

    /// Whether a helper called as a statement runs its body as statements:
    /// its tail is a loop (nothing uses its value, so its body needs none),
    /// a `once` structure, a declaration of `_`, a call to a void runtime
    /// effect (`log.*`, `alert`, `runtime.error`, `strategy.*` orders) or to
    /// `max_bars_back`, a call to a user function, method or library function,
    /// or an `if`/`switch` with such a tail. A helper called as a statement may
    /// return void; its effects still run in the function's local scope. A helper's result is discarded
    /// here, so a called helper is analyzed as a statement call too and
    /// decides its own tail when it is expanded: the check never follows
    /// another helper, and its cost is the size of this body's tail.
    fn block_has_statement_tail(&self, stmts: &[ast::Stmt]) -> bool {
        match stmts.last() {
            Some(
                ast::Stmt::For(_) | ast::Stmt::ForIn(_) | ast::Stmt::While(_) | ast::Stmt::Once(_),
            ) => true,
            // A declaration of `_` discards its value.
            Some(ast::Stmt::Assign { name, .. }) if name.name == DISCARD_NAME => true,
            Some(ast::Stmt::Expr {
                expr: ast::Expr::MethodCall { .. },
                ..
            }) => true,
            Some(ast::Stmt::Expr {
                expr: ast::Expr::Call {
                    callee, generic, ..
                },
                ..
            }) => self
                .builtin_function(&callee.name, *generic)
                .is_none_or(|func| {
                    matches!(
                        func.kind,
                        BuiltinFunctionKind::MaxBarsBack
                            | BuiltinFunctionKind::Log(_)
                            | BuiltinFunctionKind::Alert
                            | BuiltinFunctionKind::RuntimeErrorFn
                            | BuiltinFunctionKind::Order(_)
                    )
                }),
            Some(ast::Stmt::If(branch)) => {
                self.block_has_statement_tail(&branch.then_branch)
                    || branch
                        .else_branch
                        .as_deref()
                        .is_some_and(|stmts| self.block_has_statement_tail(stmts))
            }
            Some(ast::Stmt::Switch(switch)) => switch
                .arms
                .iter()
                .any(|arm| self.block_has_statement_tail(&arm.body)),
            _ => false,
        }
    }

    /// Whether a body can end in a loop, whose value a statement call drops.
    fn block_has_loop_tail(stmts: &[ast::Stmt]) -> bool {
        match stmts.last() {
            Some(ast::Stmt::For(_) | ast::Stmt::ForIn(_) | ast::Stmt::While(_)) => true,
            Some(ast::Stmt::If(branch)) => {
                Self::block_has_loop_tail(&branch.then_branch)
                    || branch
                        .else_branch
                        .as_deref()
                        .is_some_and(Self::block_has_loop_tail)
            }
            Some(ast::Stmt::Switch(switch)) => switch
                .arms
                .iter()
                .any(|arm| Self::block_has_loop_tail(&arm.body)),
            _ => false,
        }
    }

    /// Whether a body can end in a tuple literal. A helper called as a
    /// statement analyzes such a body for its value, which compares the
    /// branches on the way, unless another branch ends in a loop.
    fn block_has_tuple_tail(stmts: &[ast::Stmt]) -> bool {
        match stmts.last() {
            Some(ast::Stmt::Expr {
                expr: ast::Expr::Tuple { .. },
                ..
            }) => true,
            Some(ast::Stmt::If(branch)) => {
                Self::block_has_tuple_tail(&branch.then_branch)
                    || branch
                        .else_branch
                        .as_deref()
                        .is_some_and(Self::block_has_tuple_tail)
            }
            Some(ast::Stmt::Switch(switch)) => switch
                .arms
                .iter()
                .any(|arm| Self::block_has_tuple_tail(&arm.body)),
            _ => false,
        }
    }

    /// The branches of a helper's last `if` or `switch` supply its result, so
    /// they have to agree on it even when the helper is called as a statement.
    /// Beside a branch that ends in a tuple, each branch that ends in an
    /// expression or an assignment must end in a tuple of the same size, with
    /// elements of matching types. The branches of `body` have just been
    /// analyzed one by one, as statements; this compares what they returned. A
    /// branch that ends in a loop is left out, and so is a missing `else`. A
    /// branch that ends in a tuple declaration is not compared either, but it can
    /// give an `na` element its type.
    ///
    /// Returns what the body ends in, or `None` when that is no tuple.
    fn check_discarded_branches(&mut self, body: &[ast::Stmt]) -> Option<DiscardedTuple> {
        let mut tails = Vec::new();
        Self::branch_tails(body, &mut tails);
        let returned: Vec<_> = tails
            .iter()
            .map(|tail| self.discarded_tuples.get(tail).cloned())
            .collect();
        if returned.contains(&Some(DiscardedTuple::Failed)) {
            return Some(DiscardedTuple::Failed);
        }
        let (declared, compared): (Vec<_>, Vec<_>) = tails
            .into_iter()
            .zip(returned)
            .partition(|(_, tuple)| matches!(tuple, Some(DiscardedTuple::Declared(_))));
        let mut declared = declared.into_iter().filter_map(|(_, tuple)| tuple);
        let Some(mut types) = compared.iter().find_map(|(_, tuple)| match tuple {
            Some(DiscardedTuple::Elements(types)) => Some(types.clone()),
            _ => None,
        }) else {
            return declared.next();
        };
        let conditional = compared.len() > 1;
        let first = compared[0].0;
        for (tail, tuple) in compared {
            let (code, message, label) = match tuple {
                Some(DiscardedTuple::Elements(elements)) if elements.len() == types.len() => {
                    if Self::join_element_types(&mut types, elements) {
                        continue;
                    }
                    (
                        codes::E0207,
                        "conditional tuple components have mismatched types",
                        "corresponding components must have compatible types",
                    )
                }
                Some(_) => (
                    codes::E0225,
                    "conditional branches return tuples of different sizes",
                    "every branch must return the same number of values",
                ),
                None => (
                    codes::E0225,
                    "conditional branches must all return tuples of the same size",
                    "this branch does not return a tuple",
                ),
            };
            self.error(code, message, tail, label);
            return Some(DiscardedTuple::Failed);
        }
        for tuple in declared {
            match tuple {
                DiscardedTuple::Declared(other) if other.len() == types.len() => {
                    for (ty, other) in types.iter_mut().zip(other) {
                        // An `na` is no `bool`.
                        if ty.is_none() && other != Type::Bool {
                            *ty = Some(other);
                        }
                    }
                }
                _ => {}
            }
        }
        if conditional && types.contains(&None) {
            self.error(
                codes::E0220,
                "conditional tuple component has no type; every branch is `na`",
                first,
                "give at least one branch a typed value",
            );
            return Some(DiscardedTuple::Failed);
        }
        Some(DiscardedTuple::Elements(types))
    }

    /// Join the element types of one more branch into `types`, by the rule for
    /// a tuple that is read: equal types and int with float agree, and an `na`
    /// takes the type of the other branches, but not `bool`. False when two
    /// elements do not agree.
    fn join_element_types(types: &mut [Option<Type>], branch: Vec<Option<Type>>) -> bool {
        types.iter_mut().zip(branch).all(|(ty, other)| {
            let joined = match (ty.as_ref(), other) {
                (Some(ty), Some(other)) => Self::unify_two_types(ty, &other),
                (Some(Type::Bool), None) | (None, Some(Type::Bool)) => None,
                (Some(ty), None) => Some(ty.clone()),
                (None, Some(other)) => Some(other),
                (None, None) => return true,
            };
            *ty = joined;
            ty.is_some()
        })
    }

    /// The last expression, assignment or tuple declaration of `stmts`, or of
    /// each branch of the `if` or `switch` that `stmts` ends in.
    fn branch_tails(stmts: &[ast::Stmt], tails: &mut Vec<Span>) {
        match stmts.last() {
            Some(ast::Stmt::Expr { expr, .. }) => tails.push(expr.span()),
            Some(
                ast::Stmt::Assign { span, .. }
                | ast::Stmt::Reassign { span, .. }
                | ast::Stmt::Destructure { span, .. },
            ) => tails.push(*span),
            Some(ast::Stmt::If(branch)) => {
                Self::branch_tails(&branch.then_branch, tails);
                if let Some(otherwise) = &branch.else_branch {
                    Self::branch_tails(otherwise, tails);
                }
            }
            Some(ast::Stmt::Switch(switch)) => {
                for arm in &switch.arms {
                    Self::branch_tails(&arm.body, tails);
                }
            }
            _ => {}
        }
    }

    /// The same for each loop that `stmts`, or a branch of it, ends in.
    fn loop_tails(stmts: &[ast::Stmt], tails: &mut Vec<Span>) {
        match stmts.last() {
            Some(ast::Stmt::For(looped)) => Self::loop_body_tails(&looped.body, tails),
            Some(ast::Stmt::ForIn(looped)) => Self::loop_body_tails(&looped.body, tails),
            Some(ast::Stmt::While(looped)) => Self::loop_body_tails(&looped.body, tails),
            Some(ast::Stmt::If(branch)) => {
                Self::loop_tails(&branch.then_branch, tails);
                if let Some(otherwise) = &branch.else_branch {
                    Self::loop_tails(otherwise, tails);
                }
            }
            Some(ast::Stmt::Switch(switch)) => {
                for arm in &switch.arms {
                    Self::loop_tails(&arm.body, tails);
                }
            }
            _ => {}
        }
    }

    fn loop_body_tails(body: &[ast::Stmt], tails: &mut Vec<Span>) {
        Self::branch_tails(body, tails);
        Self::loop_tails(body, tails);
    }
}

impl<'r> Analyzer<'r> {
    /// `str.tostring(enum)`: the member's title, which is its source
    /// `= "title"` or else its name. Enums are member indices at run time, so
    /// the call selects among the titles, evaluating the value once; a const
    /// member folds to its title, and an `na` value gives "NaN".
    fn enum_member_title(&mut self, value: HirExpr, name: &str, span: Span) -> HirExpr {
        let members = self.enum_members(name).iter();
        let titles: Vec<Text> = members.map(|member| member.shown().clone()).collect();
        let text = |text: Text| HirExpr {
            kind: HirExprKind::ConstString(text),
            ty: Type::String,
            qualifier: Qualifier::Const,
            span,
        };
        // A member known at compile time, directly or through a const alias,
        // folds to its title.
        let repeated = self.loop_changes_value(&value);
        if !repeated && !self.temporal_dependencies(&value) {
            if let Ok(ConstValue::Enum { index, .. }) = self.fold_const(&value) {
                if let Some(title) = titles.get(index as usize) {
                    self.copy_const_text(title.as_str().len(), span);
                    return text(title.clone());
                }
            }
        }
        let ty = value.ty.clone();
        let qualifier = if repeated {
            Qualifier::Series
        } else {
            value.qualifier
        };
        let choices = titles
            .iter()
            .map(|title| ENUM_CHOICE_BYTES + title.as_str().len());
        if !self.copy_enum_choices(choices.sum(), span) {
            // The script is refused, so only the type still counts.
            return HirExpr {
                qualifier,
                ..text("".into())
            };
        }
        let slot = self.allocate_synthetic_slot(ty.clone(), value.span);
        self.temporal_binding(SymbolId(slot.0), &value);
        // A balanced selection on the member index: its depth grows with
        // log2 of the member count, so a large enum cannot nest the
        // expression deep enough to exhaust the stack. An `na` value fails
        // every comparison and reaches a leaf's "NaN".
        let read = HirExpr {
            kind: HirExprKind::ReadVar {
                symbol: SymbolId(slot.0),
                offset: 0,
            },
            ty: ty.clone(),
            qualifier,
            span,
        };
        let compare = |op: BinOp, index: usize| HirExpr {
            kind: HirExprKind::Binary {
                op,
                lhs: Box::new(read.clone()),
                rhs: Box::new(HirExpr {
                    kind: HirExprKind::ConstInt(index as i64),
                    ty: ty.clone(),
                    qualifier: Qualifier::Const,
                    span,
                }),
            },
            ty: Type::Bool,
            qualifier,
            span,
        };
        let choose = |cond: HirExpr, then_e: HirExpr, else_e: HirExpr| HirExpr {
            kind: HirExprKind::Ternary {
                cond: Box::new(cond),
                then_e: Box::new(then_e),
                else_e: Box::new(else_e),
            },
            ty: Type::String,
            qualifier,
            span,
        };
        fn select(
            lo: usize,
            hi: usize,
            titles: &[Text],
            text: &dyn Fn(Text) -> HirExpr,
            compare: &dyn Fn(BinOp, usize) -> HirExpr,
            choose: &dyn Fn(HirExpr, HirExpr, HirExpr) -> HirExpr,
        ) -> HirExpr {
            match hi - lo {
                0 => text("NaN".into()),
                1 => choose(
                    compare(BinOp::Eq, lo),
                    text(titles[lo].clone()),
                    text("NaN".into()),
                ),
                width => {
                    let mid = lo + width / 2;
                    choose(
                        compare(BinOp::Lt, mid),
                        select(lo, mid, titles, text, compare, choose),
                        select(mid, hi, titles, text, compare, choose),
                    )
                }
            }
        }
        let result = select(0, titles.len(), &titles, &text, &compare, &choose);
        HirExpr {
            kind: HirExprKind::EvalSequence {
                bindings: vec![(slot, value)],
                result: Box::new(result),
            },
            ty: Type::String,
            qualifier,
            span,
        }
    }
}

/// A built-in call over ints that [`Analyzer::ast_known_int`] folds.
enum KnownIntCall<'e> {
    /// `math.max` (`max`) or `math.min` of two or more values.
    Extreme { max: bool, args: &'e [ast::CallArg] },
    /// `nz` of a value, with the replacement when one is written.
    Nz {
        value: &'e ast::Expr,
        replacement: Option<&'e ast::Expr>,
    },
}

/// The three `timestamp` overloads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TimestampForm {
    /// `timestamp(year, month, day, hour, minute, second)`, in the exchange timezone.
    Exchange,
    /// `timestamp(timezone, year, month, day, hour, minute, second)`.
    Timezone,
    /// `timestamp(dateString)` returns a const int for constant text and a series int otherwise.
    DateString,
}

impl TimestampForm {
    fn param_names(self) -> &'static [&'static str] {
        match self {
            TimestampForm::Exchange => &TIMESTAMP_UTC_PARAM_NAMES,
            TimestampForm::Timezone => &TIMESTAMP_TZ_PARAM_NAMES,
            TimestampForm::DateString => &TIMESTAMP_DATE_STRING_PARAM_NAMES,
        }
    }
}

impl<'r> Analyzer<'r> {
    /// A type-cast builtin: the scalar casts
    /// `int`/`float`/`bool`/`string`/`color` and the drawing casts
    /// `line`/`label`/`box`/`table`/`linefill`. Each takes exactly one argument
    /// (`E0204` otherwise), positionally or by its name `x`.
    ///
    /// - `int(x)`   — `x` is numeric or `na`; truncates a float toward zero.
    /// - `float(x)` — `x` is numeric or `na`; widens an int.
    /// - `bool(x)`  — `x` is numeric/bool or `na`; `na`/`0`/`false` → `false`.
    /// - `string(x)` — preserves a string operand, takes literal `na` to
    ///   empty text and formats numeric and Boolean values.
    /// - `color(x)` — `x` is a color or `na`; identity.
    /// - `line(x)`/… — `x` is `na` or the matching drawing object; a
    ///   compile-time-checked identity (returns `x` retyped; no runtime op).
    pub(crate) fn analyze_cast_call(
        &mut self,
        name: &str,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        let Some(bound) = self.bind_positional(name, &["x"], args, span) else {
            for a in args {
                let _ = self.analyze_expr(&a.value);
            }
            return self.error_expr(span);
        };
        if bound.len() != 1 {
            self.error(
                codes::E0204,
                format!("`{name}` expects 1 argument, found {}", bound.len()),
                span,
                "a type cast takes exactly one value",
            );
            for a in &bound {
                let _ = self.analyze_expr(a);
            }
            return self.error_expr(span);
        }
        let arg = &bound[0];

        // Drawing casts: `na` or a matching drawing object passes through; a
        // wrong type is `E0205`. The cast is an identity — return the analyzed
        // argument retyped to the target object type (or, for `na`, adopt it).
        if let Some(kind) = DrawKind::from_cast_name(name) {
            let type_name = kind.type_name();
            let target = Type::Object(type_name.to_string());
            let expected = target.clone();
            let mut h = self.analyze_expr_expecting(arg, Some(&expected));
            if matches!(h.kind, HirExprKind::ConstNa) || h.ty.is_error() {
                // `na` (or an already-errored operand): adopt the target type.
                h.ty = target;
                return h;
            }
            if h.ty != target {
                self.error(
                    codes::E0205,
                    format!(
                        "`{name}` expects `{type_name}` or `na`, found {}",
                        h.ty.describe()
                    ),
                    arg.span(),
                    format!("cannot cast this to `{type_name}`"),
                );
                return self.error_expr(span);
            }
            return h;
        }

        // The literal missing operand has the constant string-cast value "".
        if name == "string" {
            let h = self.analyze_expr_expecting(arg, Some(&Type::Float));
            if h.ty.is_error() {
                return self.error_expr(span);
            }
            if !matches!(h.ty, Type::Int | Type::Float | Type::Bool | Type::String) {
                self.error(
                    codes::E0205,
                    format!("`string` expects a scalar value, found {}", h.ty.describe()),
                    arg.span(),
                    "string() casts int/float/bool/string (or na)",
                );
                return self.error_expr(span);
            }
            let qualifier = h.qualifier;
            if matches!(h.kind, HirExprKind::ConstNa) {
                return HirExpr {
                    kind: HirExprKind::ConstString("".into()),
                    ty: Type::String,
                    qualifier,
                    span,
                };
            }
            // The string overloads preserve the value and qualifier. Keep
            // the operand so constant metadata can still fold it and an
            // unavailable string does not become the formatted text "NaN".
            if h.ty == Type::String {
                return HirExpr { span, ..h };
            }
            return HirExpr {
                kind: HirExprKind::CallPure {
                    func: PureFunc::StrTostring,
                    args: vec![h],
                },
                ty: Type::String,
                qualifier,
                span,
            };
        }

        // Scalar casts: validate the input type, then emit a `CallPure`. The
        // `na_hint` types a bare `na` operand: `int`/`float` widen it to float
        // (na is uninferable between int/float on its own), `bool` to bool,
        // `color` to color — so `int(na)`/`bool(na)`/`color(na)` are all
        // well-typed rather than `E0220`.
        let (pure, out_ty, accepts, na_hint): (PureFunc, Type, &[Type], Type) = match name {
            "int" => (
                PureFunc::CastInt,
                Type::Int,
                &[Type::Int, Type::Float],
                Type::Float,
            ),
            "float" => (
                PureFunc::CastFloat,
                Type::Float,
                &[Type::Int, Type::Float],
                Type::Float,
            ),
            "bool" => (
                PureFunc::CastBool,
                Type::Bool,
                &[Type::Int, Type::Float, Type::Bool],
                // Explicit bool(na) converts a missing numeric value to false.
                Type::Float,
            ),
            "color" => (
                PureFunc::CastColor,
                Type::Color,
                &[Type::Color],
                Type::Color,
            ),
            _ => unreachable!("is_cast_name gate"),
        };
        let h = self.analyze_expr_expecting(arg, Some(&na_hint));
        if !h.ty.is_error() && !accepts.contains(&h.ty) {
            let list = accepts
                .iter()
                .map(Type::describe)
                .collect::<Vec<_>>()
                .join("/");
            self.error(
                codes::E0205,
                format!("`{name}` expects {list} (or na), found {}", h.ty.describe()),
                arg.span(),
                format!("cannot cast this to `{}`", out_ty.describe()),
            );
            return self.error_expr(span);
        }
        let qualifier = h.qualifier;
        HirExpr {
            kind: HirExprKind::CallPure {
                func: pure,
                args: vec![h],
            },
            ty: out_ty,
            qualifier,
            span,
        }
    }

    /// A pure builtin call (`math.*`, `na`, `nz`): check arity against the
    /// table (including small variadics), check each argument against its
    /// parameter's type rule, then apply the function's result rule —
    /// inserting `IntToFloat` coercions and materializing optional-argument
    /// defaults so the emitted [`HirExprKind::CallPure`] is fully explicit.
    pub(crate) fn analyze_pure_call(
        &mut self,
        func: &BuiltinFunction,
        pure: PureFunc,
        args: &[ast::CallArg],
        span: Span,
    ) -> HirExpr {
        // The `strategy.*` trade accessors and conversions read broker state and
        // require a `strategy()` declaration (E0241), like the `strategy.*` series getters.
        if pure.is_strategy() && self.strategy.is_none() {
            self.error(
                codes::E0241,
                format!("`{}` requires a `strategy(...)` declaration", func.name),
                span,
                "add a `strategy(\"...\")` declaration to read strategy state",
            );
            return self.error_expr(span);
        }
        // A `ticker.kagi` call with three arguments, or one naming `param` or
        // `style`, selects the style-bearing overload, which renames `reversal`
        // to `param` and adds a `style` parameter. Select the signature before binding;
        // treating these names as aliases would incorrectly accept `param`
        // without a style or `reversal` with one.
        let kagi_style_signature;
        let func = if pure == PureFunc::StructuredTicker(TickerFunc::Kagi)
            && (args.len() >= 3
                || args.iter().any(|arg| {
                    arg.name
                        .as_ref()
                        .is_some_and(|name| matches!(name.name.as_str(), "param" | "style"))
                })) {
            let mut signature = func.clone();
            signature.params[1].name = "param";
            let mut style = signature.params[0].clone();
            style.name = "style";
            signature.params.push(style);
            kagi_style_signature = signature;
            &kagi_style_signature
        } else {
            func
        };
        let param_names: Vec<&str> = func.params.iter().map(|p| p.name).collect();
        // A named argument may bind a later parameter and leave an earlier
        // optional one unbound. The emitted `CallPure` needs a dense argument
        // list, so fill each such interior gap with the parameter's declared
        // default; an optional parameter without one is still `E0204`.
        let gap_defaults: Vec<Option<ast::Expr>> = func
            .params
            .iter()
            .map(|p| gap_default_expr(p, span))
            .collect();
        let gap_refs: Vec<Option<&ast::Expr>> = gap_defaults.iter().map(Option::as_ref).collect();
        // `choices` holds where each operand came from.
        let Some(choices) = self.bind_arg_choices(func.name, &param_names, &gap_refs, args, span)
        else {
            return self.error_expr(span);
        };
        let bound = Self::dense_exprs(args, &gap_refs, &choices);
        let args = bound.as_slice();
        // Arity (E0204): variadic functions repeat their last parameter up
        // to `variadic_max` total arguments.
        let required = func.params.iter().filter(|p| p.required).count();
        let max = func.variadic_max.unwrap_or(func.params.len());
        if args.len() < required || args.len() > max {
            let expected = if required == max {
                format!("{required}")
            } else {
                format!("{required} to {max}")
            };
            self.error(
                codes::E0204,
                format!(
                    "`{}` expects {expected} argument(s), found {}",
                    func.name,
                    args.len()
                ),
                span,
                format!("expected {expected} argument(s)"),
            );
            for arg in args {
                let _ = self.analyze_expr(arg);
            }
            return self.error_expr(span);
        }

        // Arguments: analyze with the parameter-driven expected type (for
        // `na` literals) and check each parameter's type rule.
        let mut checked: Vec<HirExpr> = Vec::with_capacity(args.len());
        let mut ok = true;
        for (i, arg) in args.iter().enumerate() {
            let param = &func.params[i.min(func.params.len() - 1)];
            let expected = param.expected_type();
            let hir = self.analyze_expr_expecting(arg, Some(&expected));
            let found = self.limited_qualifier(&hir, param.max_qualifier);
            if param.max_qualifier < Qualifier::Series {
                self.defer_temporal_fixedness_at(&hir, func.name, param.name, arg.span());
            }
            if hir.ty.is_error() {
                ok = false;
                checked.push(hir);
                continue;
            }
            // `str.tostring` also writes arrays and matrices: of
            // int/float/bool/string without a format, of int/float with one.
            let collection_of = |ty: &Type, elems: &[Type]| match ty {
                Type::Array(elem) | Type::Matrix(elem) => elems.contains(elem.as_ref()),
                _ => false,
            };
            let type_ok = if param.ty.is_ticker_option()
                && matches!(choices.get(i), Some(binder::Choice::Default(_)))
            {
                // Only the binder can emit the empty interior slot in a ticker
                // id. Even a literal "" is invalid as an explicit selector.
                true
            } else if pure == PureFunc::StrTostring && args.len() == 2 && i == 0 {
                // The formatted overload accepts numeric values only.
                is_numeric(&hir.ty) || collection_of(&hir.ty, &[Type::Int, Type::Float])
            } else {
                match param.type_rule {
                    ParamTypeRule::Declared => {
                        hir.ty == param.ty || (param.ty == Type::Float && hir.ty == Type::Int)
                    }
                    ParamTypeRule::Numeric => is_numeric(&hir.ty),
                    ParamTypeRule::NumericOrBool => is_numeric(&hir.ty) || hir.ty == Type::Bool,
                    ParamTypeRule::NumericOrColor => is_numeric(&hir.ty) || hir.ty == Type::Color,
                    ParamTypeRule::AnyValue => hir.ty != Type::Void,
                    ParamTypeRule::NonBooleanValue => {
                        !matches!(hir.ty, Type::Void | Type::Bool | Type::Plot | Type::Hline)
                            && !hir.ty.is_text_format()
                            && !hir.ty.is_ticker_option()
                            && !hir.ty.is_merge_mode()
                    }
                    ParamTypeRule::StringOnly => {
                        // Keep str.length on built-in option names for compatibility.
                        hir.ty == Type::String
                            || (pure == PureFunc::StrLength
                                && (hir.ty.is_ticker_option() || hir.ty.is_merge_mode()))
                    }
                    ParamTypeRule::Stringable if pure == PureFunc::StrFormat => {
                        format_substitution(&hir.ty)
                    }
                    ParamTypeRule::Stringable => {
                        is_numeric(&hir.ty)
                            || matches!(hir.ty, Type::Bool | Type::String)
                            || (pure == PureFunc::StrTostring
                                && args.len() == 1
                                && (matches!(hir.ty, Type::Enum(_))
                                    || collection_of(
                                        &hir.ty,
                                        &[Type::Int, Type::Float, Type::Bool, Type::String],
                                    )))
                    }
                }
            };
            let type_ok = match pure {
                // A style is never `na`.
                PureFunc::Na if hir.ty.is_output_style() => false,
                // Keep str.length on built-in style names for compatibility.
                PureFunc::StrLength if hir.ty.is_output_style() => true,
                _ => type_ok,
            };
            if !type_ok {
                let expected_desc = if pure == PureFunc::StrTostring && args.len() == 2 && i == 0 {
                    "int or float, or an array or matrix of them".to_string()
                } else {
                    match param.type_rule {
                        ParamTypeRule::Declared => param.ty.describe(),
                        other => other.describe().to_string(),
                    }
                };
                // Fixed-type violations are the ordinary argument-type
                // error; a void argument to an any-typed parameter has no
                // fixed expected type, so it gets the pure-builtin code.
                let (code, label) = if param.type_rule == ParamTypeRule::AnyValue {
                    (codes::E0221, "effect calls produce no value".to_string())
                } else {
                    (codes::E0205, format!("expected {expected_desc}"))
                };
                self.error(
                    code,
                    format!(
                        "`{}` argument `{}` must be {expected_desc}, found {}",
                        func.name,
                        param.name,
                        hir.ty.describe()
                    ),
                    arg.span(),
                    label,
                );
                ok = false;
            }
            if found > param.max_qualifier {
                self.error(
                    codes::E0206,
                    format!(
                        "`{}` argument `{}` must be {} or weaker, found {}",
                        func.name,
                        param.name,
                        param.max_qualifier.describe(),
                        found.describe()
                    ),
                    arg.span(),
                    format!("expected a {} value", param.max_qualifier.describe()),
                );
                ok = false;
            }
            checked.push(hir);
        }
        if !ok {
            return self.error_expr(span);
        }
        if pure == PureFunc::StrTostring && checked.len() == 1 {
            if let Type::Enum(name) = checked[0].ty.clone() {
                return self.enum_member_title(checked.remove(0), &name, span);
            }
        }

        // math.round precision: a statically-known precision outside
        // A statically known precision outside the `[0, 100]` range is a compile
        // error, not a clamp: a literal (or const-folded) precision is rejected
        // at compile time (E0248); only a genuinely runtime-computed precision
        // reaches the clamp in `pinewasm_num::clamp_precision`.
        //
        // Both halves of the guard are load-bearing. `ast_const_int` folds
        // literals, parentheses, int arithmetic, and inlined const parameters.
        // It also folds `math.max`, `math.min` and `nz`, for `ta.*` lengths;
        // a precision written with one of those still reaches the clamp. The
        // `Const` qualifier then excludes a value that is
        // merely *foldable* without being fixed at compile time: `analyze_declare`
        // stamps an `input.int(...)` default into `Symbol::const_int` (so a
        // `ta.*` length can bake it), but the host can override that input, so
        // its default must reach the runtime clamp rather than be rejected here.
        // Without the qualifier test, `p = input.int(-1)` would error while the
        // equivalent inline `input.int(-1)` would not.
        if pure == PureFunc::MathRound
            && args.len() >= 2
            && checked[1].qualifier == Qualifier::Const
        {
            if let Some(p) = self
                .ast_const_int(args[1])
                .filter(|_| !self.ast_folds_through_call(args[1]))
            {
                if !(0..=100).contains(&p) {
                    self.error(
                        codes::E0248,
                        format!(
                            "Invalid value \"{p}\" for \"{}\" parameter of the \"{}()\" function. It must be between 0 and 100",
                            func.params[1].name, func.name
                        ),
                        args[1].span(),
                        "precision must be between 0 and 100",
                    );
                    return self.error_expr(span);
                }
            }
        }

        if pure == PureFunc::TimeframeInSeconds {
            if checked
                .first()
                .is_some_and(|arg| !self.check_const_timeframe(func.name, arg))
            {
                return self.error_expr(span);
            }
            // A constant "" is the omitted timeframe, whose default is filled
            // in below. The VM reads any other string that turns out empty
            // the same way.
            if checked
                .first()
                .and_then(|arg| self.const_timeframe(arg))
                .is_some_and(|text| text.trim().is_empty())
            {
                checked.clear();
            }
        }

        // Result rule: decide the result type, coerce int arguments where
        // the rule calls for floats, and materialize omitted defaults.
        let result = func
            .pure_result
            .expect("pure functions declare a result rule");
        let coerce_numeric_args = |analyzer_args: Vec<HirExpr>| -> Vec<HirExpr> {
            analyzer_args
                .into_iter()
                .enumerate()
                .map(|(i, a)| {
                    let param = &func.params[i.min(func.params.len() - 1)];
                    if param.type_rule == ParamTypeRule::Numeric {
                        Self::coerce_int_to_float(a)
                    } else {
                        a
                    }
                })
                .collect()
        };
        let (mut final_args, ty) = match result {
            PureResult::Float => (coerce_numeric_args(checked), Type::Float),
            PureResult::Bool => (checked, Type::Bool),
            PureResult::Int => (checked, Type::Int),
            PureResult::String => (checked, Type::String),
            PureResult::Preserve => {
                let ty = checked[0].ty.clone();
                (checked, ty)
            }
            PureResult::IntIfAllInt => {
                if checked.iter().all(|a| a.ty == Type::Int) {
                    (checked, Type::Int)
                } else {
                    (coerce_numeric_args(checked), Type::Float)
                }
            }
            PureResult::Round => {
                if checked.len() == 1 {
                    // No precision: int result, int input passes through.
                    (checked, Type::Int)
                } else {
                    // With precision: float result; the value is coerced,
                    // the precision stays int.
                    (coerce_numeric_args(checked), Type::Float)
                }
            }
            PureResult::Nz => match self.nz_arguments(func, args, checked, span) {
                Some(pair) => pair,
                None => return self.error_expr(span),
            },
            // color.* constructors: coerce any numeric (int) arguments to
            // float where the parameter is `Numeric` (color.from_gradient's
            // value/bottom/top positions); the color and int parameters pass
            // through unchanged.
            PureResult::Color => (coerce_numeric_args(checked), Type::Color),
        };

        // Materialize omitted optional arguments that declare a default
        // (`math.random`'s float bounds, `str.replace`'s int occurrence),
        // keeping the argument list a plain positional prefix of the
        // parameter list. Optional parameters *without* a default (e.g.
        // `str.substring`'s `end`, `str.repeat`'s `separator`) are left
        // omitted — their absence changes the emitted `argc` and thus the
        // VM's behavior — so the loop stops at the first defaultless param.
        for param in func.params.iter().skip(final_args.len()) {
            if let Some(series) = param.default_series {
                // Context defaults retain the type and qualifier of the
                // same builtin read written out by hand.
                final_args.push(HirExpr {
                    kind: HirExprKind::ReadBuiltin { series, offset: 0 },
                    ty: series.value_type(),
                    qualifier: series.current_read_qualifier(),
                    span,
                });
            } else if let Some(default) = param.default_int {
                final_args.push(HirExpr {
                    kind: HirExprKind::ConstInt(default),
                    ty: Type::Int,
                    qualifier: Qualifier::Const,
                    span,
                });
            } else if let Some(default) = param.default_float {
                final_args.push(HirExpr {
                    kind: HirExprKind::ConstFloat(default),
                    ty: Type::Float,
                    qualifier: Qualifier::Const,
                    span,
                });
            } else {
                break;
            }
        }

        let mut qualifier = final_args
            .iter()
            .fold(Qualifier::Const, |q, a| q.join(a.qualifier));
        if pure == PureFunc::Nz {
            qualifier = qualifier.join(Qualifier::Simple);
        }
        if pure == PureFunc::Na {
            // The numeric form of na() returns at least simple; other argument
            // types return series.
            qualifier = if matches!(
                final_args.first().map(|arg| &arg.ty),
                Some(Type::Int | Type::Float)
            ) {
                qualifier.join(Qualifier::Simple)
            } else {
                Qualifier::Series
            };
        }
        if matches!(
            pure,
            PureFunc::StrTostring
                | PureFunc::StrFormat
                | PureFunc::StrReplaceAll
                | PureFunc::StrMatch
        ) {
            // These string functions return at least simple; the join below
            // applies that minimum.
            qualifier = qualifier.join(Qualifier::Simple);
        }
        if qualifier == Qualifier::Input
            && matches!(
                pure,
                PureFunc::StrContains
                    | PureFunc::StrSubstring
                    | PureFunc::StrReplace
                    | PureFunc::StrLower
                    | PureFunc::StrUpper
                    | PureFunc::StrStartswith
                    | PureFunc::StrEndswith
                    | PureFunc::StrPos
                    | PureFunc::StrLength
            )
        {
            // For these functions, input-qualified arguments give a simple
            // result.
            qualifier = Qualifier::Simple;
        }
        if pure == PureFunc::StructuredTicker(TickerFunc::Kagi) {
            // Both `ticker.kagi` forms return at least simple. The style
            // argument accepts series in both forms; the first two arguments
            // set the result qualifier.
            qualifier = final_args[..2]
                .iter()
                .fold(Qualifier::Simple, |q, a| q.join(a.qualifier));
        } else if matches!(
            pure,
            PureFunc::StructuredTicker(_) | PureFunc::TickerPrefix | PureFunc::TickerSymbol
        ) {
            // `ticker.*`, `syminfo.prefix` and `syminfo.ticker` take string
            // arguments. Const or input arguments still give at least a simple
            // result.
            qualifier = qualifier.join(Qualifier::Simple);
        }
        if matches!(pure, PureFunc::MathRandom | PureFunc::StrFormatTime) || pure.is_strategy() {
            // Random draws and value-returning strategy accessors depend on
            // execution or broker state, so their results are always
            // series-qualified.
            qualifier = qualifier.join(Qualifier::Series);
        }
        if pure == PureFunc::ColorFromGradient {
            // `color.from_gradient` results are always series-qualified, including
            // for an all-literal call. `dynamic_color_calculation`, set below,
            // turns off automatic style color selectors.
            qualifier = Qualifier::Series;
        }
        if pure == PureFunc::ColorFromGradient
            || (matches!(pure, PureFunc::ColorNew | PureFunc::ColorRgb)
                && final_args
                    .iter()
                    .any(|arg| arg.qualifier > Qualifier::Const))
        {
            self.dynamic_color_calculation = true;
        }
        if pure == PureFunc::ColorTFloat && qualifier == Qualifier::Const {
            if final_args
                .first()
                .is_some_and(|color| self.loop_changes_value(color))
            {
                // A later assignment can be visible on the next pass.
                qualifier = Qualifier::Series;
            } else if let Some(transparency) = final_args
                .first()
                .and_then(|color| self.const_color_transparency(color))
            {
                return HirExpr {
                    kind: HirExprKind::ConstFloat(transparency),
                    ty,
                    qualifier,
                    span,
                };
            }
            // The run would give a transparency that is not rounded.
            let refused = final_args.first().is_some_and(|color| {
                self.const_accessor_expr_is_stable(color)
                    && self.report_long_const_string(color, span)
            });
            if refused {
                return self.error_expr(span);
            }
        }
        HirExpr {
            kind: HirExprKind::CallPure {
                func: pure,
                args: final_args,
            },
            ty,
            qualifier,
            span,
        }
    }

    /// Analyze a `timestamp(...)` call, dispatching among the three
    /// overloads by arity and the first argument's type. One string is folded
    /// as the const date-string form. A string followed by numeric fields is
    /// the leading `timezone` form ([`PureFunc::TimestampTz`]); a numeric first
    /// argument selects the exchange timezone ([`PureFunc::TimestampExchange`]).
    ///
    /// All numeric fields must be `series int` (int only); the timezone is a
    /// string. Trailing optional fields default to `0`.
    pub(crate) fn analyze_timestamp_call(&mut self, args: &[ast::CallArg], span: Span) -> HirExpr {
        if args.iter().any(|a| a.name.is_some()) {
            return self.analyze_named_timestamp_call(args, span);
        }
        let values: Vec<&ast::Expr> = args.iter().map(|a| &a.value).collect();
        // Peek at the first argument's type to select the overload.
        let Some(first) = values.first().map(|value| self.analyze_expr(value)) else {
            return self.timestamp_without_fields(span);
        };
        self.timestamp_from_fields(first, &values, None, span)
    }

    /// A `timestamp(...)` call with named arguments. A leading positional
    /// argument fills the overload's first slot, so its type selects between
    /// the field and timezone forms exactly as in a positional call; it is
    /// analyzed once and that analysis is reused. Otherwise the names select
    /// the overload: `dateString` the date-string form, `timezone` the timezone
    /// form, anything else the field form. The arguments are bound to that
    /// overload's parameter names and then checked as a positional call.
    fn analyze_named_timestamp_call(&mut self, args: &[ast::CallArg], span: Span) -> HirExpr {
        let named = |param: &str| {
            args.iter()
                .any(|a| a.name.as_ref().is_some_and(|name| name.name == param))
        };
        let leading = args
            .first()
            .filter(|a| a.name.is_none())
            .map(|a| self.analyze_expr(&a.value));
        let form = if named(TIMESTAMP_DATE_STRING_PARAM_NAMES[0]) {
            TimestampForm::DateString
        } else if named("timezone") || leading.as_ref().is_some_and(|h| h.ty == Type::String) {
            TimestampForm::Timezone
        } else {
            TimestampForm::Exchange
        };
        let param_names = form.param_names();
        // A name may skip the optional clock fields, which default to 0.
        let zero = ast::Expr::Int { value: 0, span };
        let defaults: Vec<Option<&ast::Expr>> = param_names
            .iter()
            .map(|name| matches!(*name, "hour" | "minute" | "second").then_some(&zero))
            .collect();
        let Some(bound) =
            self.bind_positional_with_defaults("timestamp", param_names, &defaults, args, span)
        else {
            for a in args.iter().skip(usize::from(leading.is_some())) {
                let _ = self.analyze_expr(&a.value);
            }
            return self.error_expr(span);
        };
        let first = match leading {
            Some(first) => first,
            None => match bound.first() {
                Some(value) => self.analyze_expr(value),
                None => return self.timestamp_without_fields(span),
            },
        };
        self.timestamp_from_fields(first, &bound, Some(form), span)
    }

    fn timestamp_without_fields(&mut self, span: Span) -> HirExpr {
        self.error(
            codes::E0204,
            "`timestamp` requires at least a year, month, and day",
            span,
            "timestamp(year, month, day) or timestamp(timezone, year, month, day)",
        );
        self.error_expr(span)
    }

    /// The overload dispatch and field checks shared by positional and named
    /// calls. `first` is the analysis of `values[0]`, done once by the caller.
    /// A named call passes the form its names selected, and the arguments are
    /// checked against that form; a positional call passes `None`, and the
    /// first argument's type and the arity select the form.
    fn timestamp_from_fields(
        &mut self,
        first: HirExpr,
        values: &[&ast::Expr],
        form: Option<TimestampForm>,
        span: Span,
    ) -> HirExpr {
        let form = form.unwrap_or(match (first.ty == Type::String, values.len()) {
            (true, 1) => TimestampForm::DateString,
            (true, _) => TimestampForm::Timezone,
            (false, _) => TimestampForm::Exchange,
        });
        // Constant dates can initialize time inputs. Read other strings on
        // the executing bar so that history and input overrides are respected.
        if form == TimestampForm::DateString {
            if first.ty.is_error() {
                return self.error_expr(span);
            }
            if first.ty != Type::String {
                self.error(
                    codes::E0205,
                    format!(
                        "`timestamp` argument `dateString` must be string, found {}",
                        first.ty.describe()
                    ),
                    values[0].span(),
                    "expected a date string",
                );
                return self.error_expr(span);
            }
            if first.qualifier != Qualifier::Const {
                if matches!(first.kind, HirExprKind::Ternary { .. })
                    && Self::literal_date_choices(&first)
                {
                    let mut choice = first;
                    Self::fold_timestamp_choices(&mut choice);
                    choice.qualifier = Qualifier::Series;
                    choice.span = span;
                    return choice;
                }
                let func = if self.is_const_text(&first) {
                    PureFunc::TimestampString
                } else {
                    PureFunc::TimestampSeriesString
                };
                return Self::runtime_date_string(func, first, Qualifier::Series, span);
            }
            let Some(InputValue::String(text)) = self.const_input_value_from_hir(&first) else {
                if self.report_long_const_string(&first, values[0].span()) {
                    return self.error_expr(span);
                }
                // The text is constant, but only the run computes it, as for
                // a call that the compiler does not fold or a missing string.
                // The result keeps the qualifier, like other pure calls. A
                // place that needs the value itself still refuses it.
                return Self::runtime_date_string(
                    PureFunc::TimestampString,
                    first,
                    Qualifier::Const,
                    span,
                );
            };
            self.defer_temporal_fixedness_at(&first, "timestamp", "dateString", values[0].span());
            return match pinewasm_tz::parse_date_string(&text) {
                Some(value) => HirExpr {
                    kind: HirExprKind::ConstInt(value),
                    ty: Type::Int,
                    qualifier: Qualifier::Const,
                    span,
                },
                None => {
                    self.error(
                        codes::E0204,
                        "`timestamp` date string is not a recognized calendar date",
                        values[0].span(),
                        Self::DATE_STRING_FORMS,
                    );
                    self.error_expr(span)
                }
            };
        }
        let tz_overload = form == TimestampForm::Timezone;
        // (variant, field parameter names, required-field count) per overload.
        // The clock fields are optional in both forms.
        let (variant, field_names, required): (PureFunc, &[&str], usize) = if tz_overload {
            (PureFunc::TimestampTz, &TIMESTAMP_TZ_PARAM_NAMES, 4)
        } else {
            (PureFunc::TimestampExchange, &TIMESTAMP_UTC_PARAM_NAMES, 3)
        };
        if values.len() < required || values.len() > field_names.len() {
            self.error(
                codes::E0204,
                format!(
                    "`timestamp` expects {required} to {} argument(s), found {}",
                    field_names.len(),
                    values.len()
                ),
                span,
                format!("expected {required} to {} argument(s)", field_names.len()),
            );
            // `values[0]` was analyzed as `first`.
            for value in values.iter().skip(1) {
                let _ = self.analyze_expr(value);
            }
            return self.error_expr(span);
        }
        // Type-check each provided argument: field 0 is a string for the tz
        // overload, every other field is a `series int`.
        let mut checked: Vec<HirExpr> = Vec::with_capacity(field_names.len());
        let mut ok = true;
        for (i, value) in values.iter().enumerate() {
            let hir = if i == 0 {
                first.clone()
            } else {
                self.analyze_expr(value)
            };
            if hir.ty.is_error() {
                ok = false;
                checked.push(hir);
                continue;
            }
            let expect_string = tz_overload && i == 0;
            let type_ok = if expect_string {
                hir.ty == Type::String
            } else {
                hir.ty == Type::Int
            };
            if !type_ok {
                self.error(
                    codes::E0205,
                    format!(
                        "`timestamp` argument `{}` must be {}, found {}",
                        field_names[i],
                        if expect_string { "string" } else { "int" },
                        hir.ty.describe()
                    ),
                    value.span(),
                    if expect_string {
                        "expected a timezone string"
                    } else {
                        "expected an int"
                    },
                );
                ok = false;
            }
            checked.push(hir);
        }
        if !ok {
            return self.error_expr(span);
        }
        // Materialize the omitted trailing int fields as `0`.
        while checked.len() < field_names.len() {
            checked.push(HirExpr {
                kind: HirExprKind::ConstInt(0),
                ty: Type::Int,
                qualifier: Qualifier::Const,
                span,
            });
        }
        // Without a timezone argument even literal fields depend on the
        // feed's exchange. A supplied zone retains the established explicit
        // constant form, including input.time defaults.
        let minimum = if tz_overload {
            Qualifier::Const
        } else {
            Qualifier::Simple
        };
        let qualifier = checked.iter().fold(minimum, |q, a| q.join(a.qualifier));
        HirExpr {
            kind: HirExprKind::CallPure {
                func: variant,
                args: checked,
            },
            ty: Type::Int,
            qualifier,
            span,
        }
    }

    /// One valid date for each family of accepted date strings.
    const DATE_STRING_FORMS: &'static str = "use a date such as \"2025-01-31\", \
         \"2025-01-31 09:30 +0000\" or \"31 Jan 2025 09:30 UTC\"";

    /// Parse the text on the executing bar.
    fn runtime_date_string(
        func: PureFunc,
        text: HirExpr,
        qualifier: Qualifier,
        span: Span,
    ) -> HirExpr {
        HirExpr {
            kind: HirExprKind::CallPure {
                func,
                args: vec![text],
            },
            ty: Type::Int,
            qualifier,
            span,
        }
    }

    // Check the entire tree before mutating it. A mixed literal and input
    // selection must still supply the runtime parser with a string, and so
    // must a text that stops the run.
    fn literal_date_choices(choice: &HirExpr) -> bool {
        match &choice.kind {
            HirExprKind::ConstString(text) => {
                pinewasm_tz::parse_series_date_string(text.as_str()).is_ok()
            }
            HirExprKind::Ternary { then_e, else_e, .. } => {
                Self::literal_date_choices(then_e) && Self::literal_date_choices(else_e)
            }
            _ => false,
        }
    }

    /// Keep each selector and its evaluation order. Only literal leaves
    /// can be replaced without changing when effects or errors occur.
    fn fold_timestamp_choices(choice: &mut HirExpr) {
        match &mut choice.kind {
            HirExprKind::ConstString(text) => {
                choice.kind = match pinewasm_tz::parse_series_date_string(text.as_str()) {
                    Ok(Some(time)) => HirExprKind::ConstInt(time),
                    _ => HirExprKind::ConstNa,
                };
            }
            HirExprKind::Ternary { then_e, else_e, .. } => {
                Self::fold_timestamp_choices(then_e);
                Self::fold_timestamp_choices(else_e);
            }
            _ => {}
        }
        choice.ty = Type::Int;
    }
}

/// The synthetic AST literal that fills an interior gap left by a named
/// argument binding a later parameter. `None` for a parameter with no declared
/// default: such a gap stays `E0204`, because the emitted call needs a value
/// and inventing one would silently change the result.
fn gap_default_expr(param: &ParamSpec, span: Span) -> Option<ast::Expr> {
    if let Some(value) = param.default_string {
        return Some(ast::Expr::Str {
            value: value.to_string(),
            span,
        });
    }
    if let Some(value) = param.default_bool {
        return Some(ast::Expr::Bool { value, span });
    }
    if let Some(series) = param.default_series {
        return Some(ast::Expr::Ident(ast::Ident {
            name: series.name().to_string(),
            span,
        }));
    }
    if let Some(value) = param.default_int {
        return Some(ast::Expr::Int { value, span });
    }
    param
        .default_float
        .map(|value| ast::Expr::Float { value, span })
}

/// The caller's scope stack that [`Analyzer::enter_definition_scope`] set
/// aside for a library definition (`None` for a local one).
#[must_use = "pass it to `leave_definition_scope` to restore the caller's scopes"]
struct CallerScopes(Option<Vec<HashMap<String, SymbolId>>>);

/// `expand_def_scoped`'s view of the analyzer for the generic
/// [`binder::expand_protocol`]: the expansion counters, the call-stack
/// queries, and the diagnostics (each guard's diagnostic also analyzes the
/// call's arguments, as before).
struct ExpandCtx<'a, 'r, 'd> {
    an: &'a mut Analyzer<'r>,
    name: &'d str,
    /// This definition's call-stack frame (`name@span`).
    frame: &'d str,
    def: &'d ast::FuncDef,
    param_names: &'d [&'d str],
    args: &'d [ast::CallArg],
    span: Span,
}

impl ExpandCtx<'_, '_, '_> {
    /// Analyze the arguments the caller wrote, for their diagnostics only.
    /// A default the binder chose belongs to the definition and resolves in
    /// its scope; the call is not expanded, so the default is left out rather
    /// than analyzed against the caller's scopes and namespace.
    fn analyze_dense(&mut self, dense: &[binder::Choice]) {
        for choice in dense {
            if let binder::Choice::Arg(j) = *choice {
                let _ = self.an.analyze_expr(&self.args[j].value);
            }
        }
    }
}

impl binder::ExpandHost for ExpandCtx<'_, '_, '_> {
    fn aborted(&mut self) -> &mut bool {
        &mut self.an.expansion_aborted
    }

    fn nodes(&mut self) -> &mut usize {
        &mut self.an.expansion_nodes
    }

    fn is_recursive(&mut self) -> bool {
        self.an.call_stack.iter().any(|n| n == self.frame)
    }

    fn depth(&mut self) -> usize {
        self.an.call_stack.len()
    }

    fn report_bind(&mut self, err: binder::BindErr) {
        self.an
            .report_bind_error(self.name, self.param_names, self.args, self.span, err);
    }

    fn report_recursive(&mut self, dense: &[binder::Choice]) {
        self.an.report_recursion(self.name, self.span);
        self.analyze_dense(dense);
    }

    fn report_depth(&mut self, dense: &[binder::Choice]) {
        self.an.error(
            codes::E0224,
            format!("function call nesting exceeded the {MAX_INLINE_DEPTH}-level limit"),
            self.span,
            "the call graph nests too deeply to inline",
        );
        self.analyze_dense(dense);
    }

    fn report_arity(&mut self, err: binder::ArityErr, dense: &[binder::Choice]) {
        match err {
            binder::ArityErr::Count { required, total } => {
                let expected = if required == total {
                    format!("{required}")
                } else {
                    format!("{required} to {total}")
                };
                self.an.error(
                    codes::E0224,
                    format!(
                        "`{}` expects {expected} argument(s), found {}",
                        self.def.name.name,
                        dense.len()
                    ),
                    self.span,
                    format!("expected {expected} argument(s)"),
                );
            }
            // The count is in range, but a parameter without a default
            // follows one with a default and was left out:
            // `f(a = 1.0, b)` called as `f(5.0)`.
            binder::ArityErr::OmittedWithoutDefault { param } => {
                self.an.error(
                    codes::E0224,
                    format!(
                        "`{}` is missing required argument `{}`",
                        self.def.name.name, self.def.params[param].name.name
                    ),
                    self.span,
                    "required argument is missing",
                );
            }
        }
        self.analyze_dense(dense);
    }

    fn report_budget(&mut self) {
        self.an.report_expansion_limit(self.span);
    }
}

/// Resolve call argument names against the selected definition's parameter
/// slice for the extracted binder protocol. Borrowed names stay local: only
/// the owned argument-shape vector crosses this helper boundary.
pub(crate) fn binder_param_shapes(
    params: &[ast::FuncParam],
    args: &[ast::CallArg],
) -> Vec<binder::ArgShape> {
    let mut shapes = Vec::with_capacity(args.len());
    let mut k = 0;
    while k < args.len() {
        let shape = if <ast::CallArg as binder::ArgName<&str>>::is_named(&args[k]) {
            let mut found = None;
            let mut i = 0;
            while i < params.len() {
                let param_name = params[i].name.name.as_str();
                if <ast::CallArg as binder::ArgName<&str>>::names(&args[k], &param_name) {
                    found = Some(i);
                    break;
                }
                i += 1;
            }
            binder::ArgShape::Named(found)
        } else {
            binder::ArgShape::Positional
        };
        shapes.push(shape);
        k += 1;
    }
    shapes
}

/// Return whether each selected parameter has a default, in source order.
pub(crate) fn binder_param_has_defaults(params: &[ast::FuncParam]) -> Vec<bool> {
    let mut has_defaults = Vec::with_capacity(params.len());
    let mut i = 0;
    while i < params.len() {
        has_defaults.push(params[i].default.is_some());
        i += 1;
    }
    has_defaults
}

#[cfg(test)]
mod binder_parameter_projection_tests {
    use super::{binder_param_has_defaults, binder_param_shapes};
    use pinewasm_syntax::ast::{self, Item};

    fn assert_shapes_match_binder(params: &[ast::FuncParam], args: &[ast::CallArg]) {
        let names: Vec<&str> = params
            .iter()
            .map(|param| param.name.name.as_str())
            .collect();
        assert_eq!(
            binder_param_shapes(params, args),
            crate::binder::arg_shapes(&names, args)
        );
    }

    fn function(source: &str, name: &str) -> ast::FuncDef {
        let parsed = pinewasm_parse::parse(source);
        assert!(
            parsed.diagnostics.is_empty(),
            "projection fixture must parse: {:?}",
            parsed.diagnostics
        );
        parsed
            .program
            .items
            .into_iter()
            .find_map(|item| match item {
                Item::FuncDef(def) if def.name.name == name => Some(def),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing function {name}"))
    }

    fn call_args(source: &str) -> Vec<ast::CallArg> {
        let parsed = pinewasm_parse::parse(source);
        assert!(
            parsed.diagnostics.is_empty(),
            "argument fixture must parse: {:?}",
            parsed.diagnostics
        );
        parsed
            .program
            .items
            .into_iter()
            .find_map(|item| match item {
                Item::Stmt(ast::Stmt::Expr {
                    expr: ast::Expr::Call { args, .. },
                    ..
                }) => Some(args),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing call expression in {source:?}"))
    }

    #[test]
    fn empty_and_required_parameter_slices_project_empty_and_none_controls() {
        let empty = function(
            "//@version=6\nempty() => 1\nrequired(first, second) => first\n",
            "empty",
        );
        let no_args = call_args("//@version=6\nempty()\n");
        assert!(binder_param_shapes(&empty.params, &no_args).is_empty());
        assert_shapes_match_binder(&empty.params, &no_args);
        let named_against_empty = call_args("//@version=6\nempty(unknown = 1)\n");
        assert_eq!(
            binder_param_shapes(&empty.params, &named_against_empty),
            [crate::binder::ArgShape::Named(None)]
        );
        assert_shapes_match_binder(&empty.params, &named_against_empty);
        assert!(binder_param_has_defaults(&empty.params).is_empty());

        let required = function(
            "//@version=6\nempty() => 1\nrequired(first, second) => first\n",
            "required",
        );
        assert_shapes_match_binder(&required.params, &no_args);
        assert_eq!(binder_param_has_defaults(&required.params), [false, false]);
    }

    #[test]
    fn mixed_parameters_map_positional_named_and_unknown_arguments_in_order() {
        let mixed = function(
            "//@version=6\nmixed(alpha, beta = 1.0, gamma, delta = \"x\") => alpha\n",
            "mixed",
        );
        assert_eq!(
            binder_param_has_defaults(&mixed.params),
            [false, true, false, true]
        );
        assert_eq!(
            binder_param_has_defaults(&mixed.params).len(),
            mixed.params.len()
        );
        let args = call_args("//@version=6\nmixed(10, gamma = 30, missing = 40)\n");
        assert_shapes_match_binder(&mixed.params, &args);
        assert_eq!(
            binder_param_shapes(&mixed.params, &args),
            [
                crate::binder::ArgShape::Positional,
                crate::binder::ArgShape::Named(Some(2)),
                crate::binder::ArgShape::Named(None),
            ]
        );

        let reordered = function(
            "//@version=6\nmixed(gamma, beta = 2.0, alpha, delta = \"x\") => alpha\n",
            "mixed",
        );
        assert_eq!(
            binder_param_has_defaults(&reordered.params),
            [false, true, false, true]
        );
        assert_eq!(
            binder_param_shapes(&reordered.params, &args),
            [
                crate::binder::ArgShape::Positional,
                crate::binder::ArgShape::Named(Some(0)),
                crate::binder::ArgShape::Named(None),
            ]
        );
        assert_shapes_match_binder(&reordered.params, &args);
    }

    #[test]
    fn repeated_argument_names_and_duplicate_parameters_keep_first_match_order() {
        let params = function("//@version=6\nf(first, second) => first\n", "f");
        let repeated = call_args("//@version=6\nf(second = 1, second = 2)\n");
        assert_eq!(
            binder_param_shapes(&params.params, &repeated),
            [
                crate::binder::ArgShape::Named(Some(1)),
                crate::binder::ArgShape::Named(Some(1)),
            ]
        );
        assert_shapes_match_binder(&params.params, &repeated);

        let duplicate_params = function("//@version=6\nf(first, first) => first\n", "f");
        let first = call_args("//@version=6\nf(first = 1)\n");
        assert_eq!(
            binder_param_shapes(&duplicate_params.params, &first),
            [crate::binder::ArgShape::Named(Some(0))]
        );
        assert_shapes_match_binder(&duplicate_params.params, &first);
    }

    #[test]
    fn parameter_name_matching_is_case_sensitive_and_unicode_exact() {
        let mut params = function("//@version=6\nf(name) => name\n", "f").params;
        let mut args = call_args("//@version=6\nf(name = 1)\n");
        params[0].name.name = "CaseName".to_owned();
        assert_shapes_match_binder(&params, &args);
        args[0].name.as_mut().unwrap().name = "casename".to_owned();
        assert_eq!(
            binder_param_shapes(&params, &args),
            [crate::binder::ArgShape::Named(None)]
        );

        params[0].name.name = "café".to_owned();
        args[0].name.as_mut().unwrap().name = "café".to_owned();
        assert_eq!(
            binder_param_shapes(&params, &args),
            [crate::binder::ArgShape::Named(Some(0))]
        );
        args[0].name.as_mut().unwrap().name = "cafe\u{301}".to_owned();
        assert_eq!(
            binder_param_shapes(&params, &args),
            [crate::binder::ArgShape::Named(None)]
        );
        assert_shapes_match_binder(&params, &args);
    }

    #[test]
    fn distinct_default_expressions_both_project_as_present() {
        let numeric = function("//@version=6\nnumeric(value = 17) => value\n", "numeric");
        let string = function(
            "//@version=6\nstring(value = \"payload\") => value\n",
            "string",
        );
        assert_eq!(binder_param_has_defaults(&numeric.params), [true]);
        assert_eq!(binder_param_has_defaults(&string.params), [true]);
    }
}
