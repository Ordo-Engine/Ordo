use ordo_core::context::Value;
use ordo_core::rule::{RuleExecutor, RuleSet};
use serde_json::{json, Value as Json};

use super::*;

mod broken_input;
mod generated;

const ORDO: &str = include_str!("../testdata/every_construct.ordo");
const JSON: &str = include_str!("../testdata/every_construct.json");

fn studio(json: Json) -> StudioRuleSet {
    serde_json::from_value(json).unwrap()
}

fn to_json(ruleset: &StudioRuleSet) -> Json {
    serde_json::to_value(ruleset).unwrap()
}

fn read(text: &str) -> StudioRuleSet {
    Document::parse(text)
        .and_then(|d| d.to_studio())
        .unwrap_or_else(|e| panic!("{}\n{text}", render_all(&e, "file", text)))
}

fn engine(ruleset: &StudioRuleSet) -> RuleSet {
    RuleSet::try_from(ruleset.clone()).unwrap()
}

/// Every problem of a file, as `line:column message`.
fn errors(text: &str) -> Vec<String> {
    let problems = match Document::parse(text) {
        Ok(document) => match document.to_studio() {
            Ok(_) => document.broken_references(),
            Err(problems) => problems,
        },
        Err(problems) => problems,
    };
    problems
        .iter()
        .map(|d| format!("{}:{} {}", d.line, d.column, d.message))
        .collect()
}

/// A ruleset around the lines of one step called `s`.
fn with_step(head: &str, body: &str) -> String {
    format!(
        "ruleset \"r\" {{\n  start = s\n}}\n{head} s {{\n{body}\n}}\nresult end {{\n  code = \"E\"\n}}\n"
    )
}

fn step_errors(head: &str, body: &str) -> Vec<String> {
    errors(&with_step(head, body))
}

#[test]
fn every_construct_reads_as_the_json_form() {
    let text = read(ORDO);
    let json = studio(serde_json::from_str(JSON).unwrap());
    assert_eq!(to_json(&text), to_json(&json));
}

#[test]
fn every_construct_is_written_from_json_and_read_back() {
    let json = studio(serde_json::from_str(JSON).unwrap());
    let written = studio_to_text(&json).unwrap();
    assert!(written.notes.is_empty(), "{:?}", written.notes);
    let back = read(&written.text);
    assert_eq!(to_json(&back), to_json(&json));
    assert_eq!(
        Document::parse(&written.text).unwrap().to_string(),
        written.text
    );
}

#[test]
fn formatting_keeps_comments_and_settles_at_once() {
    let source = r##"#!first

#   about the ruleset
ruleset "r"   {# open
start=s# where


# before input
  input { a {# a
  b:number#b
 # end of a
 } }
  # end of ruleset
}#closed
decision s
{
  when a.b<1# why
     && a.b>0 # and this
   # still the condition
     ->end#label
  when a.b in [1,# one
    2 ] -> end
  # before else
  else->end
}
# the end
result end{code="E"}

# after everything

"##;
    let document = Document::parse(source).unwrap();
    assert_eq!(document.comments(), 18);
    let text = document.to_string();
    let expected = r##"#!first

#   about the ruleset
ruleset "r" {  # open
  start = s  # where

  # before input
  input {
    a {  # a
      b : number  #b
      # end of a
    }
  }
  # end of ruleset
}  #closed

decision s {
  when a.b < 1  # why
    && a.b > 0  # and this
    # still the condition
    -> end  #label
  when a.b in [1,  # one
    2] -> end
  # before else
  else -> end
}

# the end
result end {
  code = "E"
}

# after everything
"##;
    assert_eq!(text, expected);
    assert_eq!(Document::parse(&text).unwrap().to_string(), text);
}

