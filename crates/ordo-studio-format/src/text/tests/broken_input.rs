//! Broken files give errors. They never panic, hang or overflow the stack.

use super::generated::{ruleset, write, Random};
use super::*;

/// Parse a file that may be broken. What parses also formats.
fn survives(text: &str) -> bool {
    match Document::parse(text) {
        Ok(document) => {
            let _ = document.to_studio();
            let _ = document.broken_references();
            let formatted = document.to_string();
            let again = Document::parse(&formatted)
                .unwrap_or_else(|e| panic!("{}\n{text}", render_all(&e, "file", &formatted)));
            assert_eq!(again.to_string(), formatted, "{text}");
            assert_eq!(again.comments(), document.comments(), "{text}");
            true
        }
        Err(errors) => {
            assert!(!errors.is_empty());
            let lines = text.matches('\n').count() + 1;
            assert!(errors.iter().all(|e| (1..=lines).contains(&e.line)));
            let _ = render_all(&errors, "file", text);
            false
        }
    }
}

#[test]
fn a_file_cut_off_anywhere() {
    for (end, _) in ORDO.char_indices() {
        survives(&ORDO[..end]);
        survives(&ORDO[end..]);
    }
}

#[test]
fn random_damage() {
    const PIECES: &[&str] = &[
        "{",
        "}",
        "(",
        ")",
        "[",
        "]",
        "|",
        "||",
        "=>",
        "->",
        "=",
        "==",
        "\"",
        "'",
        "#",
        ",",
        ":",
        "?",
        "..",
        "-",
        "$",
        "\n",
        "\n\n",
        " ",
        "when",
        "else",
        "ruleset",
        "table x {",
        "sub_rule",
        "call",
        "log",
        "in",
        "not",
        "if",
        "then",
        "required",
        "array of",
        "input {",
        "…",
        "“",
        "\u{0}",
        "\\",
        "99999999999999999999",
        "1.",
        "é",
    ];
    let mut parsed = 0;
    let runs = 1000;
    for seed in 0..runs {
        let r = &mut Random(seed);
        let source = match r.below(3) {
            0 => write(&ruleset(seed % 40)),
            _ => ORDO.to_string(),
        };
        let mut chars: Vec<char> = source.chars().collect();
        for _ in 0..1 + r.below(3) {
            let at = r.below(chars.len());
            let end = (at + r.below(12)).min(chars.len());
            let piece = PIECES[r.below(PIECES.len())].chars();
            match r.below(4) {
                0 => drop(chars.drain(at..end)),
                1 => drop(chars.splice(at..at, piece)),
                2 => drop(chars.splice(at..end, piece)),
                _ => {
                    let moved: Vec<char> = chars[at..end].to_vec();
                    let to = r.below(chars.len());
                    chars.splice(to..to, moved);
                }
            }
        }
        parsed += usize::from(survives(&chars.into_iter().collect::<String>()));
    }
    // Both outcomes are tested.
    assert!((50..950).contains(&parsed), "{parsed} of {runs} parsed");
}

#[test]
fn very_deep_and_very_long() {
    let many = |s: &str| s.repeat(20_000);
    for text in [
        many("{"),
        many("}"),
        many("("),
        many("| "),
        many("sub_rule a {\n"),
        many("decision a {\n"),
        many("ruleset \"a\" {"),
        many("# comment\n"),
        many("\n"),
        many("\""),
        many("-"),
        many("ruleset \"r\" {\n  input {\n"),
        format!("ruleset \"r\" {{\n input {{ {}", many("a {")),
        format!("ruleset \"r\" {{\n input {{ a : {}", many("array of ")),
        format!("ruleset \"r\" {{\n tags = {}", many("[")),
        format!("ruleset \"r\" {{\n tags = {}{}", many("["), many("]")),
        format!("ruleset \"r\" {{\n description = \"{}\"", many("long ")),
        with_step("decision", &format!("  when {} -> end", many("!"))),
        with_step("decision", &format!("  when a{} -> end", many(" + a"))),
        with_step("decision", &format!("  when a{} -> end", many("\n + a"))),
        with_step(
            "decision",
            &format!("  when {}a{} -> end", many("("), many(")")),
        ),
        with_step("decision", &many("  when a = 1 -> end\n")),
        with_step("decision", &many("  when a > 1 -> nowhere\n")),
        with_step("table", &format!("  |{}", many(" a |"))),
        with_step(
            "table",
            &format!("  | a => b |\n{}  -> end", many("  | 1 => 2 |\n")),
        ),
        with_step(
            "table",
            &format!("  | a => b |\n{}  -> end", many("  | 1 | 1 => 2 |\n")),
        ),
        (0..20_000)
            .map(|i| format!("result r{i} {{ code = \"x\"\n}}\n"))
            .collect(),
    ] {
        survives(&text);
    }
}
