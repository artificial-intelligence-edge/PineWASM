//! The shape check for a same-symbol `request.security` expression.
//!
//! The standalone WebAssembly module evaluates a request expression with a
//! fixed evaluator: a postfix program over a small, fixed state (16 `ta.*`
//! slots, 16 history slots, 32 stack cells, a one-byte payload length). This
//! module decides whether an [`HtfExpr`] fits that evaluator and, when it
//! does, encodes it. When it does not, the error names the first condition
//! that failed, so a refusal can say why instead of only that the request
//! needs the host.
//!
//! It depends on the expression and the program's input declarations only,
//! never on the CSIL program, so the front end and the AOT backend can both
//! call it. The timeframe is checked separately (the AOT projection's
//! `SecurityTimeframe::of`); the only thing this check needs from it is how
//! many per-option words an input-selected timeframe adds to the payload.

use crate::{
    ta_formula_shape_error, BinOp, BuiltinSeries, HtfExpr, InputDecl, InputKind, InputValue,
    TaFormulaOp, TaFunc,
};
use std::fmt;

/// `ta.*` state slots, and separately history slots, the evaluator keeps.
pub const MAX_HTF_SLOTS: u32 = 16;
/// Evaluation stack cells the evaluator keeps.
pub const MAX_HTF_STACK: u32 = 32;
/// TA engine lanes the evaluator keeps (two per slot).
pub const MAX_HTF_ENGINE_LANES: u32 = 2 * MAX_HTF_SLOTS;
/// A request payload is counted in 8-byte words in a one-byte length.
pub const MAX_HTF_PAYLOAD_WORDS: usize = 255;
const WORD_BYTES: usize = 8;

/// An expression the evaluator carries, encoded for the runtime
/// (`runtime/src/standalone_wasm.rs`, `expr_op`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtfShape {
    /// The postfix program, a whole number of 8-byte words.
    pub program: Vec<u8>,
    pub ta_slots: u32,
    pub history_slots: u32,
    /// TA engine lanes the encoded `ta.*` nodes need ([`htf_engine_lanes`]).
    pub engine_lanes: u32,
    /// The deepest evaluation stack the program reaches.
    pub max_stack: u32,
}

/// An expression node the evaluator has no operation for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtfUnsupportedNode {
    /// A `bool` result (`close > open` as the whole expression).
    BoolResult,
    BarstateIslast,
    BarstateIsRealtime,
    /// A history offset computed from inputs (`close[n]`).
    HistoryInput,
    /// A branch chosen by an `input.enum` value.
    EnumSelect,
}

/// The first condition a request expression failed. Its text is meant to be
/// read by the script's author, so it names what they wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtfShapeError {
    Node(HtfUnsupportedNode),
    /// An `na` literal; `na` is the evaluator's own encoding of a gap.
    NaLiteral,
    /// A built-in series that is not a price or volume.
    Series(BuiltinSeries),
    /// An `input.source` whose default is not a price or volume series.
    InputSourceDefault {
        input: u32,
    },
    /// An input id the program does not declare.
    UndeclaredInput {
        input: u32,
    },
    /// A `ta.*` function the evaluator does not run.
    TaFunction(TaFunc),
    /// A literal length outside what the evaluator accepts.
    TaLength {
        func: TaFunc,
        length: u32,
        min: u32,
    },
    /// A length read from an input that is not `input.int`.
    TaLengthInput {
        func: TaFunc,
        input: u32,
    },
    /// A calculated length the evaluator cannot compute
    /// ([`ta_formula_shape_error`]).
    TaFormula {
        func: TaFunc,
        reason: &'static str,
    },
    /// A slot index or count past the encoding's 16 bits.
    OperandRange,
    TaSlots(u32),
    HistorySlots(u32),
    Stack(u32),
    EngineLanes(u32),
    PayloadWords(usize),
}