#[test]
fn errors_say_where_and_what_was_expected() {
    let first = |head: &str, body: &str| step_errors(head, body).remove(0);
    assert_eq!(
        first("decision", "  when a < 18 end"),
        "5:15 expected `->` and the next step after the condition, found `end`"
    );
    assert_eq!(
        first("decision", "  when a < 18"),
        "5:14 expected `->` and the next step after the condition, found the end of the line"
    );
    assert_eq!(
        first("decision", "  when a = 18 -> end"),
        "5:10 use `==` to compare: a single `=` sets a value"
    );
    assert_eq!(
        first("decision", "  when a < -> end"),
        "5:11 expected a value after `<`"
    );
    assert_eq!(
        first("decision", "  wehn a < 1 -> end"),
        "5:3 unknown word `wehn`: did you mean `when`?"
    );
    assert_eq!(
        first("action", "  $x = 1\n  -> end"),
        "5:3 write `x` without the `$` here: `$` is only for reading a variable"
    );
    assert_eq!(
        first("action", "  x = round(1, 2\n  y = 2\n  -> end"),
        "5:12 this `(` is never closed"
    );
    assert_eq!(
        first("table", "  | a | b => c |\n  | 1 => 2 |\n  -> end"),
        "6:3 this row has 1 cell before the `=>`, expected 2 (a | b)"
    );
    assert_eq!(
        first("table", "  | a => c |\n  | gold => 2 |\n  -> end"),
        "6:5 put a text in quotes: \"gold\". To compare with a field, write `== gold`"
    );
    assert_eq!(
        errors("ruleset \"r\" {\n  start = s\n  input {\n    a : int\n  }\n}"),
        ["4:9 `int` is not a type: did you mean `number`?"]
    );
    assert_eq!(
        errors("ruleset “r” {\n  start = s\n}"),
        ["1:9 write texts in straight quotes: `\"` instead of `“`"]
    );
}

/// Words of the language are also names of fields and variables.
#[test]
fn keywords_can_be_names() {
    let text = with_step(
        "action",
        "  call = 1\n  log  = call and when\n  x    = call\n  in   = x or in\n  not  = input.table\n  -> end",
    );
    let json = to_json(&read(&text));
    let names: Vec<&str> = json["steps"][0]["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["call", "log", "x", "in", "not"]);
    assert_eq!(json["steps"][0]["externalCalls"], json!([]));
}

#[test]
fn one_run_reports_every_broken_statement() {
    let found = step_errors(
        "decision",
        "  when a = 1 -> end\n  when b > 1 -> end\n  when c > -> end\n  else end",
    );
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found[0].starts_with("5:") && found[1].starts_with("7:") && found[2].starts_with("8:"));

    // A missing `}` is one error and does not hide the ones after it.
    let found = errors(
        "ruleset \"r\" {\n  start = a\n\ndecision a {\n  else -> b\n\naction b {\n  $x = 1\n  -> c\n}\n",
    );
    assert_eq!(
        found,
        [
            "4:1 expected `}` to close `ruleset r` (opened on line 1), found `decision`",
            "7:1 expected `}` to close `decision a` (opened on line 4), found `action`",
            "8:3 write `x` without the `$` here: `$` is only for reading a variable",
        ]
    );
}

#[test]
fn what_cannot_work_is_refused() {
    let first = |head: &str, body: &str| step_errors(head, body).remove(0);
    assert_eq!(
        first("decision", "  when a -> edn\n  else -> end"),
        "5:13 there is no step called `edn`: did you mean `end`?"
    );
    assert_eq!(
        first("action", "  x = 1"),
        "4:8 `s` does not say which step comes next: add `-> <step>` as its last line"
    );
    // The engine would set `y` before it makes the call.
    assert!(
        first("action", "  x = call \"s\" \"m\"\n  y = $x\n  -> end")
            .contains("an action sets its variables before it calls and logs: move `y = …` up")
    );
    assert!(first(
        "table",
        "  | a => b |\n  | else => 1 |\n  | 1 => 2 |\n  -> end"
    )
    .contains("the `else` row is the last row"));
    assert!(first(
        "table",
        "  hit = collect\n  | a => b |\n  | else => 1 |\n  -> end"
    )
    .contains("has no `else` row"));
    assert!(first(
        "table",
        "  aggregate = sum\n  | a => b |\n  | 1 => 1 |\n  -> end"
    )
    .contains("`aggregate` needs `hit = collect`"));
    assert!(first("result", "  message = \"x\"").contains("has no `code"));
    assert_eq!(
        first("result", "  code = \"A\"\n  message = \"Hi \" + name"),
        "6:19 `message` is a fixed text, not an expression: put computed values in `output`"
    );
    assert!(first("run", "  sub_rule = nope\n  -> end").contains("no sub-rule called `nope`"));
    assert!(
        errors("result a {\n  code = \"A\"\n}\nresult a {\n  code = \"B\"\n}\n")
            .iter()
            .any(|e| e.contains("there is already a step called `a`"))
    );
    assert!(errors("")[0].contains("a `ruleset \"<name>\" { … }` block is missing"));
}

