use super::*;
use crate::models::{ReleaseConcept, ReleaseConceptDiffItem, ReleaseSubRuleDiffItem};

pub(super) fn build_release_content_diff(
    live: Option<&RulesetDeployment>,
    target: &JsonValue,
    concepts: &[ReleaseConcept],
    baseline_version: Option<&str>,
) -> ReleaseContentDiffSummary {
    let baseline = live.map(|deployment| &deployment.snapshot);
    let concept_changes = match live {
        None => Some(concept_changes(&[], concepts)),
        Some(deployment) => deployment
            .concepts
            .as_ref()
            .map(|before| concept_changes(before, concepts)),
    };
    let before_steps = baseline.map(extract_steps).unwrap_or_default();
    let after_steps = extract_steps(target);
    let before_groups = baseline.map(extract_groups).unwrap_or_default();
    let after_groups = extract_groups(target);
    let before_sub_rules = baseline.map(extract_sub_rules).unwrap_or_default();
    let after_sub_rules = extract_sub_rules(target);

    let before_ids: BTreeSet<_> = before_steps.keys().cloned().collect();
    let after_ids: BTreeSet<_> = after_steps.keys().cloned().collect();
    let added_steps = after_ids
        .difference(&before_ids)
        .filter_map(|id| after_steps.get(id))
        .map(|item| item.descriptor())
        .collect();
    let removed_steps = before_ids
        .difference(&after_ids)
        .filter_map(|id| before_steps.get(id))
        .map(|item| item.descriptor())
        .collect();
    let modified_steps = before_ids
        .intersection(&after_ids)
        .filter_map(|id| {
            let before = before_steps.get(id)?;
            let after = after_steps.get(id)?;
            if before.canonical != after.canonical {
                Some(after.descriptor())
            } else {
                None
            }
        })
        .collect();

    let before_group_names: BTreeSet<_> = before_groups.keys().cloned().collect();
    let after_group_names: BTreeSet<_> = after_groups.keys().cloned().collect();
    let added_groups = after_group_names
        .difference(&before_group_names)
        .cloned()
        .collect();
    let removed_groups = before_group_names
        .difference(&after_group_names)
        .cloned()
        .collect();
    let modified_groups = before_group_names
        .intersection(&after_group_names)
        .filter_map(|name| {
            let before = before_groups.get(name)?;
            let after = after_groups.get(name)?;
            if before != after {
                Some(name.clone())
            } else {
                None
            }
        })
        .collect();

    let before_sub_rule_names: BTreeSet<_> = before_sub_rules.keys().cloned().collect();
    let after_sub_rule_names: BTreeSet<_> = after_sub_rules.keys().cloned().collect();
    let added_sub_rules = after_sub_rule_names
        .difference(&before_sub_rule_names)
        .filter_map(|name| after_sub_rules.get(name))
        .map(|item| item.descriptor())
        .collect();
    let removed_sub_rules = before_sub_rule_names
        .difference(&after_sub_rule_names)
        .filter_map(|name| before_sub_rules.get(name))
        .map(|item| item.descriptor())
        .collect();
    let modified_sub_rules = before_sub_rule_names
        .intersection(&after_sub_rule_names)
        .filter_map(|name| {
            let before = before_sub_rules.get(name)?;
            let after = after_sub_rules.get(name)?;
            if before.content_hash != after.content_hash {
                Some(after.descriptor())
            } else {
                None
            }
        })
        .collect();

    ReleaseContentDiffSummary {
        baseline_version: baseline_version.map(str::to_string),
        step_count_before: before_steps.len() as i32,
        step_count_after: after_steps.len() as i32,
        group_count_before: before_groups.len() as i32,
        group_count_after: after_groups.len() as i32,
        added_steps,
        removed_steps,
        modified_steps,
        added_groups,
        removed_groups,
        modified_groups,
        added_sub_rules,
        removed_sub_rules,
        modified_sub_rules,
        concept_changes,
        input_schema_changed: extract_schema_len(baseline, "inputSchema")
            != extract_schema_len(Some(target), "inputSchema"),
        output_schema_changed: extract_schema_len(baseline, "outputSchema")
            != extract_schema_len(Some(target), "outputSchema"),
        tags_changed: extract_string_array(
            baseline.and_then(|value| value.get("config").and_then(|cfg| cfg.get("tags"))),
        ) != extract_string_array(
            target.get("config").and_then(|cfg| cfg.get("tags")),
        ),
        description_changed: extract_optional_string(
            baseline.and_then(|value| value.get("config").and_then(|cfg| cfg.get("description"))),
        ) != extract_optional_string(
            target.get("config").and_then(|cfg| cfg.get("description")),
        ),
    }
}