impl fmt::Display for HtfUnsupportedNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HtfUnsupportedNode::BoolResult => "a true/false result",
            HtfUnsupportedNode::BarstateIslast => "barstate.islast",
            HtfUnsupportedNode::BarstateIsRealtime => "barstate.isrealtime",
            HtfUnsupportedNode::HistoryInput => "a history offset taken from an input",
            HtfUnsupportedNode::EnumSelect => "a branch chosen by an input.enum value",
        })
    }
}

impl fmt::Display for HtfShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HtfShapeError::Node(node) => write!(f, "the expression uses {node}"),
            HtfShapeError::NaLiteral => f.write_str("the expression uses the na literal"),
            HtfShapeError::Series(series) => {
                write!(f, "the expression reads {}, not a price or volume series", series.name())
            }
            HtfShapeError::InputSourceDefault { input } => write!(
                f,
                "input {input} is an input.source whose default is not a price or volume series"
            ),
            HtfShapeError::UndeclaredInput { input } => {
                write!(f, "the expression reads input {input}, which is not declared")
            }
            HtfShapeError::TaFunction(func) => write!(
                f,
                "the expression calls {}, which the module's request evaluator does not run",
                func.name()
            ),
            HtfShapeError::TaLength { func, length, min } => write!(
                f,
                "{} has length {length}; the module's request evaluator takes {min} to 100000",
                func.name()
            ),
            HtfShapeError::TaLengthInput { func, input } => write!(
                f,
                "{} takes its length from input {input}, which is not an input.int",
                func.name()
            ),
            HtfShapeError::TaFormula { func, reason } => {
                write!(f, "{}'s calculated length {reason}", func.name())
            }
            HtfShapeError::OperandRange => {
                f.write_str("the expression has an index past the module's encoding")
            }
            HtfShapeError::TaSlots(count) => write!(
                f,
                "the expression has {count} ta.* calls; the module carries at most {MAX_HTF_SLOTS}"
            ),
            HtfShapeError::HistorySlots(count) => write!(
                f,
                "the expression has {count} history reads; the module carries at most {MAX_HTF_SLOTS}"
            ),
            HtfShapeError::Stack(depth) => write!(
                f,
                "the expression nests {depth} values deep; the module carries at most {MAX_HTF_STACK}"
            ),
            HtfShapeError::EngineLanes(lanes) => write!(
                f,
                "the expression's ta.* calls need {lanes} engine lanes; the module carries at most {MAX_HTF_ENGINE_LANES}"
            ),
            HtfShapeError::PayloadWords(words) => write!(
                f,
                "the request encodes to {words} words with its header and timeframe options; the module carries at most {MAX_HTF_PAYLOAD_WORDS}"
            ),
        }
    }
}

impl std::error::Error for HtfShapeError {}

/// Check `expr` against the module's request evaluator and encode it.
///
/// `inputs` are the program's input declarations. `timeframe_options` is the
/// number of options of an input-selected timeframe (each adds one word of
/// seconds to the payload), or 0 for a fixed timeframe. The check runs in
/// this order: slot counts, then each node as it is encoded, then stack
/// depth and engine lanes, then the payload length.
pub fn htf_expr_shape(
    expr: &HtfExpr,
    inputs: &[InputDecl],
    timeframe_options: usize,
) -> Result<HtfShape, HtfShapeError> {
    let ta_slots = expr.ta_slot_count();
    if ta_slots > MAX_HTF_SLOTS {
        return Err(HtfShapeError::TaSlots(ta_slots));
    }
    let history_slots = expr.history_slot_count();
    if history_slots > MAX_HTF_SLOTS {
        return Err(HtfShapeError::HistorySlots(history_slots));
    }
    let mut encoder = Encoder {
        inputs,
        out: Vec::new(),
        depth: 0,
        max_depth: 0,
        engine_lanes: 0,
    };
    encoder.encode(expr)?;
    if encoder.max_depth > MAX_HTF_STACK {
        return Err(HtfShapeError::Stack(encoder.max_depth));
    }
    if encoder.engine_lanes > MAX_HTF_ENGINE_LANES {
        return Err(HtfShapeError::EngineLanes(encoder.engine_lanes));
    }
    check_htf_payload(timeframe_options, encoder.out.len())?;
    Ok(HtfShape {
        program: encoder.out,
        ta_slots,
        history_slots,
        engine_lanes: encoder.engine_lanes,
        max_stack: encoder.max_depth,
    })
}

