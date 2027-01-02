//! The trees that a `request.security` symbol or timeframe is worked out from.
//!
//! A symbol or timeframe that is fixed for the run, but not when the script
//! compiles, travels in the program as an [`InputActiveExpr`]: a prefix, then
//! the tree's JSON in hex. The VM works it out once per run, when the request
//! first runs. The compiler and the VM share what a tree may hold through this
//! module, so that nothing compiles that cannot run.

use crate::{
    BuiltinSeries, InputActiveBinaryOp, InputActiveExpr, InputActiveUnaryOp, InputDecl, InputKind,
    InputValue, PureFunc, Type,
};

/// Begins a tree that every runtime with request trees works out alike: string,
/// int and bool constants and inputs, with `==`, `!=`, `+`, `-`, `*`, `%`, `?:`
/// and `str.tostring`, within [`older_runtimes_follow`].
pub const INPUT_TREE_PREFIX: &str = "@input_expr+";

/// Begins a tree that needs runtime ABI 6: it holds something else as well, such
/// as a property of the chart, or older runtimes would not follow it.
pub const RUN_TREE_PREFIX: &str = "@run_expr+";

/// Begins a symbol that is the chart's base currency and the text that follows,
/// in hex.
pub const BASE_CURRENCY_PREFIX: &str = "@basecurrency+";

/// Whether `text` begins with a symbol or timeframe that the run works out.
pub fn is_worked_out(text: &str) -> bool {
    [BASE_CURRENCY_PREFIX, INPUT_TREE_PREFIX, RUN_TREE_PREFIX]
        .iter()
        .any(|prefix| text.starts_with(prefix))
}

/// The most JSON objects and arrays that a tree may nest: what the VM's JSON
/// reader accepts.
pub const MAX_REQUEST_TREE_DEPTH: usize = 127;

/// What a call in a request tree stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestCall {
    /// A property of the chart, such as `timeframe.multiplier`.
    Property(BuiltinSeries),
    /// A function of the arguments, such as `timeframe.from_seconds`.
    Function(PureFunc),
}

/// The functions that a request tree can call.
const REQUEST_FUNCTIONS: [PureFunc; 5] = [
    PureFunc::TimeframeInSeconds,
    PureFunc::TimeframeFromSeconds,
    PureFunc::StrTostring,
    PureFunc::MathMax,
    PureFunc::MathMin,
];

impl RequestCall {
    /// The call spelled `function` with `args` arguments, or `None` when a
    /// request tree cannot hold it.
    pub fn of(function: &str, args: usize) -> Option<Self> {
        if args == 0 {
            return BuiltinSeries::ALL
                .into_iter()
                .find(|series| is_request_property(*series) && series.name() == function)
                .map(Self::Property);
        }
        let func = REQUEST_FUNCTIONS
            .into_iter()
            .find(|func| func.name() == function)?;
        let (least, most) = match func {
            // The text of an int. A format makes it the text of a float.
            PureFunc::StrTostring => (1, 1),
            func => func.argc_bounds(),
        };
        (usize::from(least)..=usize::from(most))
            .contains(&args)
            .then_some(Self::Function(func))
    }
}

/// Whether a request symbol or timeframe may be worked out from this property of
/// the chart: a `timeframe.*` or `syminfo.*` that is the same on every bar of a
/// run, and a string, an int or a bool.
pub fn is_request_property(series: BuiltinSeries) -> bool {
    let name = series.name();
    series.is_simple()
        && (name.starts_with("timeframe.") || name.starts_with("syminfo."))
        && series.value_type() != Type::Float
}

/// Whether runtimes before ABI 6 follow a tree of this shape. They stop after 64
/// nodes below the root, and they do not tell an `na` from a string that they cannot
/// work out.
pub fn older_runtimes_follow(tree: &InputActiveExpr) -> bool {
    followed(tree, 64)
}

