//! `ordo validate` must report a `$name` variable that nothing in the ruleset
//! assigns — at run time it silently reads as missing — while leaving defined
//! variables and `$data` alone. Drives the real compiled binary.

use std::path::PathBuf;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_ordo");

fn temp_project(tag: &str, ruleset: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ordo-validate-vars-it-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join("rulesets")).unwrap();
    std::fs::write(dir.join("ordo.yaml"), "project: min\n").unwrap();
    std::fs::write(dir.join("rulesets/min.json"), ruleset).unwrap();
    dir
}

fn run(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("failed to run ordo")
}

fn report(dir: &PathBuf) -> (bool, Vec<(Option<String>, String)>) {
    let out = run(dir, &["validate", "--json"]);
    let v: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).expect("validate --json");
    let row = v["rulesets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["ruleset"] == "min")
        .unwrap()
        .clone();
    let errors = row["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["step_id"].as_str().map(str::to_string),
                e["message"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    (
        out.status.success() && v["ok"] == serde_json::json!(true),
        errors,
    )
}

#[test]
fn validate_reports_undefined_variable_with_step_id() {
    let dir = temp_project(
        "undefined",
        r#"{
          "config": { "name": "min", "version": "1.0.0" },
          "startStepId": "d",
          "steps": [
            { "id": "d", "name": "D", "type": "decision",
              "branches": [ { "id": "b0", "condition": "$undefined_var == 1", "nextStepId": "t" } ],
              "defaultNextStepId": "t" },
            { "id": "t", "name": "T", "type": "terminal", "code": "OK" }
          ]
        }"#,
    );

    let (ok, errors) = report(&dir);
    assert!(!ok, "validate should fail on an undefined variable");
    assert_eq!(
        errors.len(),
        1,
        "one undefined variable expected: {errors:?}"
    );
    assert_eq!(errors[0].0.as_deref(), Some("d"));
    assert!(
        errors[0].1.contains("$undefined_var"),
        "message should name the variable: {}",
        errors[0].1
    );
}

#[test]
fn validate_accepts_assigned_variables_and_external_data() {
    let dir = temp_project(
        "defined",
        r#"{
          "config": { "name": "min", "version": "1.0.0" },
          "startStepId": "d",
          "steps": [
            { "id": "d", "name": "D", "type": "decision",
              "branches": [ { "id": "b0", "condition": "$total > 0 && $data.limits.max > 0", "nextStepId": "a" } ],
              "defaultNextStepId": "a" },
            { "id": "a", "name": "A", "type": "action",
              "assignments": [ { "name": "total", "value": "1" } ],
              "nextStepId": "t" },
            { "id": "t", "name": "T", "type": "terminal", "code": "OK" }
          ]
        }"#,
    );

    let (ok, errors) = report(&dir);
    assert!(
        ok,
        "assigned variable and $data must not be reported: {errors:?}"
    );
}
