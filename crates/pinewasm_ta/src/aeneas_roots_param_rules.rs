//! Free-function root for the engine parameter-rule table.
//! The extraction tool cannot select an inherent method directly.

use crate::{TaFunc, TaParamRule};

pub fn engine_param_rule_at(function: TaFunc, index: u32) -> Option<TaParamRule> {
    function.engine_param_rule(index)
}
