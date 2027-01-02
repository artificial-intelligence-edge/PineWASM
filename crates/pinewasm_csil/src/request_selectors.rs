//! Requests whose symbol or timeframe is worked out when the script runs.

use pinewasm_hir::request_tree::{is_worked_out, RUN_TREE_PREFIX};

use pinewasm_hir::{is_request_currency_code, CurrencySelector, NO_CURRENCY};

use crate::{CsilInstr, CsilProgram, InputKind, RequestFunc};

/// Whether `program` has a request that only runtimes from
/// [`crate::DYNAMIC_REQUEST_ABI_VERSION`] on can read: one with operands, or one whose
/// selector names a currency, which an older runtime takes for the name of a series.
pub(crate) fn needs_dynamic_request_abi(program: &CsilProgram) -> bool {
    let mut code = program.functions.iter().flat_map(|function| &function.code);
    code.any(|instr| match instr {
        CsilInstr::ReadDynamicRequest { .. } => true,
        CsilInstr::ReadRequest { selector, .. } => CurrencySelector::parse(selector).is_some(),
        _ => false,
    })
}

/// Why the currency in the fixed `selector` of a request of `func` is malformed, if it
/// is. A symbol that is written out has no slash, nor have the identifiers after it, so
/// that the runtime finds the symbol.
pub(crate) fn currency_problem(func: RequestFunc, selector: &str) -> Option<&'static str> {
    let currency = CurrencySelector::parse(selector)?;
    if !func.takes_currency() {
        return Some("takes no currency");
    }
    let known = |code| code != NO_CURRENCY && is_request_currency_code(code);
    if !currency.code.is_none_or(known) {
        return Some("names a malformed currency");
    }
    let parts = currency.plain.matches('/').count();
    let head = currency.plain.split('/').next().unwrap_or_default();
    let identifiers = func.identifiers().len();
    let well_formed = match head.strip_prefix(func.member()) {
        Some("") => parts == identifiers,
        // The chart's symbol is in the head.
        Some("_chart_ticker" | "_chart_tickerid") => parts + 1 >= identifiers,
        _ => false,
    };
    (!well_formed).then_some("names a currency without the data")
}

/// Whether `program` has a request that only runtimes from
/// [`crate::REQUEST_SELECTOR_ABI_VERSION`] on give the right values: one whose
/// symbol is an input, one that also holds what to run when the symbol that the
/// run works out is the chart's, or one with a tree that older runtimes cannot
/// work out.
pub(crate) fn needs_selector_abi(program: &CsilProgram) -> bool {
    let has_run_tree = |text: &Option<String>| {
        text.as_ref()
            .is_some_and(|text| text.contains(RUN_TREE_PREFIX))
    };
    let mut code = program.functions.iter().flat_map(|function| &function.code);
    code.any(|instr| match instr {
        CsilInstr::ReadSecurity {
            selector,
            symbol_input,
            timeframe_expr,
            ..
        } => symbol_input.is_some() || has_run_tree(selector) || has_run_tree(timeframe_expr),
        CsilInstr::ReadSecurityExpr {
            selector,
            symbol_input,
            timeframe_expr,
            ..
        } => selector.is_some() || symbol_input.is_some() || has_run_tree(timeframe_expr),
        CsilInstr::ReadRequestProgram { timeframe_expr, .. } => has_run_tree(timeframe_expr),
        CsilInstr::ReadRequest {
            func: RequestFunc::SecurityExpression,
            selector,
        } => selector.contains(RUN_TREE_PREFIX),
        _ => false,
    })
}

/// Whether `program` has a price of a symbol that the run works out. An older
/// runtime reads `na` when that symbol is the chart's own, so a program that is
/// compiled now declares [`crate::REQUEST_SELECTOR_ABI_VERSION`]. One from an
/// older compiler declares what it needed then, and is still valid.
pub(crate) fn works_out_a_symbol(program: &CsilProgram) -> bool {
    let symbol = |selector: &str| {
        let (head, rest) = selector.split_once('/')?;
        let kind = head.strip_prefix("security")?;
        match kind.strip_prefix("_expression").unwrap_or(kind) {
            "" | "_chart" => Some(is_worked_out(rest)),
            "_input" => Some(is_worked_out(rest.split_once('/')?.1)),
            _ => None,
        }
    };
    let mut code = program.functions.iter().flat_map(|function| &function.code);
    code.any(|instr| match instr {
        CsilInstr::ReadSecurity {
            selector: Some(selector),
            ..
        } => symbol(selector) == Some(true),
        _ => false,
    })
}

/// Why the symbol of a `request.security` read is malformed, if it is.
pub(crate) fn symbol_problem(program: &CsilProgram, instr: &CsilInstr) -> Option<&'static str> {
    // A host's series holds floats, and an int is cut from one.
    let (selector, symbol_input, numeric) = match instr {
        CsilInstr::ReadSecurity {
            selector,
            symbol_input,
            ..
        } => (selector, symbol_input, true),
        CsilInstr::ReadSecurityExpr {
            expr,
            selector,
            symbol_input,
            ..
        } => (selector, symbol_input, !expr.result_is_bool()),
        _ => return None,
    };
    if (selector.as_deref()).is_some_and(|text| CurrencySelector::parse(text).is_some()) {
        return Some("takes no currency");
    }
    if selector.is_some() && !numeric {
        return Some("reads a value that a host's series cannot hold");
    }
    let input = (*symbol_input)?;
    if selector.is_none() {
        return Some("names a symbol input without a selector");
    }
    let is_string = program
        .inputs
        .get(input as usize)
        .is_some_and(|input| input.kind == InputKind::String);
    (!is_string).then_some("names a symbol input that is not a string input")
}
