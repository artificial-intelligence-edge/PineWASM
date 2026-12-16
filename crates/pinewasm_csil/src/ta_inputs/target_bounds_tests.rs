//! Direct tests of [`super::ta_target_bounds`], the integer kernel shared by
//! the validator and the extraction root: a state target with no rule table
//! (an out-of-range state) has no bounds, whatever its parameter.

use super::ta_target_bounds;
use crate::MAX_WINDOW_LENGTH;
use pinewasm_hir::{TaInputTarget, TaParamRule};

#[test]
fn state_target_without_a_rule_table_has_no_bounds() {
    let rules = [
        TaParamRule::Length { min: 2 },
        TaParamRule::IntRange { min: -5, max: 9 },
    ];
    for param in [0, 1, 2, u32::MAX] {
        let target = TaInputTarget::State { state: 3, param };
        assert_eq!(ta_target_bounds(target, None), None, "param {param}");
    }
    let state = |param| TaInputTarget::State { state: 3, param };
    assert_eq!(
        ta_target_bounds(state(0), Some(&rules)),
        Some((2, MAX_WINDOW_LENGTH as i64))
    );
    assert_eq!(ta_target_bounds(state(1), Some(&rules)), Some((-5, 9)));
    assert_eq!(ta_target_bounds(state(2), Some(&rules)), None);
    for target in [
        TaInputTarget::Sma { slot: 0 },
        TaInputTarget::Change { slot: 4 },
    ] {
        assert_eq!(
            ta_target_bounds(target, None),
            Some((1, MAX_WINDOW_LENGTH as i64))
        );
    }
}