#[test]
fn cells_keep_the_meaning_the_engine_gives_them() {
    // JSON cell, text cell, JSON cell read back
    let cells = [
        (json!(null), "-", json!("-")),
        (json!("*"), "-", json!("-")),
        (json!(""), "-", json!("-")),
        (json!("gold"), "\"gold\"", json!("gold")),
        (json!(" gold "), "\"gold\"", json!("gold")),
        (json!("wait..."), "\"wait...\"", json!("wait...")),
        (
            json!("== \"in stock\""),
            "== \"in stock\"",
            json!("== \"in stock\""),
        ),
        (json!(">=18"), ">= 18", json!(">= 18")),
        (json!("1 .. 1e3"), "1..1000.0", json!("1..1000.0")),
        (json!("=a>1&&b"), "", json!(null)),
        (
            json!("= a > 1 && b"),
            "when a > 1 && b",
            json!("= a > 1 && b"),
        ),
        (json!("in [1, 2]"), "in [1, 2]", json!("in [1, 2]")),
        (json!([1, "x"]), "[1, \"x\"]", json!([1, "x"])),
        (json!(false), "false", json!(false)),
        (json!(-2.0), "-2.0", json!(-2.0)),
    ];
    for (cell, text, back) in cells {
        let table = studio(json!({
            "config": { "name": "t" },
            "startStepId": "t",
            "steps": [
                { "id": "t", "name": "t", "type": "decision_table", "inputs": ["a"], "outputs": ["o"],
                  "rules": [{ "when": [cell], "then": [1] }], "nextStepId": "e" },
                { "id": "e", "name": "e", "type": "terminal", "code": "E" }
            ]
        }));
        if text.is_empty() {
            // `&&b` does not parse in the engine either.
            assert!(studio_to_text(&table).is_err());
            continue;
        }
        let written = studio_to_text(&table).unwrap().text;
        assert!(
            written.contains(&format!("\n  | {text} ")),
            "{cell} became\n{written}"
        );
        let read = to_json(&read(&written));
        assert_eq!(read["steps"][0]["rules"][0]["when"][0], back);
    }
    // Texts that look like something else, written by hand
    for text in ["-", "", "in stock", "= x", "1..2", ">= 5", " x "] {
        let table = with_step(
            "table",
            &format!("  | a => o |\n  | \"{text}\" => \"{text}\" |\n  -> end"),
        );
        let mut ruleset = engine(&read(&table));
        ruleset.compile().unwrap();
        for (input, output) in [(text, Some(text)), ("other", None)] {
            let input: Value = serde_json::from_value(json!({ "a": input })).unwrap();
            let run = RuleExecutor::new().execute(&ruleset, input);
            assert_eq!(run.is_ok(), output.is_some(), "{text:?}");
        }
    }
}

#[test]
fn a_ruleset_without_a_text_form_is_refused_with_every_reason() {
    let draft = studio(json!({
        "config": { "name": "draft" },
        "startStepId": "a",
        "steps": [
            { "id": "a", "name": "a", "type": "decision", "branches": [
                { "id": "1", "condition": "x >", "nextStepId": "b" },
                { "id": "2", "condition": "", "nextStepId": "b" }
            ]},
            { "id": "b", "name": "b", "type": "terminal", "code": "B", "output": [
                { "name": "o", "value": { "type": "variable", "path": "items[0]" } }
            ]}
        ]
    }));
    let reasons = studio_to_text(&draft).unwrap_err();
    assert_eq!(reasons.len(), 3, "{reasons:?}");
    assert!(reasons[0].starts_with("step `a`: `x >` is not a valid expression"));
    assert!(reasons[2].starts_with("step `b`: `items[0]` cannot be written"));
}

#[test]
fn a_computed_message_is_written_as_the_engine_shows_it() {
    let ruleset = studio(json!({
        "config": { "name": "r" },
        "startStepId": "a",
        "steps": [
            { "id": "a", "name": "a", "type": "action", "nextStepId": "b",
              "logging": { "message": "x + 1", "level": "loud" } },
            { "id": "b", "name": "b", "type": "terminal", "code": "B",
              "message": { "type": "function", "name": "upper", "args": [{ "type": "variable", "path": "x" }] } }
        ]
    }));
    let written = studio_to_text(&ruleset).unwrap();
    assert!(written.text.contains("log \"(x + 1)\""), "{}", written.text);
    assert!(written.text.contains("message = \"upper(x)\""));
    assert_eq!(written.notes.len(), 3, "{:?}", written.notes);
}

#[test]
fn an_open_connection_is_kept() {
    let draft = studio(json!({
        "config": { "name": "draft" },
        "startStepId": "",
        "steps": [{ "id": "a", "name": "a", "type": "action", "nextStepId": "" }]
    }));
    let text = studio_to_text(&draft).unwrap().text;
    assert!(text.contains("start = \"\"") && text.contains("-> \"\""));
    assert_eq!(to_json(&read(&text)), to_json(&draft));
}