/// Concepts whose expression differs, by name.
pub(super) fn concept_changes(
    before: &[ReleaseConcept],
    after: &[ReleaseConcept],
) -> Vec<ReleaseConceptDiffItem> {
    let by_name = |items: &[ReleaseConcept]| -> BTreeMap<String, String> {
        items
            .iter()
            .map(|item| (item.name.clone(), item.expression.clone()))
            .collect()
    };
    let (before, after) = (by_name(before), by_name(after));
    let names: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    names
        .into_iter()
        .filter(|name| before.get(*name) != after.get(*name))
        .map(|name| ReleaseConceptDiffItem {
            name: name.clone(),
            before: before.get(name).cloned(),
            after: after.get(name).cloned(),
        })
        .collect()
}

#[derive(Clone)]
struct StepSnapshot {
    id: String,
    name: String,
    step_type: Option<String>,
    canonical: String,
}

#[derive(Clone)]
struct SubRuleSnapshot {
    name: String,
    content_hash: String,
    step_count: i32,
}

impl SubRuleSnapshot {
    fn descriptor(&self) -> ReleaseSubRuleDiffItem {
        ReleaseSubRuleDiffItem {
            name: self.name.clone(),
            content_hash: Some(self.content_hash.clone()),
            step_count: Some(self.step_count),
        }
    }
}

impl StepSnapshot {
    fn descriptor(&self) -> ReleaseStepDiffItem {
        ReleaseStepDiffItem {
            id: self.id.clone(),
            name: self.name.clone(),
            step_type: self.step_type.clone(),
        }
    }
}

fn extract_steps(snapshot: &JsonValue) -> BTreeMap<String, StepSnapshot> {
    let mut items = BTreeMap::new();
    match snapshot.get("steps") {
        Some(JsonValue::Array(steps)) => {
            for step in steps {
                if let Some((id, item)) = extract_step_snapshot(step) {
                    items.insert(id, item);
                }
            }
        }
        Some(JsonValue::Object(steps)) => {
            for step in steps.values() {
                if let Some((id, item)) = extract_step_snapshot(step) {
                    items.insert(id, item);
                }
            }
        }
        _ => {}
    }
    items
}

fn extract_step_snapshot(step: &JsonValue) -> Option<(String, StepSnapshot)> {
    let id = step.get("id")?.as_str()?.to_string();
    let name = step
        .get("name")
        .and_then(|value| value.as_str())
        .unwrap_or(&id)
        .to_string();
    let step_type = step
        .get("type")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let canonical = serde_json::to_string(step).ok()?;
    Some((
        id.clone(),
        StepSnapshot {
            id,
            name,
            step_type,
            canonical,
        },
    ))
}

fn extract_groups(snapshot: &JsonValue) -> BTreeMap<String, String> {
    let mut items = BTreeMap::new();
    if let Some(JsonValue::Array(groups)) = snapshot.get("groups") {
        for group in groups {
            let name = group
                .get("name")
                .and_then(|value| value.as_str())
                .or_else(|| group.get("id").and_then(|value| value.as_str()));
            if let Some(name) = name {
                let canonical = serde_json::to_string(group).unwrap_or_default();
                items.insert(name.to_string(), canonical);
            }
        }
    }
    items
}

