//! History observer and operand-specialization loops used by the lowering.
//! Generic lookup keeps `HashMap`'s behavior at the adapter boundary;
//! it does not build a second override table or change iteration order.
use crate::{history, CsilFunction, CsilInstr};
use pinewasm_hir::TaInputTarget;
use std::collections::HashMap;

pub(crate) trait Lookup {
    fn value(&self, target: TaInputTarget) -> Option<i64>;
}

#[inline]
fn lookup_ta_override<S: std::hash::BuildHasher>(
    values: &HashMap<TaInputTarget, i64, S>,
    target: TaInputTarget,
) -> Option<i64> {
    values.get(&target).copied()
}

impl<S: std::hash::BuildHasher> Lookup for HashMap<TaInputTarget, i64, S> {
    #[inline]
    fn value(&self, target: TaInputTarget) -> Option<i64> {
        lookup_ta_override(self, target)
    }
}

/// One instruction's read of a TA input target. `CallTa` names only its
/// state, so it reads every parameter target of that state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaTargetRead {
    /// `WindowMean { slot, .. }`.
    Sma { slot: u32 },
    /// `ReadUserSlot { slot, offset }` with a nonzero offset.
    Change { slot: u32 },
    /// `CallTa { state }`.
    StateUser { state: u32 },
}

impl TaTargetRead {
    /// Whether this read uses `target`.
    #[cfg(test)]
    pub(crate) fn reads(self, target: TaInputTarget) -> bool {
        match (self, target) {
            (TaTargetRead::Sma { slot }, TaInputTarget::Sma { slot: target }) => slot == target,
            (TaTargetRead::Change { slot }, TaInputTarget::Change { slot: target }) => {
                slot == target
            }
            (TaTargetRead::StateUser { state }, TaInputTarget::State { state: target, .. }) => {
                state == target
            }
            _ => false,
        }
    }
}

/// The single classifier of instructions that read a TA input target. The
/// run-start specializer, the history observer, the validator's binding
/// scans and the unused-formula drop all use it, so they cannot disagree
/// about which instruction reads a target.
pub(crate) fn ta_target_read(instr: &CsilInstr) -> Option<TaTargetRead> {
    match instr {
        CsilInstr::WindowMean { slot, .. } => Some(TaTargetRead::Sma { slot: *slot }),
        CsilInstr::ReadUserSlot { slot, offset } => {
            if *offset != 0 {
                Some(TaTargetRead::Change { slot: *slot })
            } else {
                None
            }
        }
        CsilInstr::CallTa { state } => Some(TaTargetRead::StateUser { state: *state }),
        _ => None,
    }
}

pub(crate) fn observer<L: Lookup>(instr: &CsilInstr, values: &L) -> Option<history::DepthObserver> {
    let read = ta_target_read(instr);
    match instr {
        CsilInstr::ReadUserSlot { offset, .. } => {
            let change = match read {
                Some(TaTargetRead::Change { slot }) => values
                    .value(TaInputTarget::Change { slot })
                    .map(history::ta_override_u32),
                _ => None,
            };
            Some(history::DepthObserver::ReadUserSlot {
                offset: *offset,
                change,
            })
        }
        CsilInstr::WindowMean { length, .. } => Some(history::DepthObserver::WindowMean {
            length: *length,
            sma: match read {
                Some(TaTargetRead::Sma { slot }) => values
                    .value(TaInputTarget::Sma { slot })
                    .map(history::ta_override_u32),
                _ => None,
            },
        }),
        // Change needs both endpoints, including the one MAX_WINDOW_LENGTH
        // full bars before this one. No input override applies to its lag.
        // The `ta.valuewhen` tags read the same endpoint of an int or bool.
        CsilInstr::WindowStatisticDynamic {
            func:
                pinewasm_hir::TaFunc::Change
                | pinewasm_hir::TaFunc::ValueWhen
                | pinewasm_hir::TaFunc::ValueWhenInt
                | pinewasm_hir::TaFunc::ValueWhenBool,
            ..
        } => Some(history::DepthObserver::ReadUserSlot {
            offset: crate::MAX_WINDOW_LENGTH,
            change: None,
        }),
        // WMA, momentum, ROC, extrema and pivots use per-site rings.
        // They read only the current cell of each slot on all tiers.
        // WindowMeanDynamic keeps its observer although it also has a ring.
        CsilInstr::WindowStatisticDynamic {
            func: pinewasm_hir::TaFunc::Wma | pinewasm_hir::TaFunc::Mom | pinewasm_hir::TaFunc::Roc,
            ..
        }
        | CsilInstr::WindowExtremumDynamic { .. }
        | CsilInstr::WindowPivotDynamic { .. } => None,
        CsilInstr::WindowMeanDynamic { .. } | CsilInstr::WindowStatisticDynamic { .. } => {
            Some(history::DepthObserver::DynamicWindow)
        }
        _ => None,
    }
}

