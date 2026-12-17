//! `timeframe.period` and `timeframe.main_period` compared with strings the
//! module knows when it is built ([`super::ChartSite::PeriodHandle`]).
//!
//! The interpreter's period is the request's `timeframe` text, trimmed and
//! otherwise unchanged, and `==` / `!=` compare raw bytes, false for both
//! when either side is `na`. The module compares known strings as canonical
//! constant-pool handles (`body.rs`, `canonical_string_cmp`). A served
//! period read loads a handle the runtime picks from a match table built
//! here (`runtime/src/period.rs`): the handle of the table entry whose text
//! equals the trimmed request text byte for byte, or −2, which is neither
//! `na` (`NA_STR`, −1) nor any pool handle (never negative).
//!
//! That is the interpreter's comparison exactly when every value the other
//! side can hold is either a table entry or a period read itself. The table
//! is the union of what the other operands of the read's comparisons can
//! hold ([`super::known_string_handles`]), or the whole pool when one of
//! them is not known that way. Two period reads load the same value, so
//! they compare equal, as the same text does.
//!
//! A read is served only when every use of it, through `Dup`, slots and
//! their history, is such a comparison or a `Pop`. The flow is rerun with
//! the reads that fail that check left unknown, until no more fail
//! ([`StandaloneWasmProjection::finish_with`]), so a read the module does not
//! serve makes no other string look known, and the build refuses it with
//! the same message as before.

use super::kernel::{FlowInput, FlowState, ResultCanon, ValueFact};
use super::{known_string_handles, operands_at, StandaloneWasmProjection};
use crate::analysis::{Analysis, VTy};
use crate::AotError;
use pinewasm_csil::{CsilInstr, CsilProgram};
use pinewasm_hir::BuiltinSeries;
use std::collections::{BTreeMap, BTreeSet};

/// Whether `instr` reads the chart's period on the current bar.
fn is_period_read(instr: &CsilInstr) -> bool {
    matches!(
        instr,
        CsilInstr::ReadBuiltin {
            source: BuiltinSeries::TimeframePeriod | BuiltinSeries::TimeframeMainPeriod,
            offset: 0,
        }
    )
}

/// Every current-bar period read typed as a string: where serving starts.
pub(super) fn candidates(program: &CsilProgram, analysis: &Analysis) -> BTreeSet<usize> {
    program
        .main()
        .code
        .iter()
        .enumerate()
        .filter(|&(pc, instr)| {
            is_period_read(instr)
                && analysis.result_tys.get(pc).map(Vec::as_slice) == Some(&[VTy::Str][..])
        })
        .map(|(pc, _)| pc)
        .collect()
}

/// Marks the projection's period reads as known strings in the kernel's
/// result table.
pub(super) fn mark_known(results: &mut [Vec<ResultCanon>], projection: &StandaloneWasmProjection) {
    for &pc in &projection.period_reads {
        if let Some(result) = results.get_mut(pc) {
            *result = vec![ResultCanon::Yes];
        }
    }
}

/// The reads of [`StandaloneWasmProjection::period_reads`] that the
/// converged flow lets the module serve, and the match table they need.
#[derive(Debug, Default)]
pub(super) struct PeriodFacts {
    pub served: BTreeSet<usize>,
    pub table: BTreeMap<u32, String>,
}

impl PeriodFacts {
    pub(super) fn build(
        program: &CsilProgram,
        input: &FlowInput,
        state: &FlowState,
        projection: &StandaloneWasmProjection,
    ) -> Result<Self, AotError> {
        let code = &program.main().code;
        let mut facts = Self::default();
        if projection.period_reads.is_empty() {
            return Ok(facts);
        }
        let compared = |pc: usize| {
            matches!(code.get(pc), Some(CsilInstr::CmpEq | CsilInstr::CmpNe))
                && state.cmp_ok.get(pc).copied().unwrap_or(false)
        };
        let mut comparisons = BTreeSet::new();
        for &read in &projection.period_reads {
            let uses = state.uses.get(read).map(Vec::as_slice).unwrap_or_default();
            let servable = uses
                .iter()
                .all(|&pc| matches!(code.get(pc), Some(CsilInstr::Pop)) || compared(pc));
            if servable {
                facts.served.insert(read);
                comparisons.extend(uses.iter().copied().filter(|&pc| compared(pc)));
            }
        }
        if facts.served != projection.period_reads {
            // The caller reruns the flow without the others first.
            return Ok(facts);
        }
        let mut handles = BTreeSet::new();
        let mut whole_pool = false;
        'comparisons: for pc in comparisons {
            let Some(operands) = operands_at(input, state, pc).map_err(super::flow_error)? else {
                continue;
            };
            for operand in operands {
                for &producer in &operand.producers {
                    if projection.period_reads.contains(&producer) {
                        continue;
                    }
                    let single = ValueFact {
                        producers: vec![producer],
                        canonical_string: operand.canonical_string,
                    };
                    let known =
                        known_string_handles(single, code, input, state, projection, &mut handles)
                            .map_err(super::flow_error)?;
                    if !known {
                        whole_pool = true;
                        break 'comparisons;
                    }
                }
            }
        }
        if whole_pool {
            handles.clear();
            let mut seen = BTreeSet::new();
            for (handle, text) in program.constants.iter().enumerate() {
                if seen.insert(text.as_str()) {
                    handles.insert(handle as u32);
                }
            }
        }
        facts.table = handles
            .into_iter()
            .filter_map(|handle| {
                let text = program.constants.get(handle as usize)?;
                can_match(text).then(|| (handle, text.clone()))
            })
            .collect();
        Ok(facts)
    }
}

/// Whether a trimmed request timeframe can equal `text`. The runtime takes
/// only ASCII text without escapes (`calendar::chart_timeframe`), so its raw
/// bytes hold no backslash and no other byte, and trimming leaves no space
/// at either end. Leaving out what can never match changes no result.
fn can_match(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii() && byte != b'\\')
        && !text.starts_with(' ')
        && !text.ends_with(' ')
}

impl StandaloneWasmProjection {
    /// [`Self::period_table`] as the runtime reads it ([`table_bytes`]).
    pub(crate) fn period_table_bytes(&self) -> Vec<u8> {
        table_bytes(&self.period_table)
    }
}

/// The match table as the runtime reads it: per entry, the handle and the
/// text's length as little-endian `u32`s, then the text.
fn table_bytes(table: &BTreeMap<u32, String>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (handle, text) in table {
        bytes.extend_from_slice(&handle.to_le_bytes());
        bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
        bytes.extend_from_slice(text.as_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::{can_match, table_bytes};
    use std::collections::BTreeMap;

    #[test]
    fn only_text_a_trimmed_ascii_timeframe_can_equal_is_kept() {
        for text in ["", "1D", "D", "60", "1 D", "x\"y"] {
            assert!(can_match(text), "{text:?}");
        }
        for text in [" 1D", "1D ", " ", "1\\D", "é", "1D\u{3000}"] {
            assert!(!can_match(text), "{text:?}");
        }
    }

    #[test]
    fn the_table_encoding() {
        let table: BTreeMap<u32, String> = [(3, "1D".to_string()), (9, String::new())].into();
        assert_eq!(
            table_bytes(&table),
            [3, 0, 0, 0, 2, 0, 0, 0, b'1', b'D', 9, 0, 0, 0, 0, 0, 0, 0]
        );
    }
}