/// Whether `tree` holds no `na` and at most `below` nodes below each other under
/// its root.
fn followed(tree: &InputActiveExpr, below: usize) -> bool {
    let part = |part| {
        below
            .checked_sub(1)
            .is_some_and(|below| followed(part, below))
    };
    match tree {
        InputActiveExpr::Na => false,
        InputActiveExpr::Value { .. } | InputActiveExpr::Input { .. } => true,
        InputActiveExpr::Unary { operand, .. } => part(operand),
        InputActiveExpr::Binary { lhs, rhs, .. } => part(lhs) && part(rhs),
        InputActiveExpr::Ternary {
            condition,
            when_true,
            when_false,
        } => part(condition) && part(when_true) && part(when_false),
        InputActiveExpr::Call { args, .. } => args.iter().all(part),
    }
}

/// Whether the VM can read `tree` back from its JSON.
pub fn request_tree_fits(tree: &InputActiveExpr) -> bool {
    fits_in(tree, MAX_REQUEST_TREE_DEPTH)
}

/// Whether the JSON of `tree` nests at most `left` objects and arrays.
fn fits_in(tree: &InputActiveExpr, left: usize) -> bool {
    let Some(left) = left.checked_sub(1) else {
        return false;
    };
    match tree {
        InputActiveExpr::Na | InputActiveExpr::Input { .. } => true,
        // The value is an object itself.
        InputActiveExpr::Value { .. } => left > 0,
        InputActiveExpr::Unary { operand, .. } => fits_in(operand, left),
        InputActiveExpr::Binary { lhs, rhs, .. } => fits_in(lhs, left) && fits_in(rhs, left),
        InputActiveExpr::Ternary {
            condition,
            when_true,
            when_false,
        } => fits_in(condition, left) && fits_in(when_true, left) && fits_in(when_false, left),
        // The arguments are in an array.
        InputActiveExpr::Call { args, .. } => {
            left > 0 && args.iter().all(|arg| fits_in(arg, left - 1))
        }
    }
}

/// Whether a request symbol or timeframe may be worked out from `tree`: strings,
/// ints and bools that are fixed for the run, and what gives one from others.
/// `inputs` are the inputs of the script. The types within the tree are the
/// caller's to check.
pub fn request_tree_is_supported(tree: &InputActiveExpr, inputs: &[InputDecl]) -> bool {
    let supported = |tree| request_tree_is_supported(tree, inputs);
    match tree {
        InputActiveExpr::Value { value } => matches!(
            value,
            InputValue::String(_) | InputValue::Int(_) | InputValue::Bool(_)
        ),
        InputActiveExpr::Na => true,
        InputActiveExpr::Input { input } => inputs.get(*input as usize).is_some_and(is_exact_input),
        InputActiveExpr::Unary { op, operand } => {
            matches!(op, InputActiveUnaryOp::Neg | InputActiveUnaryOp::Not) && supported(operand)
        }
        // An int divided by an int is a float.
        InputActiveExpr::Binary { op, lhs, rhs } => {
            *op != InputActiveBinaryOp::Div && supported(lhs) && supported(rhs)
        }
        InputActiveExpr::Ternary {
            condition,
            when_true,
            when_false,
        } => supported(condition) && supported(when_true) && supported(when_false),
        InputActiveExpr::Call { function, args } => {
            RequestCall::of(function, args.len()).is_some() && args.iter().all(supported)
        }
    }
}

/// Whether `input` gives a string, an int or a bool.
pub fn is_exact_input(input: &InputDecl) -> bool {
    matches!(
        input.kind,
        InputKind::String | InputKind::Int | InputKind::Time | InputKind::Bool
    )
}

/// Whether `tree` reads a property of the chart.
pub fn request_tree_reads_chart(tree: &InputActiveExpr) -> bool {
    any_part(tree, &is_property)
}