// End the optional branch before borrowing the destination Vec for push.
// Keeping this join outside the walk also makes its receiver call uniform.
#[inline]
fn append_observer(
    result: &mut Vec<history::DepthObserver>,
    observation: Option<history::DepthObserver>,
) {
    let item = match observation {
        None => return,
        Some(item) => item,
    };
    result.push(item);
}

pub(crate) fn observers<L: Lookup>(
    functions: &[CsilFunction],
    values: &L,
) -> Vec<history::DepthObserver> {
    let mut result = Vec::new();
    let mut f = 0;
    while f < functions.len() {
        let mut i = 0;
        while i < functions[f].code.len() {
            let observation = observer(&functions[f].code[i], values);
            append_observer(&mut result, observation);
            i += 1;
        }
        f += 1;
    }
    result
}

/// The user slot that supplies a read or window instruction. For a window
/// that reads only the current cell, [`observer`] returns `None` and the
/// slot depth stays unchanged.
pub(crate) fn history_read_slot(instr: &CsilInstr) -> Option<u32> {
    match instr {
        CsilInstr::ReadUserSlotDynamic { slot } => Some(*slot),
        CsilInstr::ReadUserSlot { slot, .. }
        | CsilInstr::WindowMean { slot, .. }
        | CsilInstr::WindowMeanDynamic { slot }
        | CsilInstr::WindowExtremumDynamic { slot, .. }
        | CsilInstr::WindowStatisticDynamic { slot, .. }
        | CsilInstr::WindowPivotDynamic { slot, .. } => Some(*slot),
        _ => None,
    }
}

/// The deepest history each user slot's own reads reach, by the same
/// classifier as the program-wide depth ([`observer`] folded by
/// `history::observer_depth`; `ReadUserSlotDynamic` reaches
/// `history::history_depth_base(max_bars_back, true)`). A slot no
/// instruction reads back gets `0`. The program-wide depth is the largest of
/// these and its own base, so no slot's depth exceeds it.
pub(crate) fn slot_history_depths<L: Lookup>(
    functions: &[CsilFunction],
    slots: usize,
    max_bars_back: u32,
    values: &L,
) -> Vec<u32> {
    let mut depths = vec![0_u32; slots];
    let mut f = 0;
    while f < functions.len() {
        let mut i = 0;
        while i < functions[f].code.len() {
            let instr = &functions[f].code[i];
            i += 1;
            let Some(slot) = history_read_slot(instr) else {
                continue;
            };
            let Some(entry) = depths.get_mut(slot as usize) else {
                continue;
            };
            *entry = match (instr, observer(instr, values)) {
                (CsilInstr::ReadUserSlotDynamic { .. }, _) => {
                    (*entry).max(history::history_depth_base(max_bars_back, true))
                }
                (_, Some(observation)) => history::observer_depth(*entry, observation),
                (_, None) => *entry,
            };
        }
        f += 1;
    }
    depths
}

/// Whether any instruction reads a user slot at a runtime offset
/// (`ReadUserSlotDynamic`), the only read `max_bars_back` bounds.
pub(crate) fn reads_slot_dynamically(functions: &[CsilFunction]) -> bool {
    let mut f = 0;
    while f < functions.len() {
        let mut i = 0;
        while i < functions[f].code.len() {
            if matches!(functions[f].code[i], CsilInstr::ReadUserSlotDynamic { .. }) {
                return true;
            }
            i += 1;
        }
        f += 1;
    }
    false
}

