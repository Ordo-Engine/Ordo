//! What the Studio editor stores with a ruleset and a `.ordo` file does not
//! hold: canvas positions, step groups, branch ids, time stamps.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::types::StudioRuleSet;

/// List what is in the Studio JSON `before` and no longer in `after`, for a
/// message like "canvas positions (11), branch ids (6)".
///
/// Expressions are not compared, they may be written in several ways;
/// [`super::studio_to_text`] checks that they mean the same.
pub fn dropped_data(before: &Json, after: &StudioRuleSet) -> Vec<String> {
    let after = serde_json::to_value(after).unwrap_or_default();
    let mut found = BTreeMap::new();
    collect(before, &after, "", &mut found);
    found
        .into_iter()
        .map(|(path, count)| {
            let what = match path.trim_start_matches("subRules[].") {
                "steps.position" => "canvas positions".to_string(),
                "steps.branches.id" => "branch ids".to_string(),
                "steps.branches.label" => {
                    "branch labels that only repeat their condition".to_string()
                }
                "groups" => "step groups".to_string(),
                "metadata" => "the editor's time stamps".to_string(),
                _ => format!("`{path}`"),
            };
            match count {
                1 => what,
                count => format!("{what} ({count})"),
            }
        })
        .collect()
}

fn is_empty(value: &Json) -> bool {
    match value {
        Json::Null => true,
        Json::String(s) => s.is_empty(),
        Json::Array(items) => items.is_empty(),
        Json::Object(map) => map.is_empty(),
        _ => false,
    }
}

fn collect(before: &Json, after: &Json, path: &str, found: &mut BTreeMap<String, usize>) {
    /// Fields that hold expressions or table cells
    const EXPRESSIONS: [&str; 10] = [
        "condition",
        "value",
        "expr",
        "params",
        "message",
        "logging",
        "inputs",
        "rules",
        "default",
        "defaultValue",
    ];
    match (before, after) {
        (Json::Object(before), Json::Object(after)) => {
            for (key, value) in before {
                if is_empty(value) || EXPRESSIONS.contains(&key.as_str()) {
                    continue;
                }
                // The names of sub-rules are keys, not fields.
                let path = match path {
                    "" => key.clone(),
                    "subRules" => "subRules[]".to_string(),
                    _ => format!("{path}.{key}"),
                };
                match after.get(key) {
                    Some(other) if !other.is_null() => collect(value, other, &path, found),
                    // `false` and a missing flag are the same.
                    _ if *value == Json::Bool(false) => {}
                    _ => *found.entry(path).or_default() += 1,
                }
            }
        }
        (Json::Array(before), Json::Array(after)) => {
            for (a, b) in before.iter().zip(after) {
                collect(a, b, path, found);
            }
        }
        _ if before == after => {}
        _ => *found.entry(path.to_string()).or_default() += 1,
    }
}

/// Copy editor data from `old`, the version on the platform, into `new`, the
/// same ruleset from a `.ordo` file. Without this, uploading the file would
/// wipe the canvas layout and the groups made in Studio.
pub fn keep_editor_data(new: &mut Json, old: &Json) {
    let ids: Vec<Json> = new["steps"]
        .as_array()
        .map(|steps| steps.iter().map(|s| s["id"].clone()).collect())
        .unwrap_or_default();
    if let Some(metadata) = old.get("metadata") {
        new["metadata"] = metadata.clone();
    }
    if let Some(groups) = old.get("groups").and_then(Json::as_array) {
        let mut groups = groups.clone();
        for group in &mut groups {
            if let Some(members) = group.get_mut("stepIds").and_then(Json::as_array_mut) {
                members.retain(|id| ids.contains(id));
            }
        }
        new["groups"] = groups.into();
    }
    keep_step_data(new, old);
    let graphs = new.get_mut("subRules").and_then(Json::as_object_mut);
    for (name, graph) in graphs.into_iter().flatten() {
        if let Some(old) = old.get("subRules").and_then(|graphs| graphs.get(name)) {
            keep_step_data(graph, old);
        }
    }
}

fn keep_step_data(new: &mut Json, old: &Json) {
    let (Some(steps), Some(old_steps)) = (
        new.get_mut("steps").and_then(Json::as_array_mut),
        old.get("steps").and_then(Json::as_array),
    ) else {
        return;
    };
    for step in steps {
        let same = |key: &str, old: &Json| step.get(key) == old.get(key);
        let Some(old) = old_steps
            .iter()
            .find(|old| same("id", old) && same("type", old))
        else {
            continue;
        };
        let same_sub_rule = same("refName", old);
        for key in ["position", "systemGenerated", "assetRef"] {
            if let Some(value) = old.get(key).filter(|_| key != "assetRef" || same_sub_rule) {
                step[key] = value.clone();
            }
        }
        if let (Some(branches), Some(old)) = (
            step.get_mut("branches").and_then(Json::as_array_mut),
            old.get("branches").and_then(Json::as_array),
        ) {
            keep_branch_ids(branches, old);
        }
    }
}

/// Branches have no name in the text, so they are matched by their target,
/// the one at the same place first.
fn keep_branch_ids(new: &mut [Json], old: &[Json]) {
    let mut free: Vec<(usize, &Json)> = old.iter().enumerate().collect();
    let mut matched = vec![false; new.len()];
    for same_place in [true, false] {
        for (i, branch) in new.iter_mut().enumerate() {
            if matched[i] {
                continue;
            }
            let position = free.iter().position(|(at, old)| {
                (!same_place || *at == i) && old["nextStepId"] == branch["nextStepId"]
            });
            if let Some(position) = position {
                branch["id"] = free.remove(position).1["id"].clone();
                matched[i] = true;
            }
        }
    }
    // A new branch may have been given an id that is now taken.
    let taken: Vec<Json> = new
        .iter()
        .zip(&matched)
        .filter(|(_, matched)| **matched)
        .map(|(branch, _)| branch["id"].clone())
        .collect();
    for (i, branch) in new.iter_mut().enumerate() {
        if matched[i] {
            continue;
        }
        let id = branch["id"].as_str().unwrap_or("branch").to_string();
        let mut candidate = id.clone();
        let mut n = 0;
        while taken.contains(&Json::from(candidate.as_str())) {
            n += 1;
            candidate = format!("{id}-new{n}");
        }
        branch["id"] = candidate.into();
    }
}