/// The payload length rule on its own, for a request with no expression: a
/// header word, one word per timeframe option, then `program_bytes`.
pub fn check_htf_payload(
    timeframe_options: usize,
    program_bytes: usize,
) -> Result<(), HtfShapeError> {
    let bytes = WORD_BYTES
        .saturating_add(timeframe_options.saturating_mul(WORD_BYTES))
        .saturating_add(program_bytes);
    if bytes > MAX_HTF_PAYLOAD_WORDS * WORD_BYTES {
        return Err(HtfShapeError::PayloadWords(bytes.div_ceil(WORD_BYTES)));
    }
    Ok(())
}

/// The runtime's code for a plain price series, or `None` for a series the
/// secondary context does not read.
pub fn htf_source_code(source: BuiltinSeries) -> Option<u8> {
    Some(match source {
        BuiltinSeries::Open => 0,
        BuiltinSeries::High => 1,
        BuiltinSeries::Low => 2,
        BuiltinSeries::Close => 3,
        BuiltinSeries::Volume => 4,
        BuiltinSeries::Hl2 => 5,
        BuiltinSeries::Hlc3 => 6,
        BuiltinSeries::Ohlc4 => 7,
        BuiltinSeries::Hlcc4 => 8,
        _ => return None,
    })
}

/// The runtime's code for a secondary-context `ta.*`. EMA, SMA and change
/// have their own evaluators; RSI, WMA, HMA, VWMA and ATR run on the shared
/// TA engine, whose market-data view in the runtime (`BucketLanes` in
/// `runtime/src/standalone_wasm.rs`) serves only what those five read. Any
/// other function leaves the request a host site.
fn ta_code(func: TaFunc) -> Option<u8> {
    match func {
        TaFunc::Ema => Some(0),
        TaFunc::Sma => Some(1),
        TaFunc::Change => Some(2),
        TaFunc::Rsi => Some(3),
        TaFunc::Wma => Some(4),
        TaFunc::Hma => Some(5),
        TaFunc::Vwma => Some(6),
        TaFunc::Atr => Some(7),
        _ => None,
    }
}

/// Lanes of TA engine cells one secondary-context `ta.*` node needs: enough
/// for the engine's rings at any length up to the number of buckets, which
/// is at most the number of bars. RSI and ATR keep constant-size state.
pub fn htf_engine_lanes(func: TaFunc) -> u32 {
    match func {
        TaFunc::Wma => 1,
        TaFunc::Hma | TaFunc::Vwma => 2,
        _ => 0,
    }
}

/// Encodes a compound expression as the runtime's postfix program, tracking
/// the evaluation stack depth it needs.
struct Encoder<'a> {
    inputs: &'a [InputDecl],
    out: Vec<u8>,
    depth: u32,
    max_depth: u32,
    engine_lanes: u32,
}

