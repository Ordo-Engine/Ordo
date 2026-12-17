//! `ordo validate` must surface expression-level syntax errors, attributed to
//! the step that contains them, and collect every step's error (not just the
//! first one) — drives the real compiled binary.

use std::path::PathBuf;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_ordo");

fn temp_project(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ordo-validate-expr-it-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join("rulesets")).unwrap();
    std::fs::write(dir.join("ordo.yaml"), "project: min\n").unwrap();
    dir
}

fn run(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("failed to run ordo")
}

fn validate_json(dir: &PathBuf) -> serde_json::Value {
    let out = run(dir, &["validate", "--json"]);
    assert!(
        !out.status.success(),
        "validate should exit non-zero on errors"
    );
    serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).expect("validate --json output")
}

fn ruleset_errors(v: &serde_json::Value, name: &str) -> Vec<(Option<String>, String)> {
    v["rulesets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["ruleset"] == name)
        .unwrap_or_else(|| panic!("no report for ruleset {name}"))["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["step_id"].as_str().map(str::to_string),
                e["message"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn validate_attributes_expression_syntax_error_to_its_step() {
    let dir = temp_project("single");
    std::fs::write(
        dir.join("rulesets/min.json"),
        r#"{
          "config": { "name": "min", "version": "1.0.0" },
          "startStepId": "d",
          "steps": [
            { "id": "d", "name": "D", "type": "decision",
              "branches": [ { "id": "b0", "condition": "amount <= ", "nextStepId": "t" } ],
              "defaultNextStepId": "t" },
            { "id": "t", "name": "T", "type": "terminal", "code": "OK" }
          ]
        }"#,
    )
    .unwrap();

    let v = validate_json(&dir);
    assert_eq!(v["ok"], serde_json::json!(false));
    let errors = ruleset_errors(&v, "min");
    assert_eq!(errors.len(), 1, "one syntax error expected: {errors:?}");
    assert_eq!(errors[0].0.as_deref(), Some("d"), "step id must be set");
    assert!(
        errors[0].1.contains("Parse error"),
        "message should carry the parser detail: {}",
        errors[0].1
    );
}

#[test]
fn validate_collects_expression_errors_from_every_step() {
    let dir = temp_project("multi");
    std::fs::write(
        dir.join("rulesets/min.json"),
        r#"{
          "config": { "name": "min", "version": "1.0.0" },
          "startStepId": "d",
          "steps": [
            { "id": "d", "name": "D", "type": "decision",
              "branches": [ { "id": "b0", "condition": "amount <= ", "nextStepId": "e" } ],
              "defaultNextStepId": "e" },
            { "id": "e", "name": "E", "type": "decision",
              "branches": [ { "id": "b1", "condition": "1 + * 2", "nextStepId": "t" } ],
              "defaultNextStepId": "t" },
            { "id": "t", "name": "T", "type": "terminal", "code": "OK" }
          ]
        }"#,
    )
    .unwrap();

    let v = validate_json(&dir);
    let errors = ruleset_errors(&v, "min");
    let step_ids: Vec<Option<&str>> = errors.iter().map(|(id, _)| id.as_deref()).collect();
    assert!(step_ids.contains(&Some("d")), "step d missing: {errors:?}");
    assert!(step_ids.contains(&Some("e")), "step e missing: {errors:?}");
    assert_eq!(errors.len(), 2, "both steps should be reported: {errors:?}");
}