/// Whether `tree` reads no input and no property of the chart. It then has the
/// same value in every run, unless it measures an empty timeframe
/// ([`request_tree_measured_timeframes`]).
pub fn request_tree_is_constant(tree: &InputActiveExpr) -> bool {
    !any_part(tree, &|part| {
        matches!(part, InputActiveExpr::Input { .. }) || is_property(part)
    })
}

/// The timeframes whose lengths `tree` measures: the argument of each
/// `timeframe.in_seconds` in it. One that is empty in the run measures the
/// chart's own timeframe.
pub fn request_tree_measured_timeframes(tree: &InputActiveExpr) -> Vec<&InputActiveExpr> {
    let mut measured = Vec::new();
    let mut pending = vec![tree];
    while let Some(part) = pending.pop() {
        match part {
            InputActiveExpr::Value { .. } | InputActiveExpr::Na | InputActiveExpr::Input { .. } => {
            }
            InputActiveExpr::Unary { operand, .. } => pending.push(operand),
            InputActiveExpr::Binary { lhs, rhs, .. } => pending.extend([&**lhs, &**rhs]),
            InputActiveExpr::Ternary {
                condition,
                when_true,
                when_false,
            } => pending.extend([&**condition, &**when_true, &**when_false]),
            InputActiveExpr::Call { function, args } => {
                if function == PureFunc::TimeframeInSeconds.name() {
                    measured.extend(args);
                }
                pending.extend(args);
            }
        }
    }
    measured
}

/// Whether `part` is a property of the chart: a call without arguments.
fn is_property(part: &InputActiveExpr) -> bool {
    matches!(part, InputActiveExpr::Call { args, .. } if args.is_empty())
}

/// Whether `test` holds for `tree` or a part of it.
fn any_part(tree: &InputActiveExpr, test: &impl Fn(&InputActiveExpr) -> bool) -> bool {
    test(tree)
        || match tree {
            InputActiveExpr::Value { .. } | InputActiveExpr::Na | InputActiveExpr::Input { .. } => {
                false
            }
            InputActiveExpr::Unary { operand, .. } => any_part(operand, test),
            InputActiveExpr::Binary { lhs, rhs, .. } => any_part(lhs, test) || any_part(rhs, test),
            InputActiveExpr::Ternary {
                condition,
                when_true,
                when_false,
            } => [condition, when_true, when_false]
                .into_iter()
                .any(|part| any_part(part, test)),
            InputActiveExpr::Call { args, .. } => args.iter().any(|arg| any_part(arg, test)),
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `levels` choices inside each other, by a bool input.
    fn choices(levels: usize, innermost: InputActiveExpr) -> InputActiveExpr {
        (0..levels).fold(innermost, |inner, _| InputActiveExpr::Ternary {
            condition: Box::new(InputActiveExpr::Input { input: 0 }),
            when_true: Box::new(InputActiveExpr::Input { input: 1 }),
            when_false: Box::new(inner),
        })
    }

    #[test]
    fn older_runtimes_follow_sixty_four_nodes_and_no_na() {
        let text = || InputActiveExpr::Value {
            value: InputValue::String("1D".into()),
        };
        for levels in [0, 1, 64] {
            assert!(older_runtimes_follow(&choices(levels, text())), "{levels}");
            assert!(!older_runtimes_follow(&choices(
                levels,
                InputActiveExpr::Na
            )));
        }
        assert!(!older_runtimes_follow(&choices(65, text())));
        // A call and an operator are one node each.
        let of = |part| InputActiveExpr::Binary {
            op: InputActiveBinaryOp::Add,
            lhs: Box::new(text()),
            rhs: Box::new(InputActiveExpr::Call {
                function: "str.tostring".into(),
                args: vec![part],
            }),
        };
        assert!(older_runtimes_follow(&of(choices(62, text()))));
        assert!(!older_runtimes_follow(&of(choices(63, text()))));
        assert!(!older_runtimes_follow(&of(InputActiveExpr::Na)));
    }
}
