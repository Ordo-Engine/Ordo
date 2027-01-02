//! Rulesets in the Ordo rule language (`rulesets/<name>.ordo`), driven through
//! the real `ordo` binary.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_ordo");

const LIMITS: &str = r#"# Owned by the limits team
ruleset "limits" {
  version = "1.0.0"
  start   = check

  input { amount : number }
}

decision check "Check" {
  when amount <= 10000 -> ok  # agreed in June
  else                 -> too_much
}

result ok {
  code = "OK"
  output { amount = amount }
}

result too_much {
  code = "TOO_MUCH"
}
"#;

const TESTS: &str = r#"[
  { "name": "small", "input": { "amount": 5 }, "expect": { "code": "OK" } },
  { "name": "large", "input": { "amount": 20000 }, "expect": { "code": "TOO_MUCH" } }
]"#;

struct TempProject(PathBuf);

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl TempProject {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ordo-rule-text-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["rulesets", "tests"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let project = Self(dir);
        project.write("ordo.yaml", "project: t\norg_id: o\nproject_id: p\n");
        project
    }

    /// With the ruleset `limits` and its tests.
    fn with_limits(tag: &str) -> Self {
        let project = Self::new(tag);
        project.write("rulesets/limits.ordo", LIMITS);
        project.write("tests/limits.json", TESTS);
        project
    }

    fn write(&self, file: &str, content: impl AsRef<[u8]>) {
        std::fs::write(self.0.join(file), content).unwrap();
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.0.join(file)).unwrap()
    }

    fn has(&self, file: &str) -> bool {
        self.0.join(file).is_file()
    }

    fn run(&self, args: &[&str]) -> Output {
        command(&self.0, args).output().unwrap()
    }

    /// The output of a command that must succeed.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "`ordo {}` failed\n{}{}",
            args.join(" "),
            stdout(&out),
            stderr(&out)
        );
        stdout(&out)
    }

    /// Everything a command that must fail prints.
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let text = stdout(&out) + &stderr(&out);
        assert!(
            !out.status.success(),
            "`ordo {}` passed\n{text}",
            args.join(" ")
        );
        text
    }
}

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(BIN);
    command.args(args).current_dir(dir).env("NO_COLOR", "1");
    command
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn git(dir: &Path, args: &[&str]) {
    let identity = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "-c",
        "commit.gpgsign=false",
    ];
    let out = Command::new("git")
        .args(identity)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", stderr(&out));
}

