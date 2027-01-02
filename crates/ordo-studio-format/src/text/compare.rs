//! Whether two rulesets decide the same way, however they were written.

use ordo_core::expr::{Expr, ExprParser};
use ordo_core::rule::{ActionKind, Condition, RuleSet, Step, StepKind};
use serde_json::{json, Map, Value as Json};

use super::expr_source::fold;

/// The first place where two rulesets differ, as a path like
/// `steps.route.branches[1]`; `None` if they mean the same.
///
/// Spelling does not count: spaces and parentheses in expressions, `"*"` or
/// `"-"` in a table cell, `-5` as a literal or as the negative of 5.
pub fn first_difference(a: &RuleSet, b: &RuleSet) -> Option<String> {
    difference(&canonical(a), &canonical(b), "")
}

fn difference(a: &Json, b: &Json, path: &str) -> Option<String> {
    let at = |key: &str| match path {
        "" => key.to_string(),
        _ => format!("{path}.{key}"),
    };
    match (a, b) {
        (Json::Object(a), Json::Object(b)) => {
            let missing = b.keys().find(|key| !a.contains_key(*key));
            a.iter()
                .find_map(|(key, value)| match b.get(key) {
                    Some(other) => difference(value, other, &at(key)),
                    None => Some(at(key)),
                })
                .or_else(|| missing.map(|key| at(key)))
        }
        (Json::Array(a), Json::Array(b)) if a.len() == b.len() => a
            .iter()
            .zip(b)
            .enumerate()
            .find_map(|(i, (a, b))| difference(a, b, &format!("{path}[{i}]"))),
        _ => (a != b).then(|| path.to_string()),
    }
}

fn canonical(ruleset: &RuleSet) -> Json {
    let mut config = to_json(&ruleset.config);
    if let Some(schema) = config.get_mut("input_schema") {
        canonical_fields(schema);
    }
    let steps = |steps: &hashbrown::HashMap<String, Step>| -> Json {
        let steps = steps.iter().map(|(id, s)| (id.clone(), canonical_step(s)));
        Json::Object(steps.collect::<Map<_, _>>())
    };
    let sub_rules = ruleset.sub_rules.iter().map(|(name, graph)| {
        let graph = json!({ "entry_step": graph.entry_step, "steps": steps(&graph.steps) });
        (name.clone(), graph)
    });
    json!({
        "config": config,
        "steps": steps(&ruleset.steps),
        "sub_rules": sub_rules.collect::<Map<_, _>>(),
    })
}

fn to_json(value: &impl serde::Serialize) -> Json {
    serde_json::to_value(value).unwrap_or_default()
}

/// Leave out what the engine does not read: for an array item its name,
/// description and default.
fn canonical_fields(fields: &mut Json) {
    for field in fields.as_array_mut().into_iter().flatten() {
        if let Some(map) = field.as_object_mut() {
            if map.get("description").is_some_and(|d| d == "") {
                map.remove("description");
            }
        }
        if let Some(nested) = field.get_mut("fields") {
            canonical_fields(nested);
        }
        let mut item = field.get_mut("itemType");
        while let Some(json) = item {
            if let Some(map) = json.as_object_mut() {
                for unused in ["name", "description", "defaultValue"] {
                    map.remove(unused);
                }
            }
            if let Some(nested) = json.get_mut("fields") {
                canonical_fields(nested);
            }
            item = json.get_mut("itemType");
        }
    }
}

fn canonical_step(step: &Step) -> Json {
    let fold_all = |fields: &mut Vec<(String, Expr)>| {
        for (_, value) in fields {
            *value = fold(value.clone());
        }
    };
    let mut step = step.clone();
    match &mut step.kind {
        StepKind::Decision { branches, .. } => {
            for branch in branches {
                let expr = match &branch.condition {
                    Condition::ExpressionString(source) => ExprParser::parse(source).ok(),
                    Condition::Expression(expr) => Some(expr.clone()),
                    Condition::Always => None,
                };
                if let Some(expr) = expr {
                    branch.condition = Condition::Expression(fold(expr));
                }
            }
        }
        StepKind::Action { actions, .. } => {
            for action in actions {
                match &mut action.kind {
                    ActionKind::SetVariable { value, .. } => *value = fold(value.clone()),
                    ActionKind::ExternalCall { params, .. } => {
                        fold_all(params);
                        params.sort_by(|(a, _), (b, _)| a.cmp(b));
                    }
                    _ => {}
                }
            }
        }
        StepKind::Terminal { result } => fold_all(&mut result.output),
        StepKind::SubRule { bindings, .. } => fold_all(bindings),
        StepKind::DecisionTable(table) => {
            let exprs = |cells: &[Expr]| -> Vec<Expr> { cells.iter().cloned().map(fold).collect() };
            let rows: Vec<Json> = table
                .compiled_rules
                .iter()
                .map(|row| {
                    json!({
                        "when": row.condition.clone().map(fold),
                        "then": exprs(&row.outputs),
                    })
                })
                .collect();
            return json!({
                "id": step.id,
                "name": step.name,
                "type": "decision_table",
                "hit_policy": table.hit_policy,
                "aggregate": table.aggregate,
                "inputs": table.inputs.len(),
                "outputs": table.outputs,
                "rows": rows,
                "default": table.compiled_default.as_deref().map(exprs),
                "next_step": table.next_step,
            });
        }
    }
    to_json(&step)
}