fn extract_sub_rules(snapshot: &JsonValue) -> BTreeMap<String, SubRuleSnapshot> {
    let mut items = BTreeMap::new();
    // Studio's spelling and the engine's.
    let sub_rules = snapshot
        .get("subRules")
        .or_else(|| snapshot.get("sub_rules"));
    let Some(JsonValue::Object(sub_rules)) = sub_rules else {
        return items;
    };

    for (name, graph) in sub_rules {
        let content_hash = hash_json_value(graph);
        let step_count = graph
            .get("steps")
            .map(|steps| match steps {
                JsonValue::Array(items) => items.len(),
                JsonValue::Object(items) => items.len(),
                _ => 0,
            })
            .unwrap_or(0) as i32;
        items.insert(
            name.clone(),
            SubRuleSnapshot {
                name: name.clone(),
                content_hash,
                step_count,
            },
        );
    }

    items
}

pub(crate) fn hash_json_value(value: &JsonValue) -> String {
    use sha2::{Digest, Sha256};

    let bytes = serde_json::to_vec(value).unwrap_or_default();
    hex::encode(Sha256::digest(bytes))
}

fn extract_schema_len(snapshot: Option<&JsonValue>, field: &str) -> usize {
    snapshot
        .and_then(|value| value.get("config"))
        .and_then(|config| config.get(field))
        .and_then(|value| value.as_array())
        .map(Vec::len)
        .unwrap_or(0)
}

fn extract_string_array(value: Option<&JsonValue>) -> Vec<String> {
    value
        .and_then(|item| item.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|entry| entry.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn extract_optional_string(value: Option<&JsonValue>) -> Option<String> {
    value.and_then(|item| item.as_str()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_release_content_diff_detects_sub_rule_changes() {
        let baseline = serde_json::json!({
            "config": { "version": "1.0.0" },
            "steps": [],
            "groups": [],
            "subRules": {
                "review_gate": {
                    "entry_step": "start",
                    "steps": {
                        "start": { "id": "start", "name": "Start", "type": "terminal", "code": "OK" }
                    }
                }
            }
        });
        let target = serde_json::json!({
            "config": { "version": "1.0.1" },
            "steps": [],
            "groups": [],
            "subRules": {
                "review_gate": {
                    "entry_step": "start",
                    "steps": {
                        "start": { "id": "start", "name": "Start", "type": "terminal", "code": "UPDATED" }
                    }
                },
                "fraud_gate": {
                    "entry_step": "gate",
                    "steps": {
                        "gate": { "id": "gate", "name": "Gate", "type": "terminal", "code": "OK" }
                    }
                }
            }
        });

        let concept = |name: &str, expression: &str| ReleaseConcept {
            name: name.to_string(),
            expression: expression.to_string(),
            dependencies: Vec::new(),
            data_type: None,
            description: None,
        };
        let mut live = RulesetDeployment {
            id: "live".to_string(),
            project_id: "project".to_string(),
            environment_id: "prod".to_string(),
            environment_name: None,
            ruleset_name: "refund".to_string(),
            version: "1.0.0".to_string(),
            release_note: None,
            snapshot: baseline,
            concepts: Some(vec![concept("big", "amount > 200"), concept("same", "a")]),
            deployed_at: Utc::now(),
            deployed_by: None,
            status: DeploymentStatus::Success,
        };
        let concepts = [concept("big", "amount > 300"), concept("same", "a")];

        let diff = build_release_content_diff(Some(&live), &target, &concepts, Some("1.0.0"));
        assert_eq!(
            diff.concept_changes,
            Some(vec![ReleaseConceptDiffItem {
                name: "big".to_string(),
                before: Some("amount > 200".to_string()),
                after: Some("amount > 300".to_string()),
            }])
        );
        assert_eq!(diff.added_sub_rules.len(), 1);
        assert_eq!(diff.added_sub_rules[0].name, "fraud_gate");
        assert_eq!(diff.modified_sub_rules.len(), 1);
        assert_eq!(diff.modified_sub_rules[0].name, "review_gate");
        assert!(diff.removed_sub_rules.is_empty());

        live.concepts = None;
        let diff = build_release_content_diff(Some(&live), &target, &concepts, Some("1.0.0"));
        assert_eq!(diff.concept_changes, None);
    }
}