pub(crate) fn specialize_code<L: Lookup>(code: &mut [CsilInstr], values: &L) {
    let mut i = 0;
    while i < code.len() {
        let read = ta_target_read(&code[i]);
        match (read, &mut code[i]) {
            (Some(TaTargetRead::Sma { slot }), CsilInstr::WindowMean { length, .. }) => {
                if let Some(value) = values.value(TaInputTarget::Sma { slot }) {
                    // Outside validated input bounds the cast truncates, by design.
                    *length = value as u32;
                }
            }
            (Some(TaTargetRead::Change { slot }), CsilInstr::ReadUserSlot { offset, .. }) => {
                if let Some(value) = values.value(TaInputTarget::Change { slot }) {
                    *offset = value as u32;
                }
            }
            // State parameters are applied to `ta_states` by `set_ta_inputs`.
            _ => {}
        }
        i += 1;
    }
}

pub(crate) fn specialize_functions<L: Lookup>(functions: &mut [CsilFunction], values: &L) {
    let mut f = 0;
    while f < functions.len() {
        specialize_code(&mut functions[f].code, values);
        if let Some(reference) = &mut functions[f].budget_reference {
            specialize_code(&mut reference.code, values);
        }
        f += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BudgetReference, F64Bits};
    use pinewasm_hir::TaFunc;
    use std::cell::RefCell;

    #[derive(Default)]
    struct ConstantHasher;

    impl std::hash::Hasher for ConstantHasher {
        fn finish(&self) -> u64 {
            0
        }

        fn write(&mut self, _bytes: &[u8]) {}
    }

    fn function(code: Vec<CsilInstr>, reference: Option<Vec<CsilInstr>>) -> CsilFunction {
        CsilFunction {
            name: "preserve".into(),
            code,
            source_map: vec![],
            max_stack: 17,
            budget_reference: reference.map(|code| BudgetReference {
                version: 2,
                code,
                source_map: vec![],
                max_stack: 19,
            }),
        }
    }

    // Plain re-implementation of the match and iterator loops, used by the differential test.
    fn observers_plain(
        functions: &[CsilFunction],
        values: &HashMap<TaInputTarget, i64>,
    ) -> Vec<history::DepthObserver> {
        let resolve = |target| values.get(&target).map(|v| history::ta_override_u32(*v));
        let mut out = Vec::new();
        for f in functions {
            for instr in &f.code {
                match instr {
                    CsilInstr::ReadUserSlot { slot, offset } => {
                        out.push(history::DepthObserver::ReadUserSlot {
                            offset: *offset,
                            change: if *offset == 0 {
                                None
                            } else {
                                resolve(TaInputTarget::Change { slot: *slot })
                            },
                        });
                    }
                    CsilInstr::WindowMean { slot, length } => {
                        out.push(history::DepthObserver::WindowMean {
                            length: *length,
                            sma: resolve(TaInputTarget::Sma { slot: *slot }),
                        });
                    }
                    CsilInstr::WindowStatisticDynamic {
                        func:
                            TaFunc::Change
                            | TaFunc::ValueWhen
                            | TaFunc::ValueWhenInt
                            | TaFunc::ValueWhenBool,
                        ..
                    } => out.push(history::DepthObserver::ReadUserSlot {
                        offset: crate::MAX_WINDOW_LENGTH,
                        change: None,
                    }),
                    CsilInstr::WindowStatisticDynamic {
                        func: TaFunc::Wma | TaFunc::Mom | TaFunc::Roc,
                        ..
                    }
                    | CsilInstr::WindowExtremumDynamic { .. }
                    | CsilInstr::WindowPivotDynamic { .. } => {}
                    CsilInstr::WindowMeanDynamic { .. }
                    | CsilInstr::WindowStatisticDynamic { .. } => {
                        out.push(history::DepthObserver::DynamicWindow);
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn baseline_code(code: &mut [CsilInstr], values: &HashMap<TaInputTarget, i64>) {
        for instr in code {
            match instr {
                CsilInstr::WindowMean { slot, length } => {
                    if let Some(v) = values.get(&TaInputTarget::Sma { slot: *slot }) {
                        *length = *v as u32;
                    }
                }
                CsilInstr::ReadUserSlot { slot, offset } if *offset != 0 => {
                    if let Some(v) = values.get(&TaInputTarget::Change { slot: *slot }) {
                        *offset = *v as u32;
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn append_observer_preserves_none_capacity_and_some_order() {
        let mut values = Vec::with_capacity(4);
        let capacity = values.capacity();
        append_observer(&mut values, None);
        assert!(values.is_empty());
        assert_eq!(values.capacity(), capacity);
        append_observer(&mut values, Some(history::DepthObserver::DynamicWindow));
        append_observer(&mut values, None);
        append_observer(
            &mut values,
            Some(history::DepthObserver::ReadUserSlot {
                offset: 7,
                change: None,
            }),
        );
        assert_eq!(
            values,
            vec![
                history::DepthObserver::DynamicWindow,
                history::DepthObserver::ReadUserSlot {
                    offset: 7,
                    change: None
                }
            ]
        );
        assert_eq!(values.capacity(), capacity);
    }

    #[test]
    fn differential_boundaries_and_all_function_paths() {
        for literal in [0, 1, 100000, u32::MAX] {
            for value in [
                None,
                Some(-1),
                Some(0),
                Some(1),
                Some(100000),
                Some(u32::MAX as i64),
                Some(u32::MAX as i64 + 1),
                Some(i64::MIN),
                Some(i64::MAX),
            ] {
                let mut values = HashMap::new();
                if let Some(v) = value {
                    values.insert(TaInputTarget::Sma { slot: 4 }, v);
                    values.insert(TaInputTarget::Change { slot: 4 }, v);
                }
                values.insert(TaInputTarget::Sma { slot: 5 }, 7);
                values.insert(
                    TaInputTarget::State {
                        state: 999,
                        param: 999,
                    },
                    123,
                );
                let code = vec![
                    CsilInstr::ReadUserSlot {
                        slot: 4,
                        offset: literal,
                    },
                    CsilInstr::WindowMean {
                        slot: 4,
                        length: literal,
                    },
                    CsilInstr::WindowMeanDynamic { slot: 4 },
                    CsilInstr::WindowExtremumDynamic {
                        slot: 4,
                        highest: false,
                    },
                    CsilInstr::WindowStatisticDynamic {
                        slot: 4,
                        func: TaFunc::Median,
                    },
                    CsilInstr::WindowStatisticDynamic {
                        slot: 4,
                        func: TaFunc::Wma,
                    },
                    CsilInstr::PushF64(F64Bits::new(f64::from_bits(0x8000000000000000))),
                    CsilInstr::Return,
                ];
                let functions = vec![
                    function(vec![], None),
                    function(code.clone(), Some(code)),
                    function(
                        vec![CsilInstr::WindowMean { slot: 5, length: 2 }],
                        Some(vec![]),
                    ),
                ];
                assert_eq!(
                    observers(&functions, &values),
                    observers_plain(&functions, &values)
                );
                let mut expected = functions.clone();
                for f in &mut expected {
                    baseline_code(&mut f.code, &values);
                    if let Some(r) = &mut f.budget_reference {
                        baseline_code(&mut r.code, &values);
                    }
                }
                let mut actual = functions;
                specialize_functions(&mut actual, &values);
                assert_eq!(actual, expected);
                let CsilInstr::PushF64(bits) = actual[1].code[6] else {
                    panic!("float payload arm changed")
                };
                assert_eq!(bits.to_bits(), 0x8000000000000000);
                assert_eq!(actual[1].name, "preserve");
                assert_eq!(actual[1].max_stack, 17);
                assert_eq!(actual[1].budget_reference.as_ref().unwrap().max_stack, 19);
                assert_eq!(
                    history::history_depth_scan(2, &observers(&actual, &HashMap::new())),
                    history::history_depth_scan(2, &observers_plain(&expected, &HashMap::new()))
                );
            }
        }
        assert!(observers(&[], &HashMap::new()).is_empty());
    }

    struct Spy {
        calls: RefCell<Vec<TaInputTarget>>,
    }
    impl Lookup for Spy {
        fn value(&self, target: TaInputTarget) -> Option<i64> {
            self.calls.borrow_mut().push(target);
            Some(match target {
                TaInputTarget::Sma { .. } => 6,
                _ => 3,
            })
        }
    }

    #[test]
    fn runtime_pivot_and_extremum_windows_observe_no_slot_history() {
        let values = HashMap::new();
        for high in [false, true] {
            assert_eq!(
                observer(&CsilInstr::WindowPivotDynamic { slot: 0, high }, &values),
                None
            );
            assert_eq!(
                observer(
                    &CsilInstr::WindowExtremumDynamic {
                        slot: 0,
                        highest: high
                    },
                    &values
                ),
                None
            );
        }
    }

    #[test]
    fn runtime_wma_window_observes_no_slot_history() {
        let values = HashMap::new();
        assert_eq!(
            observer(
                &CsilInstr::WindowStatisticDynamic {
                    slot: 0,
                    func: TaFunc::Wma,
                },
                &values,
            ),
            None
        );
        assert_eq!(
            observer(
                &CsilInstr::WindowStatisticDynamic {
                    slot: 0,
                    func: TaFunc::Median,
                },
                &values,
            ),
            Some(history::DepthObserver::DynamicWindow)
        );
    }

    #[test]
    fn zero_offset_and_target_kind_controls() {
        let spy = Spy {
            calls: RefCell::new(vec![]),
        };
        let zero = CsilInstr::ReadUserSlot { slot: 4, offset: 0 };
        assert_eq!(
            observer(&zero, &spy),
            Some(history::DepthObserver::ReadUserSlot {
                offset: 0,
                change: None
            })
        );
        let mut code = vec![
            zero,
            CsilInstr::WindowMean { slot: 4, length: 1 },
            CsilInstr::ReadUserSlot { slot: 4, offset: 2 },
        ];
        specialize_code(&mut code, &spy);
        assert_eq!(
            *spy.calls.borrow(),
            vec![
                TaInputTarget::Sma { slot: 4 },
                TaInputTarget::Change { slot: 4 }
            ]
        );
        assert_eq!(
            code,
            vec![
                CsilInstr::ReadUserSlot { slot: 4, offset: 0 },
                CsilInstr::WindowMean { slot: 4, length: 6 },
                CsilInstr::ReadUserSlot { slot: 4, offset: 3 }
            ]
        );
    }

    #[test]
    fn hashmap_lookup_preserves_signed_values_missing_entries_and_map_state() {
        let min_target = TaInputTarget::Sma { slot: 1 };
        let negative_target = TaInputTarget::Change { slot: 2 };
        let max_target = TaInputTarget::State { state: 3, param: 4 };
        let absent_target = TaInputTarget::Sma { slot: 5 };
        let values = HashMap::from([
            (min_target, i64::MIN),
            (negative_target, -1),
            (max_target, i64::MAX),
        ]);
        let before = values.clone();

        assert_eq!(lookup_ta_override(&values, min_target), Some(i64::MIN));
        assert_eq!(values.value(negative_target), Some(-1));
        assert_eq!(values.value(max_target), Some(i64::MAX));
        assert_eq!(lookup_ta_override(&values, absent_target), None);
        assert_eq!(values, before);
    }

    #[test]
    fn hashmap_lookup_survives_forced_hash_collisions_and_separates_target_tags() {
        type CollidingMap =
            HashMap<TaInputTarget, i64, std::hash::BuildHasherDefault<ConstantHasher>>;

        let sma = TaInputTarget::Sma { slot: 7 };
        let change = TaInputTarget::Change { slot: 7 };
        let state = TaInputTarget::State { state: 7, param: 1 };
        let mut values = CollidingMap::default();
        values.insert(sma, i64::MIN);
        values.insert(change, -1);
        values.insert(state, i64::MAX);

        assert_eq!(lookup_ta_override(&values, sma), Some(i64::MIN));
        assert_eq!(lookup_ta_override(&values, change), Some(-1));
        assert_eq!(lookup_ta_override(&values, state), Some(i64::MAX));
        assert_eq!(
            lookup_ta_override(&values, TaInputTarget::Sma { slot: 8 }),
            None
        );
    }

    #[test]
    fn planner_ignores_reference_and_checked_cast_differs_from_patch() {
        let values = HashMap::from([(TaInputTarget::Sma { slot: 4 }, 4294967296)]);
        let mut functions = vec![function(
            vec![CsilInstr::WindowMean { slot: 4, length: 2 }],
            Some(vec![CsilInstr::ReadUserSlot {
                slot: 8,
                offset: 999,
            }]),
        )];
        assert_eq!(
            observers(&functions, &values),
            vec![history::DepthObserver::WindowMean {
                length: 2,
                sma: Some(u32::MAX)
            }]
        );
        specialize_functions(&mut functions, &values);
        assert_eq!(
            functions[0].code,
            vec![CsilInstr::WindowMean { slot: 4, length: 0 }]
        );
        assert_eq!(
            functions[0].budget_reference.as_ref().unwrap().code,
            vec![CsilInstr::ReadUserSlot {
                slot: 8,
                offset: 999
            }]
        );
    }

    /// Independent specification of how far back each instruction reads a
    /// user slot: `Some((slot, reach))` for every instruction that names a
    /// user slot's history, `None` for every other one. The match has no
    /// wildcard, so a new instruction does not compile here until it is
    /// classified.
    fn slot_reach(
        instr: &CsilInstr,
        max_bars_back: u32,
        values: &HashMap<TaInputTarget, i64>,
    ) -> Option<(u32, u32)> {
        use CsilInstr as I;
        let resolve = |target| values.get(&target).map(|v| history::ta_override_u32(*v));
        match instr {
            I::ReadUserSlot { slot, offset } => Some((
                *slot,
                if *offset == 0 {
                    0
                } else {
                    resolve(TaInputTarget::Change { slot: *slot }).unwrap_or(*offset)
                },
            )),
            I::ReadUserSlotDynamic { slot } => Some((*slot, max_bars_back.max(1))),
            I::WindowMean { slot, length } => Some((
                *slot,
                resolve(TaInputTarget::Sma { slot: *slot })
                    .unwrap_or(*length)
                    .saturating_sub(1),
            )),
            I::WindowStatisticDynamic {
                func:
                    TaFunc::Change | TaFunc::ValueWhen | TaFunc::ValueWhenInt | TaFunc::ValueWhenBool,
                slot,
            } => Some((*slot, crate::MAX_WINDOW_LENGTH)),
            I::WindowStatisticDynamic {
                func: TaFunc::Wma | TaFunc::Mom | TaFunc::Roc,
                ..
            }
            | I::WindowExtremumDynamic { .. }
            | I::WindowPivotDynamic { .. } => None,
            I::WindowMeanDynamic { slot } | I::WindowStatisticDynamic { slot, .. } => {
                Some((*slot, crate::MAX_DYNAMIC_WINDOW_DEPTH))
            }
            // Current-cell only: a store, the written flag, and the
            // run-time `ta.ema` (its `slot` is an EMA state, not a series).
            I::StoreUserSlotCurrent { .. }
            | I::JumpIfSlotWritten { .. }
            | I::EmaSimpleDynamic { .. } => None,
            I::PushNa
            | I::PushBool(..)
            | I::PushI64(..)
            | I::PushF64(..)
            | I::PushStr(..)
            | I::PushColor { .. }
            | I::Dup
            | I::Pop
            | I::ReadBuiltin { .. }
            | I::ReadBuiltinDynamic { .. }
            | I::ReadInput { .. }
            | I::ReadDynamicSecurity { .. }
            | I::ReadDynamicRequest { .. }
            | I::ReadSecurity { .. }
            | I::ReadSecurityExpr { .. }
            | I::ReadRequestProgram { .. }
            | I::ReadRequest { .. }
            | I::BuildFootprint { .. }
            | I::BuildFootprintRows { .. }
            | I::ReadSecurityLowerTf { .. }
            | I::ReadLowerTfProgram { .. }
            | I::ReadPivotLevels { .. }
            | I::BuildFootprintRequest
            | I::CallPivotPointLevels { .. }
            | I::ReadTimeTf { .. }
            | I::FootprintRowByPrice
            | I::CallPure { .. }
            | I::CallCollection { .. }
            | I::CallTa { .. }
            | I::IntAdd
            | I::IntSub
            | I::IntMul
            | I::IntDiv
            | I::PineIntDiv
            | I::IntRem
            | I::IntNeg
            | I::F64Add
            | I::F64Sub
            | I::F64Mul
            | I::F64Div
            | I::F64Rem
            | I::F64Neg
            | I::IntToF64
            | I::StrConcat
            | I::Select
            | I::CmpGt
            | I::CmpGe
            | I::CmpLt
            | I::CmpLe
            | I::CmpEq
            | I::CmpNe
            | I::BoolAnd
            | I::BoolOr
            | I::BoolNot
            | I::Jump { .. }
            | I::JumpIfFalse { .. }
            | I::JumpIfExact { .. }
            | I::PlotF64 { .. }
            | I::PlotStyledF64 { .. }
            | I::VisualColor { .. }
            | I::FillColor { .. }
            | I::LimitRequest { .. }
            | I::RuntimeError
            | I::NewObject { .. }
            | I::CopyObject { .. }
            | I::GetField { .. }
            | I::SetField { .. }
            | I::RegisterDrawing { .. }
            | I::ReadDrawingsAll { .. }
            | I::DeleteDrawing { .. }
            | I::SetCell { .. }
            | I::ClearCells
            | I::MergeCells
            | I::Log { .. }
            | I::Alert
            | I::AlertCondition
            | I::Order { .. }
            | I::Return => None,
        }
    }

    /// Every instruction that reads a user slot at a nonzero offset is
    /// covered by its own slot's depth, the depth is exactly the deepest such
    /// read, no other slot is charged for it, and no slot's depth exceeds the
    /// program-wide depth from the same observers.
    #[test]
    fn slot_history_depths_cover_every_backward_slot_read() {
        let slot_reads = |slot: u32| {
            let mut out = vec![
                CsilInstr::ReadUserSlot { slot, offset: 0 },
                CsilInstr::ReadUserSlot { slot, offset: 1 },
                CsilInstr::ReadUserSlot { slot, offset: 7 },
                CsilInstr::ReadUserSlot { slot, offset: 300 },
                CsilInstr::ReadUserSlotDynamic { slot },
                CsilInstr::StoreUserSlotCurrent { slot },
                CsilInstr::JumpIfSlotWritten { slot, target: 0 },
                CsilInstr::WindowMean { slot, length: 1 },
                CsilInstr::WindowMean { slot, length: 20 },
                CsilInstr::WindowMeanDynamic { slot },
                CsilInstr::WindowExtremumDynamic {
                    slot,
                    highest: true,
                },
                CsilInstr::EmaSimpleDynamic { slot },
            ];
            for func in [
                TaFunc::Wma,
                TaFunc::Median,
                TaFunc::Stdev,
                TaFunc::Change,
                TaFunc::Mom,
                TaFunc::Roc,
                TaFunc::ValueWhen,
                TaFunc::ValueWhenInt,
                TaFunc::ValueWhenBool,
            ] {
                out.push(CsilInstr::WindowStatisticDynamic { slot, func });
            }
            out
        };
        let overrides = [
            HashMap::new(),
            HashMap::from([
                (TaInputTarget::Change { slot: 0 }, 40),
                (TaInputTarget::Sma { slot: 0 }, 90),
            ]),
            HashMap::from([(TaInputTarget::Change { slot: 1 }, -1)]),
        ];
        let mut checked = 0;
        for values in &overrides {
            for max_bars_back in [0_u32, 1, 5, 4999] {
                for instr in slot_reads(0) {
                    // Slot 0 holds the read under test, slot 1 a shallow
                    // unrelated read, slot 2 nothing.
                    let code = vec![
                        instr.clone(),
                        CsilInstr::ReadUserSlot { slot: 1, offset: 2 },
                    ];
                    let functions = vec![function(code, None)];
                    let depths = slot_history_depths(&functions, 3, max_bars_back, values);
                    let want_0 = slot_reach(&instr, max_bars_back, values).map_or(0, |(s, r)| {
                        assert_eq!(s, 0, "{instr:?}");
                        r
                    });
                    let want_1 = values
                        .get(&TaInputTarget::Change { slot: 1 })
                        .map_or(2, |v| history::ta_override_u32(*v));
                    assert_eq!(depths, vec![want_0, want_1, 0], "{instr:?} {values:?}");
                    let program = history::history_depth_scan(
                        history::history_depth_base(
                            max_bars_back,
                            reads_slot_dynamically(&functions),
                        ),
                        &observers(&functions, values),
                    );
                    assert!(depths.iter().all(|&d| d <= program), "{instr:?}");
                    assert_eq!(depths.iter().copied().max().unwrap().max(1), program.max(1));
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 3 * 4 * 21);
        // Reads of a slot past the declared count charge nothing (the
        // validator rejects them before any run).
        let functions = vec![function(
            vec![CsilInstr::ReadUserSlot { slot: 9, offset: 4 }],
            None,
        )];
        assert_eq!(
            slot_history_depths(&functions, 1, 0, &HashMap::new()),
            vec![0]
        );
        // Budget-reference code is not executed and is not scanned, as for
        // the program-wide depth.
        let functions = vec![function(
            vec![],
            Some(vec![CsilInstr::ReadUserSlot { slot: 0, offset: 4 }]),
        )];
        assert_eq!(
            slot_history_depths(&functions, 1, 0, &HashMap::new()),
            vec![0]
        );
    }
}
