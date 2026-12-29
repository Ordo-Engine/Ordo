//! `ordo validate` warns about a `first`-hit decision table with no `default`
//! row (an unmatched input fails only at run time), and turns the warning into
//! an error when the ruleset opts in with `requireDefault`.

use std::path::PathBuf;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_ordo");

fn temp_project(tag: &str, ruleset: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ordo-validate-default-it-{tag}-{}-{}",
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

fn validate_json(dir: &PathBuf) -> serde_json::Value {
    let out: Output = Command::new(BIN)
        .args(["validate", "--json"])
        .current_dir(dir)
        .output()
        .expect("failed to run ordo");
    serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).expect("validate --json")
}

fn report_row(v: &serde_json::Value) -> serde_json::Value {
    v["rulesets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["ruleset"] == "min")
        .unwrap()
        .clone()
}

/// `config` is added to the ruleset's config, e.g. `, "requireDefault": true`.
fn ruleset(config: &str) -> String {
    format!(
        r#"{{
          "config": {{ "name": "min", "version": "1.0.0"{config} }},
          "startStepId": "tbl",
          "steps": [
            {{ "id": "tbl", "name": "Tbl", "type": "decision_table",
              "hitPolicy": "first", "inputs": ["amount"], "outputs": ["tier"],
              "rules": [ {{ "when": [">= 100"], "then": ["high"] }} ],
              "nextStepId": "t" }},
            {{ "id": "t", "name": "T", "type": "terminal", "code": "OK" }}
          ]
        }}"#
    )
}

#[test]
fn first_hit_table_without_default_is_a_warning_by_default() {
    let dir = temp_project("warn", &ruleset(""));
    let v = validate_json(&dir);
    assert_eq!(
        v["ok"],
        serde_json::json!(true),
        "warning must not fail validate"
    );
    let row = report_row(&v);
    assert_eq!(row["ok"], serde_json::json!(true));
    assert!(
        row["errors"].as_array().unwrap().is_empty(),
        "no errors expected: {row}"
    );
    let warnings = row["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "one warning expected: {row}");
    assert_eq!(warnings[0]["step_id"], serde_json::json!("tbl"));
    assert!(
        warnings[0]["message"].as_str().unwrap().contains("default"),
        "message should mention the missing default: {row}"
    );
}

#[test]
fn require_default_turns_the_warning_into_an_error_in_both_spellings() {
    for key in ["requireDefault", "require_default"] {
        let dir = temp_project(key, &ruleset(&format!(r#", "{key}": true"#)));
        let v = validate_json(&dir);
        assert_eq!(v["ok"], serde_json::json!(false), "{key}");
        let row = report_row(&v);
        let errors = row["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1, "{key}: one error expected: {row}");
        assert_eq!(errors[0]["step_id"], serde_json::json!("tbl"));
        assert!(errors[0]["message"]
            .as_str()
            .unwrap()
            .contains("has no `default` row"));
        assert!(row.get("warnings").is_none(), "{key}: {row}");
    }
}

#[test]
fn table_with_default_is_not_reported() {
    let dir = temp_project(
        "with-default",
        &ruleset("").replace(
            r#""rules": [ { "when": [">= 100"], "then": ["high"] } ],"#,
            r#""rules": [ { "when": [">= 100"], "then": ["high"] } ], "default": ["low"],"#,
        ),
    );
    let v = validate_json(&dir);
    assert_eq!(v["ok"], serde_json::json!(true));
    let row = report_row(&v);
    assert!(row.get("warnings").is_none(), "no warning expected: {row}");
}
