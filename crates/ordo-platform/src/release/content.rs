//! What a release consists of, fixed at one moment: the rule with its sub-rules
//! inlined, and the concepts it uses. Approval, rollout, retries, rollback and
//! redeployment all work with this copy, never with the project's current state.

use super::*;
use crate::models::{
    ConceptDefinition, ProjectRuleset, ReleaseConcept, ReleaseContentKind, ReleaseContentUpdate,
    ReleaseSubRuleDependency,
};
use crate::ruleset_draft::{
    current_sub_rule, draft_is_engine_format, engine_to_json_with_concepts, studio_draft_to_engine,
};
use ordo_studio_format::{StudioRuleSet, StudioStep, CONCEPT_PRELUDE_STEP_ID};

pub(crate) struct ReleaseContent {
    /// As people edit it, for showing and comparing.
    pub ruleset: JsonValue,
    pub concepts: Vec<ReleaseConcept>,
    /// As the engines get it.
    pub engine: JsonValue,
}

impl ReleaseContent {
    /// Take a draft with the sub-rules and concepts the project has now.
    pub async fn from_draft(
        state: &AppState,
        org_id: &str,
        project_id: &str,
        ruleset_name: &str,
        draft: &JsonValue,
    ) -> ApiResult<(Self, Vec<ReleaseSubRuleDependency>)> {
        let inlined =
            inline_sub_rules_with_manifest(state, org_id, project_id, draft.clone()).await?;
        let all = project_concepts(state, org_id, project_id).await?;
        let concepts = used_concepts(&inlined.draft, &all)?;
        let content = Self::new(ruleset_name, inlined.draft, concepts)?;
        Ok((content, inlined.dependencies))
    }

    /// Take what a release request or deployment stored. Without `concepts` it dates
    /// from before they were stored: whatever is missing then comes from the project as
    /// it is now, as it always did.
    pub async fn from_stored(
        state: &AppState,
        org_id: &str,
        project_id: &str,
        ruleset_name: &str,
        snapshot: &JsonValue,
        concepts: Option<&Vec<ReleaseConcept>>,
    ) -> ApiResult<Self> {
        match concepts {
            Some(concepts) => Self::new(ruleset_name, snapshot.clone(), concepts.clone()),
            // Went to the engines as it is.
            None if draft_is_engine_format(snapshot) => {
                Self::new(ruleset_name, snapshot.clone(), Vec::new())
            }
            None => Ok(
                Self::from_draft(state, org_id, project_id, ruleset_name, snapshot)
                    .await?
                    .0,
            ),
        }
    }

    pub(crate) fn new(
        ruleset_name: &str,
        mut ruleset: JsonValue,
        concepts: Vec<ReleaseConcept>,
    ) -> ApiResult<Self> {
        set_config(&mut ruleset, "name", ruleset_name);
        let engine = render(&ruleset, &concepts)?;
        Ok(Self {
            ruleset,
            concepts,
            engine,
        })
    }

    fn set_version(&mut self, version: &str) {
        set_config(&mut self.ruleset, "version", version);
        set_config(&mut self.engine, "version", version);
    }

    /// Whether engines would do the same with stored content as with this one. Without
    /// recorded concepts that is only certain when none are involved.
    pub(crate) fn is_same_as(
        &self,
        ruleset: &JsonValue,
        concepts: Option<&Vec<ReleaseConcept>>,
    ) -> bool {
        let none = Vec::new();
        let concepts = match concepts {
            Some(concepts) => concepts,
            None if self.concepts.is_empty() => &none,
            None => return false,
        };
        let Ok(mut other) = render(ruleset, concepts) else {
            return false;
        };
        for key in ["name", "version"] {
            other["config"][key] = self.engine["config"][key].clone();
        }
        other == self.engine
    }

