pub mod condition;
pub mod expr;
pub mod ruleset;
pub mod step;

/// Write a map sorted by key, so that the same ruleset always gives the same
/// JSON text.
pub(crate) fn sorted<V: serde::Serialize, S: serde::Serializer>(
    map: &hashbrown::HashMap<String, V>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let sorted: std::collections::BTreeMap<_, _> = map.iter().collect();
    serde::Serialize::serialize(&sorted, serializer)
}

pub use condition::StudioCondition;
pub use expr::StudioExpr;
pub use ruleset::{StudioConfig, StudioRuleSet, StudioSubRuleGraph};
pub use step::{
    StudioAssignment, StudioBranch, StudioExternalCall, StudioLogging, StudioOutputField,
    StudioStep, StudioStepKind, StudioSubRuleBinding, StudioSubRuleOutput,
};