#[test]
fn every_offline_command_reads_rule_text() {
    let project = TempProject::with_limits("offline");
    assert!(project.ok(&["validate"]).contains("✓ limits"));
    assert!(project.ok(&["lint"]).contains("✓ limits"));
    assert!(project.ok(&["test"]).contains("2 passed"));
    assert!(project
        .ok(&["test", "rulesets/limits.ordo"])
        .contains("2 passed"));
    let trace = project.ok(&["trace", "limits", "--input", r#"{"amount":10001}"#]);
    assert!(
        trace.contains("TOO_MUCH") && trace.contains("check -> too_much"),
        "{trace}"
    );

    project.write(
        "captured.jsonl",
        r#"{"ruleset":"limits","input":{"amount":7},"code":"OK","output":{"amount":7}}"#,
    );
    project.ok(&["replay", "captured.jsonl", "--fail-on-flip"]);

    // As a single file, outside the project commands
    let file = "rulesets/limits.ordo";
    let exec = project.ok(&["exec", "--rule", file, "--input", r#"{"amount":5}"#]);
    assert!(exec.contains("OK"), "{exec}");
    let args = ["test", "--rule", file, "--tests", "tests/limits.json"];
    assert!(project.ok(&args).contains("2 passed"));
}

#[test]
fn fmt_formats_rule_text_and_keeps_its_comments() {
    let project = TempProject::with_limits("fmt");
    assert!(project.ok(&["fmt"]).contains("already formatted"));
    assert_eq!(project.read("rulesets/limits.ordo"), LIMITS);

    let untidy = LIMITS.replace(
        "  when amount <= 10000 -> ok  # agreed",
        "when amount<=10000->ok # agreed",
    );
    project.write("rulesets/limits.ordo", &untidy);
    assert!(project
        .fails(&["fmt", "--check"])
        .contains("would reformat limits"));
    assert_eq!(project.read("rulesets/limits.ordo"), untidy);
    project.ok(&["fmt", "limits"]);
    assert_eq!(project.read("rulesets/limits.ordo"), LIMITS);
}

#[test]
fn errors_name_the_file_the_line_and_the_column() {
    let project = TempProject::with_limits("errors");
    let broken = LIMITS
        .replace("amount <= 10000 -> ok", "amount <= 10000 ok")
        .replace("else                 -> too_much", "else -> too_mcuh")
        .replace("amount : number", "amount : int");
    project.write("rulesets/limits.ordo", &broken);
    let expected = "✗ limits
    rulesets/limits.ordo:6:20: `int` is not a type: did you mean `number`?
      6 |   input { amount : int }
        |                    ^
    rulesets/limits.ordo:10:24: expected `->` and the next step after the condition, found `ok`
      10 |   when amount <= 10000 ok  # agreed in June
         |                        ^
";
    assert_eq!(project.fails(&["validate"]), expected);
    // Commands that run the rules say the same.
    for args in [
        &["test"][..],
        &["trace", "limits"],
        &["fmt"],
        &["convert", "limits"],
    ] {
        let text = project.fails(args);
        assert!(
            text.contains("rulesets/limits.ordo:10:24: expected `->`"),
            "{args:?}: {text}"
        );
    }

    // A step that does not exist, and a field the schema does not have
    project.write(
        "rulesets/limits.ordo",
        LIMITS.replace("-> too_much", "-> too_mcuh"),
    );
    assert!(project.fails(&["test"]).contains(
        "rulesets/limits.ordo:11:27: there is no step called `too_mcuh`: did you mean `too_much`?"
    ));
    project.write(
        "rulesets/limits.ordo",
        LIMITS.replace("when amount", "when amuont"),
    );
    let text = project.fails(&["validate"]);
    assert!(
        text.contains("[check] `amuont` is not in the input schema (line 9)"),
        "{text}"
    );

    project.write("rulesets/limits.ordo", &broken);
    let out = project.run(&["validate", "--json"]);
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let error = &report["rulesets"][0]["errors"][1];
    assert_eq!((&error["line"], &error["column"]), (&json!(10), &json!(24)));
    assert_eq!(
        error["message"],
        "expected `->` and the next step after the condition, found `ok`"
    );
}

#[test]
fn two_files_for_one_ruleset_are_an_error_everywhere() {
    let project = TempProject::with_limits("twice");
    let json = project.ok(&["convert", "limits"]);
    project.write("rulesets/limits.json", &json);
    let commands: [&[&str]; 10] = [
        &["validate"],
        &["lint"],
        &["test"],
        &["test", "limits"],
        &["trace", "limits"],
        &["fmt"],
        &["impact", "limits"],
        &["convert", "limits"],
        &["convert", "--to", "ordo", "--replace"],
        &["new", "ruleset", "limits"],
    ];
    for args in commands {
        let text = project.fails(args);
        let expected = match args[0] {
            "new" => "already exists",
            _ => "exists twice, as rulesets/limits.json and rulesets/limits.ordo",
        };
        assert!(text.contains(expected), "{args:?}: {text}");
    }
    assert_eq!(project.read("rulesets/limits.ordo"), LIMITS);
    assert_eq!(project.read("rulesets/limits.json"), json);
}

#[test]
fn convert_changes_no_file_unless_asked() {
    let project = TempProject::with_limits("convert");

    // Printed by default, with a note about the comments
    let out = project.run(&["convert", "limits"]);
    assert!(out.status.success());
    let json: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(json["startStepId"], "check");
    assert!(
        stderr(&out).contains("2 comments in") && stderr(&out).contains("cannot be kept"),
        "{}",
        stderr(&out)
    );
    assert!(!project.has("rulesets/limits.json"));

    // To a file that does not exist yet
    project.ok(&["convert", "limits", "-o", "limits.json"]);
    let text = project.fails(&["convert", "limits", "-o", "limits.json"]);
    assert!(text.contains("limits.json already exists"), "{text}");
    assert!(project.has("rulesets/limits.ordo"));

    // There and back
    let out = project.run(&["convert", "limits", "--replace"]);
    assert!(stderr(&out).contains("2 comments"), "{}", stderr(&out));
    assert!(project.has("rulesets/limits.json") && !project.has("rulesets/limits.ordo"));
    assert!(project.ok(&["fmt"]).contains("already formatted"));
    assert!(project.ok(&["test"]).contains("2 passed"));
    project.ok(&["convert", "--to", "ordo", "--replace"]);
    assert!(!project.has("rulesets/limits.json"));
    let without_comments = LIMITS
        .replace("# Owned by the limits team\n", "")
        .replace("  # agreed in June", "");
    assert_eq!(project.read("rulesets/limits.ordo"), without_comments);

    // A single file outside a project
    let elsewhere = TempProject::new("convert-file");
    std::fs::remove_file(elsewhere.0.join("ordo.yaml")).unwrap();
    elsewhere.write("a.ordo", LIMITS);
    elsewhere.ok(&["convert", "a.ordo", "--replace"]);
    assert!(elsewhere.has("a.json") && !elsewhere.has("a.ordo"));
}

#[test]
fn convert_says_what_is_lost_and_refuses_what_has_no_text_form() {
    let project = TempProject::with_limits("lossy");
    let mut json: Value = serde_json::from_str(&project.ok(&["convert", "limits"])).unwrap();
    std::fs::remove_file(project.0.join("rulesets/limits.ordo")).unwrap();
    json["steps"][0]["position"] = json!({ "x": 1, "y": 2 });
    json["steps"][0]["branches"][0]["id"] = json!("small");
    project.write("rulesets/limits.json", json.to_string());
    let out = project.run(&["convert", "limits", "--json"]);
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        report["not_kept"],
        json!(["not kept in .ordo text: branch ids, canvas positions"])
    );

    json["steps"][0]["branches"][0]["condition"] = json!("amount <=");
    project.write("rulesets/limits.json", json.to_string());
    let text = project.fails(&["convert", "limits", "--replace"]);
    assert!(
        text.contains("step `check`: `amount <=` is not a valid expression"),
        "{text}"
    );
    assert!(project.has("rulesets/limits.json") && !project.has("rulesets/limits.ordo"));

    // The engine format has actions Studio does not know.
    project.write(
        "rulesets/limits.json",
        r#"{ "config": { "name": "limits", "entry_step": "a" }, "steps": {
            "a": { "id": "a", "name": "a", "type": "action", "next_step": "b", "actions": [
                { "action": "call_rule_set", "ruleset_name": "fraud", "result_variable": "f" }] },
            "b": { "id": "b", "name": "b", "type": "terminal", "result": { "code": "B" } } } }"#,
    );
    let text = project.fails(&["convert", "limits"]);
    assert!(
        text.contains("steps.a.actions") && text.contains("call_rule_set"),
        "{text}"
    );
}

#[test]
fn impact_compares_across_a_conversion() {
    let project = TempProject::with_limits("impact");
    project.ok(&["convert", "limits", "--replace"]);
    git(&project.0, &["init", "-q"]);
    git(&project.0, &["add", "-A"]);
    git(&project.0, &["commit", "-qm", "json"]);

    project.ok(&["convert", "limits", "--replace"]);
    let same = project.ok(&["impact", "limits"]);
    assert!(same.contains("no decision changed"), "{same}");

    let text = project
        .read("rulesets/limits.ordo")
        .replace("10000", "9000");
    project.write("rulesets/limits.ordo", text);
    let changed = project.ok(&["impact", "limits"]);
    assert!(changed.contains("OK → TOO_MUCH"), "{changed}");

    git(&project.0, &["add", "-A"]);
    git(&project.0, &["commit", "-qm", "text"]);
    let from_text = project.ok(&["impact", "limits", "--base", "HEAD"]);
    assert!(from_text.contains("no decision changed"), "{from_text}");
}

/// Compiled rulesets end in `.ordo` too. They were never part of a project,
/// and a compiled copy next to its source is not a second version of it.
#[test]
fn a_compiled_file_is_not_taken_for_rule_text() {
    use ordo_core::prelude::{RuleSet, RuleSetCompiler, Step, TerminalResult};
    let mut ruleset = RuleSet::new("limits", "end");
    ruleset.add_step(Step::terminal(
        "end",
        "End",
        TerminalResult::new("COMPILED"),
    ));
    let compiled = RuleSetCompiler::compile(&ruleset).unwrap().serialize();

    let project = TempProject::with_limits("compiled");
    project.ok(&["convert", "limits", "--replace"]);
    project.write("rulesets/limits.ordo", &compiled);
    project.write("rulesets/other.ordo", &compiled);
    assert!(project.ok(&["test"]).contains("2 passed"));
    assert!(!project.ok(&["validate"]).contains("other"));
    assert!(project
        .fails(&["validate", "other"])
        .contains("is a compiled ruleset"));

    let exec = project.ok(&["exec", "--rule", "rulesets/limits.ordo"]);
    assert!(exec.contains("COMPILED"), "{exec}");
    // A damaged compiled file is still reported as one.
    project.write("rulesets/limits.ordo", &compiled[..20]);
    let text = project.fails(&["exec", "--rule", "rulesets/limits.ordo"]);
    assert!(text.contains("Failed to load compiled rule"), "{text}");
    project.write("rulesets/limits.ordo", [0xff, 0xfe, 0x00]);
    let text = project.fails(&["exec", "--rule", "rulesets/limits.ordo"]);
    assert!(text.contains("neither a compiled ruleset"), "{text}");
}

#[test]
fn a_guard_policy_can_be_rule_text() {
    let project = TempProject::new("guard");
    project.ok(&["guard", "init", "."]);
    let guard = project.0.join(".ordo-guard");
    let convert = command(&guard, &["convert", "policy", "--replace"])
        .output()
        .unwrap();
    assert!(convert.status.success(), "{}", stderr(&convert));
    project.ok(&["guard", "test"]);

    let mut hook = command(&project.0, &["guard", "hook"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let event = r#"{"tool_name":"Bash","tool_input":{"command":"rm -rf /"}}"#;
    hook.stdin
        .take()
        .unwrap()
        .write_all(event.as_bytes())
        .unwrap();
    let answer = stdout(&hook.wait_with_output().unwrap());
    assert!(answer.contains("\"deny\""), "{answer}");

    // An upgrade does not put a second policy next to it.
    assert!(project
        .ok(&["guard", "upgrade"])
        .contains("rulesets/policy.ordo: kept"));
    assert!(!guard.join("rulesets/policy.json").exists());
    project.ok(&["guard", "upgrade", "--force"]);
    assert!(guard.join("rulesets/policy.json").is_file());
    assert!(guard.join("rulesets/policy.ordo.bak").is_file());
    assert!(!guard.join("rulesets/policy.ordo").exists());
    project.ok(&["guard", "test"]);
}

/// A platform that has one draft, for two requests: read it, then save it.
/// Returns the saved body.
fn platform(draft: Value) -> (String, std::thread::JoinHandle<Value>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let answer = json!({ "name": "limits", "draft_seq": 3, "draft": draft }).to_string();
        loop {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            let body = loop {
                let n = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&request).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .strip_prefix("content-length:")?
                            .trim()
                            .parse()
                            .ok()
                    })
                    .unwrap_or(0);
                if body.len() >= length {
                    break body.to_string();
                }
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{answer}",
                answer.len()
            )
            .unwrap();
            if request.starts_with(b"PUT") {
                return serde_json::from_str(&body).unwrap();
            }
        }
    });
    (url, server)
}

#[test]
fn push_keeps_the_layout_made_in_studio() {
    let project = TempProject::with_limits("push");
    let mut draft: Value = serde_json::from_str(&project.ok(&["convert", "limits"])).unwrap();
    draft["steps"][0]["position"] = json!({ "x": 10, "y": 20 });
    draft["steps"][0]["branches"][0]["id"] = json!("small");
    let (url, server) = platform(draft);

    project.write("rulesets/limits.ordo", LIMITS.replace("10000", "9000"));
    let out = command(&project.0, &["push", "limits", "--rulesets-only"])
        .env("ORDO_TOKEN", "t")
        .env("ORDO_API_URL", &url)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert!(
        stdout(&out).contains("pushed (2 comments stay in the file"),
        "{}",
        stdout(&out)
    );

    let saved = server.join().unwrap();
    assert_eq!(saved["expected_seq"], 3);
    let step = &saved["ruleset"]["steps"][0];
    assert_eq!(step["position"], json!({ "x": 10, "y": 20 }));
    assert_eq!(step["branches"][0]["id"], "small");
    assert_eq!(step["branches"][0]["condition"], "amount <= 9000");
}
