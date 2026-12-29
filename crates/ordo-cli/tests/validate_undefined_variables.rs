//! `ordo validate` must report a `$name` variable that nothing in the ruleset
//! assigns — at run time it silently reads as missing — while leaving defined
//! variables and `$data` alone. Drives the real compiled binary.

use std::path::{Path, PathBuf};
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

#[test]
fn validate_accepts_expanded_concepts_and_reports_a_typo_in_a_sub_rule() {
    let dir = temp_project(
        "concepts",
        r#"{
          "config": { "name": "min", "version": "1.0.0" },
          "startStepId": "d",
          "steps": [
            { "id": "d", "name": "D", "type": "decision",
              "branches": [ { "id": "b0", "condition": "net > 10", "nextStepId": "s" } ],
              "defaultNextStepId": "s" },
            { "id": "s", "name": "S", "type": "sub_rule", "refName": "fee",
              "bindings": [ { "field": "amount", "expr": "$net" } ],
              "outputs": [ { "parentVar": "fee", "childVar": "total" } ],
              "nextStepId": "t" },
            { "id": "t", "name": "T", "type": "terminal", "code": "OK",
              "output": [ { "name": "fee", "value": "$fee" } ] }
          ],
          "subRules": { "fee": { "entryStep": "a", "steps": [
            { "id": "a", "name": "A", "type": "action",
              "assignments": [ { "name": "total", "value": "net * $rtae" } ],
              "nextStepId": "e" },
            { "id": "e", "name": "E", "type": "terminal", "code": "OK" }
          ] } }
        }"#,
    );
    std::fs::write(
        dir.join("concepts.json"),
        r#"[ { "name": "gross", "expression": "amount * 1.2" },
             { "name": "net", "expression": "gross - 1", "dependencies": ["gross"] } ]"#,
    )
    .unwrap();

    let (_, errors) = report(&dir);
    assert_eq!(
        errors,
        [(
            Some("fee/a".to_string()),
            "`$rtae` is not defined by any step of this sub-rule".to_string()
        )]
    );
}

/// The rulesets this repository ships outside `examples/rule-packs` (those are
/// covered by `rule_packs.rs`): none of them may start to fail.
#[test]
fn validate_accepts_the_rulesets_shipped_in_the_repository() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut rulesets: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for entry in std::fs::read_dir(crates.join("ordo-platform/templates")).unwrap() {
        let template = entry.unwrap().path();
        if template.join("ruleset.json").is_file() {
            rulesets.push((
                template.join("ruleset.json"),
                Some(template.join("concepts.json")),
            ));
        }
    }
    assert!(rulesets.len() >= 2, "templates not found");
    for policy in ["policy-1.0.0.json", "policy-1.0.0-multi-agent.json"] {
        rulesets.push((crates.join("ordo-cli/src/guard/legacy").join(policy), None));
    }

    for (i, (ruleset, concepts)) in rulesets.iter().enumerate() {
        let text = std::fs::read_to_string(ruleset).unwrap();
        let dir = temp_project(&format!("shipped-{i}"), &text);
        if let Some(concepts) = concepts.as_ref().filter(|c| c.is_file()) {
            std::fs::copy(concepts, dir.join("concepts.json")).unwrap();
        }
        let (_, errors) = report(&dir);
        assert!(errors.is_empty(), "{}: {errors:?}", ruleset.display());
    }
}