    /// The number to release this content to an environment under: `version`, unless the
    /// environment knows other content by it. Then it is the next one nobody has used,
    /// as when a draft of a live version is saved.
    pub async fn claim_version(
        &mut self,
        state: &AppState,
        project_id: &str,
        ruleset_name: &str,
        environment_id: &str,
        version: &str,
    ) -> ApiResult<String> {
        self.set_version(version);
        if !state
            .store
            .version_taken(project_id, ruleset_name, environment_id, version, self)
            .await
            .map_err(PlatformError::Internal)?
        {
            return Ok(version.to_string());
        }
        let used = state
            .store
            .list_used_versions(project_id, ruleset_name)
            .await
            .map_err(PlatformError::Internal)?;
        let next = next_unused_version(version, &used).ok_or_else(|| {
            PlatformError::conflict(
                "Other content was already released to this environment under this version number. Give the rule a new version number and release it again",
            )
        })?;
        self.set_version(&next);
        Ok(next)
    }
}

/// Let the draft carry the number its content went out under. The release doesn't
/// depend on it.
pub(crate) async fn renumber_draft(state: &AppState, draft: &ProjectRuleset, version: &str) {
    match draft.meta.draft_version.as_deref() {
        Some(current) if current.trim() != version => {}
        _ => return,
    }
    if let Err(e) = state.store.renumber_draft(draft, version).await {
        tracing::warn!(ruleset = %draft.meta.name, "Failed to renumber a draft: {e}");
    }
}

/// What a release uses that has been edited since it was submitted.
pub(super) async fn updates_since_submission(
    state: &AppState,
    release: &ReleaseRequest,
) -> ApiResult<Vec<ReleaseContentUpdate>> {
    let snapshot = &release.request_snapshot;
    let (Some(ruleset), Some(concepts)) = (&snapshot.target_ruleset_snapshot, &snapshot.concepts)
    else {
        return Ok(Vec::new());
    };
    let mut updates = Vec::new();

    let all = project_concepts(state, &release.org_id, &release.project_id).await?;
    // A cycle or typo made since then only leaves out concepts that are new to the rule.
    let now = used_concepts(ruleset, &all).unwrap_or_else(|_| {
        let used = |c: &&ReleaseConcept| concepts.iter().any(|old| old.name == c.name);
        all.iter().filter(used).cloned().collect()
    });
    updates.extend(concept_changes(concepts, &now).into_iter().map(|change| {
        ReleaseContentUpdate {
            kind: ReleaseContentKind::Concept,
            name: change.name,
        }
    }));

    if !snapshot.sub_rule_dependencies.is_empty() {
        let released: StudioRuleSet = parse(ruleset)?;
        for item in &snapshot.sub_rule_dependencies {
            let Some(graph) = released.sub_rules.get(&item.name) else {
                continue;
            };
            let current =
                current_sub_rule(state, &release.org_id, &release.project_id, &item.name).await?;
            let same = current.is_some_and(|(asset, _)| {
                parse(&asset.draft).is_ok_and(|current: StudioRuleSet| {
                    current.start_step_id == graph.entry_step
                        && steps_without_layout(current.steps)
                            == steps_without_layout(graph.steps.clone())
                })
            });
            if !same {
                updates.push(ReleaseContentUpdate {
                    kind: ReleaseContentKind::SubRule,
                    name: item
                        .display_name
                        .clone()
                        .unwrap_or_else(|| item.name.clone()),
                });
            }
        }
    }
    Ok(updates)
}

fn parse(ruleset: &JsonValue) -> ApiResult<StudioRuleSet> {
    serde_json::from_value(ruleset.clone())
        .map_err(|e| PlatformError::bad_request(format!("Not a valid ruleset: {e}")))
}

fn steps_without_layout(mut steps: Vec<StudioStep>) -> JsonValue {
    for step in &mut steps {
        step.position = None;
    }
    serde_json::to_value(steps).unwrap_or_default()
}