impl Encoder<'_> {
    fn word(&mut self, op: u8, a: u8, b: u32, c: u32) -> Result<(), HtfShapeError> {
        let b = u16::try_from(b).map_err(|_| HtfShapeError::OperandRange)?;
        self.out.push(op);
        self.out.push(a);
        self.out.extend_from_slice(&b.to_le_bytes());
        self.out.extend_from_slice(&c.to_le_bytes());
        Ok(())
    }

    fn pushed(&mut self) {
        self.depth += 1;
        self.max_depth = self.max_depth.max(self.depth);
    }

    fn input(&self, input: u32) -> Result<&InputDecl, HtfShapeError> {
        self.inputs
            .get(input as usize)
            .ok_or(HtfShapeError::UndeclaredInput { input })
    }

    fn ta_code(func: TaFunc) -> Result<u8, HtfShapeError> {
        ta_code(func).ok_or(HtfShapeError::TaFunction(func))
    }

    fn encode(&mut self, expr: &HtfExpr) -> Result<(), HtfShapeError> {
        match expr {
            HtfExpr::Const(value) => {
                // `NaN` is the evaluator's `na`; a literal NaN constant is refused here.
                if value.is_nan() {
                    return Err(HtfShapeError::NaLiteral);
                }
                self.word(0, 0, 0, 0)?;
                self.out.extend_from_slice(&value.to_le_bytes());
                self.pushed();
            }
            HtfExpr::Source(source) => {
                let code = htf_source_code(*source).ok_or(HtfShapeError::Series(*source))?;
                self.word(1, code, 0, 0)?;
                self.pushed();
            }
            HtfExpr::InputSource { input } => {
                // Standalone WebAssembly pins every `input.source` to its
                // declared default.
                let decl = self.input(*input)?;
                let refused = HtfShapeError::InputSourceDefault { input: *input };
                let InputValue::Source(source) = &decl.defval else {
                    return Err(refused);
                };
                let code = htf_source_code(*source).ok_or(refused)?;
                self.word(1, code, 0, 0)?;
                self.pushed();
            }
            HtfExpr::History {
                history_slot,
                offset,
                source,
            } => {
                self.encode(source)?;
                self.word(4, 0, *history_slot, *offset)?;
            }
            // Standalone WebAssembly evaluates history only: the realtime arm
            // never runs.
            HtfExpr::HistoryRealtime {
                history_slot,
                history_offset,
                source,
                ..
            } => {
                self.encode(source)?;
                self.word(4, 0, *history_slot, *history_offset)?;
            }
            HtfExpr::Neg(inner) => {
                self.encode(inner)?;
                self.word(2, 0, 0, 0)?;
            }
            HtfExpr::Binary { op, lhs, rhs, .. } => {
                self.encode(lhs)?;
                self.encode(rhs)?;
                let code = match op {
                    BinOp::Add => 0,
                    BinOp::Sub => 1,
                    BinOp::Mul => 2,
                    BinOp::Div => 3,
                    BinOp::Rem => 4,
                    BinOp::Lt => 5,
                    BinOp::Le => 6,
                    BinOp::Gt => 7,
                    BinOp::Ge => 8,
                    BinOp::Eq => 9,
                    BinOp::Ne => 10,
                    BinOp::And | BinOp::Or => 11,
                };
                self.word(3, code, 0, 0)?;
                self.depth -= 1;
            }
            HtfExpr::Ta {
                func,
                ta_slot,
                length,
                source,
            } => {
                // The front end refuses a literal `ta.hma` length below 2.
                let min = if *func == TaFunc::Hma { 2 } else { 1 };
                if !(min..=100_000).contains(length) {
                    return Err(HtfShapeError::TaLength {
                        func: *func,
                        length: *length,
                        min,
                    });
                }
                self.encode(source)?;
                self.word(5, Self::ta_code(*func)?, *ta_slot, *length)?;
                self.engine_lanes += htf_engine_lanes(*func);
            }
            HtfExpr::TaInput {
                func,
                ta_slot,
                input,
                source,
                ..
            } => {
                if self.input(*input)?.kind != InputKind::Int {
                    return Err(HtfShapeError::TaLengthInput {
                        func: *func,
                        input: *input,
                    });
                }
                self.encode(source)?;
                self.word(6, Self::ta_code(*func)?, *ta_slot, *input)?;
                self.engine_lanes += htf_engine_lanes(*func);
            }
            // A length calculated from `input.int` values: the formula
            // follows the header inline and the module evaluates it over the
            // selected inputs.
            HtfExpr::TaFormula {
                func,
                ta_slot,
                ops,
                source,
                ..
            } => {
                if let Some(reason) = ta_formula_shape_error(ops) {
                    return Err(HtfShapeError::TaFormula {
                        func: *func,
                        reason,
                    });
                }
                let mut formula = Vec::new();
                for op in ops {
                    let (code, c, constant) = match op {
                        TaFormulaOp::Input(input) => {
                            if self.input(*input)?.kind != InputKind::Int {
                                return Err(HtfShapeError::TaLengthInput {
                                    func: *func,
                                    input: *input,
                                });
                            }
                            (0u8, *input, None)
                        }
                        TaFormulaOp::Const(value) => (1, 0, Some(*value)),
                        TaFormulaOp::Neg => (2, 0, None),
                        TaFormulaOp::Add => (3, 0, None),
                        TaFormulaOp::Sub => (4, 0, None),
                        TaFormulaOp::Mul => (5, 0, None),
                        TaFormulaOp::Rem => (6, 0, None),
                        TaFormulaOp::Max => (7, 0, None),
                        TaFormulaOp::Min => (8, 0, None),
                    };
                    formula.push(code);
                    formula.extend_from_slice(&[0, 0, 0]);
                    formula.extend_from_slice(&c.to_le_bytes());
                    if let Some(value) = constant {
                        formula.extend_from_slice(&value.to_le_bytes());
                    }
                }
                let code = Self::ta_code(*func)?;
                self.encode(source)?;
                let len = u32::try_from(formula.len()).map_err(|_| HtfShapeError::OperandRange)?;
                self.word(7, code, *ta_slot, len)?;
                self.out.extend_from_slice(&formula);
                self.engine_lanes += htf_engine_lanes(*func);
            }
            // A boolean result, the secondary context's `barstate.*`, and a
            // history offset computed from inputs are not carried by the
            // runtime evaluator: the request stays a host site.
            HtfExpr::BoolResult(_) => {
                return Err(HtfShapeError::Node(HtfUnsupportedNode::BoolResult))
            }
            HtfExpr::BarstateIslast => {
                return Err(HtfShapeError::Node(HtfUnsupportedNode::BarstateIslast))
            }
            HtfExpr::BarstateIsRealtime => {
                return Err(HtfShapeError::Node(HtfUnsupportedNode::BarstateIsRealtime))
            }
            HtfExpr::HistoryInput { .. } => {
                return Err(HtfShapeError::Node(HtfUnsupportedNode::HistoryInput))
            }
            HtfExpr::EnumSelect { .. } => {
                return Err(HtfShapeError::Node(HtfUnsupportedNode::EnumSelect))
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close() -> HtfExpr {
        HtfExpr::Source(BuiltinSeries::Close)
    }

    fn add(lhs: HtfExpr, rhs: HtfExpr) -> HtfExpr {
        HtfExpr::Binary {
            op: BinOp::Add,
            int_result: false,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        }
    }

    /// `parts` joined left to right with `+`.
    fn sum(parts: impl IntoIterator<Item = HtfExpr>) -> HtfExpr {
        parts.into_iter().reduce(add).expect("at least one part")
    }

    fn sma(slot: u32) -> HtfExpr {
        HtfExpr::Ta {
            func: TaFunc::Sma,
            ta_slot: slot,
            length: 3,
            source: Box::new(close()),
        }
    }

    fn history(slot: u32) -> HtfExpr {
        HtfExpr::History {
            history_slot: slot,
            offset: 1,
            source: Box::new(close()),
        }
    }

    /// `close + (close + (... close))`, which needs `depth` stack cells.
    fn nested(depth: u32) -> HtfExpr {
        (1..depth).fold(close(), |inner, _| add(close(), inner))
    }

    fn shape(expr: &HtfExpr) -> Result<HtfShape, HtfShapeError> {
        htf_expr_shape(expr, &[], 0)
    }

    #[test]
    fn slot_and_stack_limits_are_inclusive() {
        assert_eq!(shape(&sum((0..16).map(sma))).unwrap().ta_slots, 16);
        assert_eq!(
            shape(&sum((0..17).map(sma))),
            Err(HtfShapeError::TaSlots(17))
        );
        assert_eq!(shape(&sum((0..16).map(history))).unwrap().history_slots, 16);
        assert_eq!(
            shape(&sum((0..17).map(history))),
            Err(HtfShapeError::HistorySlots(17))
        );
        assert_eq!(shape(&nested(32)).unwrap().max_stack, 32);
        assert_eq!(shape(&nested(33)), Err(HtfShapeError::Stack(33)));
    }

    #[test]
    fn the_payload_limit_counts_the_header_and_every_timeframe_option() {
        // `n` closes summed encode to 2n - 1 words, plus the header word.
        let closes = |n: usize| sum((0..n).map(|_| close()));
        let words = |expr: &HtfExpr, options: usize| {
            htf_expr_shape(expr, &[], options).map(|shape| 1 + options + shape.program.len() / 8)
        };
        assert_eq!(words(&closes(127), 0), Ok(254));
        assert_eq!(words(&closes(127), 1), Ok(255));
        assert_eq!(
            htf_expr_shape(&closes(127), &[], 2),
            Err(HtfShapeError::PayloadWords(256))
        );
        assert_eq!(
            htf_expr_shape(&closes(128), &[], 0),
            Err(HtfShapeError::PayloadWords(256))
        );
        assert_eq!(check_htf_payload(254, 0), Ok(()));
        assert_eq!(
            check_htf_payload(255, 0),
            Err(HtfShapeError::PayloadWords(256))
        );
    }

    #[test]
    fn each_node_the_evaluator_lacks_is_named() {
        let boxed = || Box::new(close());
        let cases = [
            (HtfExpr::BoolResult(boxed()), HtfUnsupportedNode::BoolResult),
            (HtfExpr::BarstateIslast, HtfUnsupportedNode::BarstateIslast),
            (
                HtfExpr::BarstateIsRealtime,
                HtfUnsupportedNode::BarstateIsRealtime,
            ),
            (
                HtfExpr::HistoryInput {
                    history_slot: 0,
                    offset: crate::HtfHistoryOffset::InputInt {
                        input: 0,
                        default: 1,
                    },
                    source: boxed(),
                },
                HtfUnsupportedNode::HistoryInput,
            ),
            (
                HtfExpr::EnumSelect {
                    input: 0,
                    index: 0,
                    when_equal: boxed(),
                    otherwise: None,
                },
                HtfUnsupportedNode::EnumSelect,
            ),
        ];
        for (expr, node) in cases {
            // Wherever it sits in the tree.
            assert_eq!(shape(&add(close(), expr)), Err(HtfShapeError::Node(node)));
        }
    }

    #[test]
    fn other_refusals_name_their_cause() {
        assert_eq!(
            shape(&HtfExpr::Const(f64::NAN)),
            Err(HtfShapeError::NaLiteral)
        );
        assert_eq!(
            shape(&HtfExpr::Source(BuiltinSeries::BarIndex)),
            Err(HtfShapeError::Series(BuiltinSeries::BarIndex))
        );
        assert_eq!(
            shape(&HtfExpr::Ta {
                func: TaFunc::Stdev,
                ta_slot: 0,
                length: 5,
                source: Box::new(close()),
            }),
            Err(HtfShapeError::TaFunction(TaFunc::Stdev))
        );
        assert_eq!(
            shape(&HtfExpr::Ta {
                func: TaFunc::Sma,
                ta_slot: 0,
                length: 100_001,
                source: Box::new(close()),
            }),
            Err(HtfShapeError::TaLength {
                func: TaFunc::Sma,
                length: 100_001,
                min: 1
            })
        );
        assert_eq!(
            shape(&HtfExpr::InputSource { input: 3 }),
            Err(HtfShapeError::UndeclaredInput { input: 3 })
        );
        // No message opens the way the Optimizer reads a compiler defect.
        for error in [
            HtfShapeError::NaLiteral,
            HtfShapeError::TaSlots(17),
            HtfShapeError::PayloadWords(256),
            HtfShapeError::Node(HtfUnsupportedNode::BoolResult),
        ] {
            let text = error.to_string();
            for opening in [
                "type conflict: ",
                "program failed validation: ",
                "irreducible control flow",
                "AOT supports single-function programs",
                "program has no functions",
                "CSIL version ",
            ] {
                assert!(!text.starts_with(opening), "{text}");
            }
        }
    }
}