#[test]
fn conversion_lists_what_the_text_does_not_hold() {
    let mut json: Json = serde_json::from_str(JSON).unwrap();
    json["steps"][0]["position"] = json!({ "x": 1, "y": 2 });
    json["steps"][1]["position"] = json!({ "x": 1, "y": 2 });
    json["steps"][0]["branches"][0]["id"] = json!("underage");
    json["steps"][4]["assetRef"] = json!({ "scope": "org", "name": "risk" });
    json["subRules"]["risk_score"]["steps"][0]["position"] = json!({ "x": 1, "y": 2 });
    json["groups"] = json!([{ "id": "g", "stepIds": ["grade"] }]);
    json["metadata"] = json!({ "createdAt": "2026-01-01" });
    let text = studio_to_text(&studio(json.clone())).unwrap().text;
    let dropped = dropped_data(&json, &read(&text));
    assert_eq!(
        dropped,
        [
            "step groups",
            "the editor's time stamps",
            "`steps.assetRef`",
            "branch ids",
            "canvas positions (2)",
            "canvas positions",
        ]
    );
    let same: Json = serde_json::from_str(JSON).unwrap();
    assert!(dropped_data(&same, &read(ORDO)).is_empty());
}

#[test]
fn an_upload_keeps_the_layout_made_in_studio() {
    let mut old: Json = serde_json::from_str(JSON).unwrap();
    old["steps"][0]["position"] = json!({ "x": 10, "y": 20 });
    old["steps"][0]["branches"][0]["id"] = json!("underage");
    old["steps"][0]["branches"][1]["id"] = json!("hard_rules-b0");
    old["steps"][4]["assetRef"] = json!({ "scope": "org", "name": "risk" });
    old["subRules"]["risk_score"]["steps"][0]["position"] = json!({ "x": 1, "y": 2 });
    old["groups"] = json!([{ "id": "g", "stepIds": ["grade", "gone"] }]);

    // A branch to another step is now the first one.
    let text = ORDO.replace(
        "  when applicant.age < 18 -> reject",
        "  when applicant.age < 1 -> accept\n  when applicant.age < 18 -> reject",
    );
    let mut new = to_json(&read(&text));
    keep_editor_data(&mut new, &old);
    assert_eq!(new["steps"][0]["position"], json!({ "x": 10, "y": 20 }));
    assert_eq!(new["steps"][4]["assetRef"]["name"], "risk");
    assert_eq!(new["groups"], json!([{ "id": "g", "stepIds": ["grade"] }]));
    assert_eq!(
        new["subRules"]["risk_score"]["steps"][0]["position"],
        json!({ "x": 1, "y": 2 })
    );
    let ids: Vec<&str> = new["steps"][0]["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["hard_rules-b0-new1", "hard_rules-b0", "underage"]);
}

#[test]
fn steps_are_found_by_the_label_the_engine_reports() {
    let document = Document::parse(ORDO).unwrap();
    let line = |label: &str| {
        document
            .step_line(label)
            .map(|l| ORDO.lines().nth(l - 1).unwrap())
    };
    assert_eq!(
        line("hard_rules"),
        Some("decision hard_rules \"Hard rules\" {")
    );
    assert_eq!(line("risk_score/score"), Some("  action score {"));
    assert_eq!(line("nope"), None);
}

/// The examples in the docs are correct and formatted.
#[test]
fn the_examples_in_the_docs_are_valid() {
    let docs = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ordo-editor/apps/docs");
    for (page, count) in [("ordo-language", 9), ("decision-table", 1)] {
        for lang in ["en", "zh"] {
            let file = format!("{lang}/guide/{page}.md");
            let text = std::fs::read_to_string(format!("{docs}/{file}")).unwrap();
            // Git checks text out with CRLF on Windows.
            let text = text.replace("\r\n", "\n");
            let examples: Vec<&str> = text
                .split("```ordo\n")
                .skip(1)
                .map(|rest| rest.split("```").next().unwrap())
                .collect();
            assert_eq!(examples.len(), count, "{file}");
            for example in examples {
                let document = Document::parse(example)
                    .unwrap_or_else(|e| panic!("{file}: {}", render_all(&e, "example", example)));
                assert_eq!(document.to_string(), example, "{file}");
                if example.contains("result ") && example.contains("ruleset ") {
                    assert!(document.broken_references().is_empty());
                    document.to_studio().unwrap();
                }
            }
        }
    }
}
