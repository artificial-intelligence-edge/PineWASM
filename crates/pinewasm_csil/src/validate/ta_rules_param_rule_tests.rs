//! The validator's per-declaration parameter rule agrees with the engine table.
//!
//! [`TaStateFacts::param_rule`] reads the engine's owned `rule_at` match,
//! while bounds elsewhere come from indexing the `engine_param_rules` slice.
//! The two tables are written out separately in `pinewasm_ta`, so pin their
//! agreement at every index the validator can ask for (the literal table
//! itself is pinned in `pinewasm_ta`'s contract tests).

use super::TaStateFacts;
use crate::TaFunc;
use pinewasm_hir::{TaParamRule, TaStateDecl};

#[test]
fn owned_param_rule_matches_the_engine_slice_for_every_function_and_index() {
    let mut present = 0usize;
    for func in TaFunc::ALL {
        let state = TaStateDecl {
            func,
            params: Vec::new(),
            runtime_params: 0,
        };
        let slice = func.engine_param_rules();
        for param in (0..=7u32).chain([u32::MAX - 1, u32::MAX]) {
            let rule = state.param_rule(param);
            assert_eq!(rule, slice.get(param as usize).copied(), "{func:?}/{param}");
            present += usize::from(rule.is_some());
        }
        // The declared params never change which rule applies.
        let filled = TaStateDecl {
            func,
            params: vec![i64::MIN; slice.len()],
            runtime_params: 0,
        };
        for param in 0..=4u32 {
            assert_eq!(filled.param_rule(param), state.param_rule(param));
        }
    }
    // Some functions carry rules, so the loop above is not vacuous.
    assert!(present > 0);
    assert_eq!(
        TaStateDecl {
            func: TaFunc::Linreg,
            params: Vec::new(),
            runtime_params: 0
        }
        .param_rule(1),
        Some(TaParamRule::IntRange {
            min: -100_000,
            max: 100_000
        })
    );
}