fn set_config(ruleset: &mut JsonValue, key: &str, value: &str) {
    if let Some(config) = ruleset.get_mut("config").and_then(JsonValue::as_object_mut) {
        config.insert(key.to_string(), value.into());
    }
}

fn render(ruleset: &JsonValue, concepts: &[ReleaseConcept]) -> ApiResult<JsonValue> {
    engine_to_json_with_concepts(studio_draft_to_engine(ruleset)?, concepts)
}

fn used_concepts(ruleset: &JsonValue, all: &[ReleaseConcept]) -> ApiResult<Vec<ReleaseConcept>> {
    // Engine rulesets that come from an engine may have their concepts built in.
    if ruleset
        .get("steps")
        .is_some_and(|steps| steps.get(CONCEPT_PRELUDE_STEP_ID).is_some())
    {
        return Ok(Vec::new());
    }
    ordo_studio_format::used_concepts(&studio_draft_to_engine(ruleset)?, all)
        .map_err(|e| PlatformError::bad_request(e.to_string()))
}

async fn project_concepts(
    state: &AppState,
    org_id: &str,
    project_id: &str,
) -> ApiResult<Vec<ReleaseConcept>> {
    let concepts = state
        .store
        .get_concepts(org_id, project_id)
        .await
        .map_err(PlatformError::Internal)?;
    Ok(concepts.iter().map(release_concept).collect())
}

pub(crate) fn release_concept(concept: &ConceptDefinition) -> ReleaseConcept {
    ReleaseConcept {
        name: concept.name.clone(),
        expression: concept.expression.clone(),
        dependencies: concept.dependencies.clone(),
        data_type: None,
        description: None,
    }
}

/// Counts up the last number in a version until nobody has used it: 1.0.0 → 1.0.1.
/// Studio does the same when a draft is saved.
fn next_unused_version(version: &str, used: &[String]) -> Option<String> {
    let end = version.rfind(|c: char| c.is_ascii_digit())? + 1;
    let start = version[..end]
        .rfind(|c: char| !c.is_ascii_digit())
        .map_or(0, |i| {
            i + version[i..].chars().next().map_or(1, char::len_utf8)
        });
    let last: u64 = version[start..end].parse().ok()?;
    (1..=used.len() as u64 + 1)
        .filter_map(|n| last.checked_add(n))
        .map(|n| format!("{}{n}{}", &version[..start], &version[end..]))
        .find(|next| !used.contains(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_version_is_one_nobody_has_used() {
        let used = ["1.0.1".to_string(), "1.0.2".to_string()];
        let next = |version| next_unused_version(version, &used);
        assert_eq!(next("1.0.0").as_deref(), Some("1.0.3"));
        assert_eq!(next("1.0.9").as_deref(), Some("1.0.10"));
        assert_eq!(next("7").as_deref(), Some("8"));
        assert_eq!(next("版2-beta").as_deref(), Some("版3-beta"));
        assert_eq!(next("stable"), None);
        assert_eq!(next("99999999999999999999999"), None);
    }

    #[test]
    fn engines_get_the_name_the_rule_is_stored_under() {
        let ruleset = serde_json::json!({
            "config": { "name": "renamed", "version": "1.2.3" },
            "startStepId": "done",
            "steps": [{ "id": "done", "name": "Done", "type": "terminal", "code": "OK" }]
        });
        let content = ReleaseContent::new("coupon", ruleset, Vec::new()).unwrap();
        assert_eq!(content.ruleset["config"]["name"], "coupon");
        assert_eq!(content.engine["config"]["name"], "coupon");
        assert_eq!(content.engine["config"]["entry_step"], "done");
        assert_eq!(content.engine["config"]["version"], "1.2.3");
        assert!(content.engine["steps"]["done"].is_object());
    }

    #[test]
    fn a_ruleset_in_neither_format_is_refused() {
        assert!(ReleaseContent::new("x", serde_json::json!({ "config": {} }), Vec::new()).is_err());
    }
}
