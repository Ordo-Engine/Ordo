//! Round trips of generated rulesets: every step type with every option, and
//! names and texts that look like syntax.

use std::collections::BTreeSet;

use ordo_core::expr::{BinaryOp, Expr, UnaryOp};

use super::*;
use crate::convert_reverse::expr_to_studio;

/// A small random number generator, so that a failing case can be repeated.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a, T: ?Sized>(&mut self, options: &[&'a T]) -> &'a T {
        options[self.below(options.len())]
    }

    fn many<T>(&mut self, max: usize, mut make: impl FnMut(&mut Self) -> T) -> Vec<T> {
        (0..self.below(max + 1)).map(|_| make(self)).collect()
    }
}

const NAMES: &[&str] = &[
    "a",
    "b2",
    "risk_score",
    "credit-approval",
    "规则",
    "else",
    "when",
    "input",
    "output",
    "hit",
    "log",
    "call",
    "in",
    "description",
    "start",
    "step 1",
    "1st",
    "a.b",
    "a--b",
    "-x",
    "say \"hi\"",
    "$dollar",
    "tab\there",
    "#no",
    "->",
    "{",
];

const TEXTS: &[&str] = &[
    "",
    "plain",
    "它是文字",
    "with \"quotes\" and 'these'",
    "two\nlines\r\n",
    "back\\slash \\d+\\",
    "# no comment",
    "| a => b |",
    "-> next",
    "{ } }",
    "-",
    "*",
    "= x",
    "  = x",
    ">= 5",
    "in stock",
    "not in stock",
    "18..65",
    "1e3..2e3",
    " padded ",
    "true",
    "null",
    "42",
    "emoji 🎉\u{200d}",
    "\u{1}control",
    "\t",
];

/// Fields that `INPUTS` fills with different types
const FIELDS: &[&str] = &[
    "amount",
    "user.age",
    "user.name",
    "vip",
    "tags",
    "费用",
    "missing",
    "$x",
    "$risk.score",
    "$points",
    "tags.0",
];

fn literal(r: &mut Random) -> Json {
    match r.below(8) {
        0 => json!(null),
        1 => json!(r.one_in(2)),
        2 | 3 => json!(r.below(200) as i64 - 50),
        4 => json!((r.below(4000) as f64 - 1000.0) / 8.0),
        5 => json!(*[1234567.875, -0.1, 3.0, 9_007_199_254_740_993.0]
            .get(r.below(4))
            .unwrap()),
        _ => json!(r.pick(TEXTS)),
    }
}

fn literal_tree(r: &mut Random, depth: usize) -> Json {
    match r.below(if depth == 0 { 1 } else { 6 }) {
        1 => r.many(3, |r| literal_tree(r, depth - 1)).into(),
        2 => r
            .many(3, |r| {
                (r.pick(NAMES).to_string(), literal_tree(r, depth - 1))
            })
            .into_iter()
            .collect::<serde_json::Map<_, _>>()
            .into(),
        _ => literal(r),
    }
}

fn expr(r: &mut Random, depth: usize) -> Expr {
    use BinaryOp::*;
    if depth == 0 || r.one_in(4) {
        return match r.below(2) {
            0 => Expr::field(r.pick(FIELDS)),
            _ => Expr::Literal(serde_json::from_value(literal(r)).unwrap()),
        };
    }
    let depth = depth - 1;
    let ops = [
        Add, Sub, Mul, Div, Mod, Eq, Ne, Lt, Le, Gt, Ge, And, Or, In, NotIn, Contains,
    ];
    match r.below(10) {
        0 => Expr::unary(UnaryOp::Not, expr(r, depth)),
        1 => Expr::unary(UnaryOp::Neg, expr(r, depth)),
        2 => Expr::call(
            r.pick(&["max", "concat", "round", "len"]),
            r.many(3, |r| expr(r, depth)),
        ),
        3 => Expr::conditional(expr(r, depth), expr(r, depth), expr(r, depth)),
        4 => Expr::Array(r.many(3, |r| expr(r, depth))),
        5 => Expr::Object(r.many(2, |r| (r.pick(NAMES).to_string(), expr(r, depth)))),
        6 => match r.below(2) {
            0 => Expr::exists(r.pick(&["user.name", "$x", "a b", "费用"])),
            _ => Expr::coalesce(vec![expr(r, depth), expr(r, depth)]),
        },
        _ => Expr::binary(ops[r.below(ops.len())], expr(r, depth), expr(r, depth)),
    }
}

/// An expression as the JSON form holds it: an object, or its source.
fn value(r: &mut Random) -> Json {
    let expr = expr(r, 3);
    match r.below(2) {
        0 => serde_json::to_value(expr_to_studio(&expr)).unwrap(),
        _ => source(&expr).into(),
    }
}

fn source(expr: &Expr) -> String {
    expr_source::expr_to_text(expr).unwrap().source()
}

fn condition(r: &mut Random, depth: usize) -> Json {
    let operators = [
        "eq",
        "neq",
        "gt",
        "gte",
        "lt",
        "lte",
        "in",
        "not_in",
        "contains",
        "not_contains",
        "is_null",
        "is_not_null",
        "is_empty",
        "is_not_empty",
        "starts_with",
        "ends_with",
        "regex",
    ];
    let operand = |r: &mut Random| {
        let expr = expr(r, 1);
        serde_json::to_value(expr_to_studio(&match expr {
            // Conditions built in the editor compare values. An object or a
            // text with a line break does not survive their way to the engine.
            Expr::Object(_) | Expr::Conditional { .. } | Expr::Exists(_) => Expr::field("amount"),
            other => other,
        }))
        .unwrap()
    };
    match r.below(if depth == 0 { 2 } else { 6 }) {
        0 => json!({
            "type": "simple", "left": operand(r), "operator": r.pick(&operators), "right": operand(r)
        }),
        1 => json!({ "type": "constant", "value": r.one_in(2) }),
        2 => json!({
            "type": "logical", "operator": r.pick(&["and", "or"]),
            "conditions": r.many(3, |r| condition(r, depth - 1))
        }),
        3 => json!({ "type": "not", "condition": condition(r, depth - 1) }),
        _ => json!({ "type": "expression", "expression": source(&expr(r, 3)) }),
    }
}

fn input_cell(r: &mut Random) -> Json {
    let any = expr(r, 2);
    let small = |r: &mut Random| r.below(200) as i64 - 100;
    match r.below(9) {
        0 => literal_tree(r, 2),
        1 => json!(*[json!(null), json!("*"), json!(""), json!("-")]
            .get(r.below(4))
            .unwrap()),
        2 => json!(format!(
            "{}{}{}",
            r.pick(&[">=", "<=", "!=", "==", ">", "<"]),
            r.pick(&["", " "]),
            source(&any)
        )),
        3 => json!(format!("= {}", source(&any))),
        4 => json!(format!("{} {}", r.pick(&["in", "not in"]), source(&any))),
        5 => json!(format!("{}..{}", small(r), small(r))),
        6 => json!(format!("{}.5 .. {}.25", small(r), small(r))),
        _ => json!(r.pick(TEXTS)),
    }
}

fn output_cell(r: &mut Random) -> Json {
    match r.below(3) {
        0 => format!("= {}", source(&expr(r, 2))).into(),
        1 => literal_tree(r, 2),
        // A text that starts with `=` is an expression here.
        _ => match r.pick(TEXTS) {
            text if text.trim_start().starts_with('=') => json!("text"),
            text => json!(text),
        },
    }
}

fn field(r: &mut Random, name: &str, depth: usize) -> Json {
    let types = [
        "string", "number", "decimal", "boolean", "array", "object", "any", "date",
    ];
    let kind = r.pick(&types);
    let mut field = json!({ "name": name, "type": kind });
    if !r.one_in(3) {
        field["required"] = r.one_in(2).into();
    }
    if r.one_in(3) {
        field["defaultValue"] = match literal_tree(r, 1) {
            Json::Null => json!(0),
            value => value,
        };
    }
    if r.one_in(3) {
        field["description"] = r.pick(TEXTS).into();
    }
    if depth > 0 && kind == "object" {
        field["fields"] = schema(r, depth - 1);
    }
    if depth > 0 && kind == "array" {
        let mut item = self::field(r, "entry", depth - 1);
        for unused in ["defaultValue", "description"] {
            item.as_object_mut().unwrap().remove(unused);
        }
        field["itemType"] = item;
    }
    field
}

fn schema(r: &mut Random, depth: usize) -> Json {
    let names: BTreeSet<&str> = r.many(4, |r| r.pick(NAMES)).into_iter().collect();
    names
        .into_iter()
        .map(|name| field(r, name, depth))
        .collect()
}

fn named(r: &mut Random, name: &str, value: &str, make: fn(&mut Random) -> Json) -> Json {
    r.many(3, |r| json!({ name: r.pick(NAMES), value: make(r) }))
        .into()
}

fn step(r: &mut Random, id: &str, ids: &[&str], sub_rules: &[&str]) -> Json {
    let next = |r: &mut Random| r.pick(ids);
    let mut step = json!({ "id": id, "name": if r.one_in(3) { id } else { r.pick(TEXTS) } });
    if r.one_in(3) {
        step["description"] = r.pick(TEXTS).into();
    }
    if r.one_in(3) {
        step["position"] = json!({ "x": 1, "y": 2 });
    }
    let kind = r.below(if sub_rules.is_empty() { 4 } else { 5 });
    let fields = match kind {
        0 => {
            let branches = r.many(3, |r| {
                let condition = match r.below(2) {
                    0 => source(&expr(r, 3)).into(),
                    _ => condition(r, 2),
                };
                let mut branch = json!({
                    "id": r.pick(NAMES), "condition": condition, "nextStepId": next(r)
                });
                if r.one_in(3) {
                    branch["label"] = r.pick(TEXTS).into();
                }
                branch
            });
            json!({
                "type": "decision", "branches": branches,
                "defaultNextStepId": if r.one_in(3) { json!(null) } else { json!(next(r)) },
            })
        }
        1 => {
            let calls = r.many(2, |r| {
                json!({
                    "type": r.pick(TEXTS), "target": r.pick(TEXTS),
                    "params": r.many(3, |r| (r.pick(NAMES).to_string(), value(r)))
                        .into_iter().collect::<serde_json::Map<_, _>>(),
                    "resultVariable": if r.one_in(2) { json!(null) } else { json!(r.pick(NAMES)) },
                    "timeout": if r.one_in(2) { json!(null) } else { json!(r.below(9000)) },
                })
            });
            let logging = match r.below(3) {
                0 => json!(null),
                1 => json!({ "message": source(&Expr::literal(r.pick(TEXTS))) }),
                _ => {
                    json!({ "message": value(r), "level": r.pick(&["debug", "info", "warn", "error"]) })
                }
            };
            json!({
                "type": "action", "assignments": named(r, "name", "value", value),
                "externalCalls": calls, "logging": logging, "nextStepId": next(r),
            })
        }
        2 => json!({
            "type": "terminal", "code": r.pick(TEXTS),
            "message": match r.below(3) {
                0 => json!(null),
                1 => json!(r.pick(TEXTS)),
                _ => serde_json::to_value(expr_to_studio(&expr(r, 2))).unwrap(),
            },
            "output": named(r, "name", "value", value),
        }),
        3 => {
            let inputs = r.many(3, |r| source(&expr(r, 1)));
            let outputs: Vec<&str> = (0..1 + r.below(3)).map(|_| r.pick(NAMES)).collect();
            let rules = r.many(4, |r| {
                json!({
                    "when": inputs.iter().map(|_| input_cell(r)).collect::<Vec<_>>(),
                    "then": outputs.iter().map(|_| output_cell(r)).collect::<Vec<_>>(),
                })
            });
            let mut table = json!({
                "type": "decision_table", "inputs": inputs, "outputs": outputs, "rules": rules, "nextStepId": next(r),
            });
            match r.below(3) {
                0 => {}
                1 => table["hitPolicy"] = json!("first"),
                _ => {
                    table["hitPolicy"] = json!("collect");
                    if !r.one_in(3) {
                        table["aggregate"] = json!(r.pick(&["sum", "count", "min", "max"]));
                    }
                }
            }
            if table["hitPolicy"] != "collect" && r.one_in(2) {
                table["default"] = outputs.iter().map(|_| output_cell(r)).collect();
            }
            table
        }
        _ => {
            let ends_here = r.one_in(4);
            json!({
                "type": "sub_rule", "refName": r.pick(sub_rules),
                "bindings": named(r, "field", "expr", value),
                "outputs": r.many(3, |r| json!({ "parentVar": r.pick(NAMES), "childVar": r.pick(NAMES) })),
                "returnPolicy": if ends_here { json!("propagate_terminal") }
                    else if r.one_in(2) { json!("continue") } else { json!(null) },
                "nextStepId": if ends_here { "" } else { next(r) },
            })
        }
    };
    for (key, value) in fields.as_object().unwrap() {
        step[key] = value.clone();
    }
    step
}

fn steps(r: &mut Random, sub_rules: &[&str]) -> (String, Json) {
    let ids: BTreeSet<&str> = (0..2 + r.below(5)).map(|_| r.pick(NAMES)).collect();
    let ids: Vec<&str> = ids.into_iter().collect();
    let steps = ids.iter().map(|id| step(r, id, &ids, sub_rules)).collect();
    (r.pick(&ids).to_string(), steps)
}

pub fn ruleset(seed: u64) -> Json {
    let r = &mut Random(seed);
    let option = |r: &mut Random, value: Json| if r.one_in(2) { value } else { json!(null) };
    let names: BTreeSet<&str> = r.many(2, |r| r.pick(NAMES)).into_iter().collect();
    let names: Vec<&str> = names.into_iter().collect();
    let mut sub_rules = serde_json::Map::new();
    for name in &names {
        // Only to sub-rules before this one, as they cannot call in a circle.
        let callable: Vec<&str> = sub_rules
            .keys()
            .map(|k| names[names.iter().position(|n| n == k).unwrap()])
            .collect();
        let (start, steps) = steps(r, &callable);
        let input = schema(r, 1);
        let graph = json!({
            "entryStep": start, "steps": steps, "inputSchema": option(r, input), "outputSchema": null,
        });
        sub_rules.insert(name.to_string(), graph);
    }
    let (start, steps) = steps(r, &names);
    let (input, output) = (schema(r, 3), schema(r, 1));
    let mut json = json!({
        "config": {
            "name": r.pick(NAMES),
            "version": option(r, json!("1.2.3")),
            "description": option(r, json!(TEXTS[seed as usize % TEXTS.len()])),
            "tags": option(r, json!(["a", "b \"c\""])),
            "enableTrace": option(r, json!(seed % 2 == 0)),
            "timeout": option(r, json!(seed)),
            "inputSchema": option(r, input),
            "outputSchema": option(r, output),
            "metadata": r.many(3, |r| (r.pick(NAMES).to_string(), json!(r.pick(TEXTS))))
                .into_iter().collect::<serde_json::Map<_, _>>(),
            "requireDefault": option(r, json!(seed % 3 == 0)),
        },
        "startStepId": start,
        "steps": steps,
        "subRules": sub_rules,
    });
    if r.one_in(4) {
        json["groups"] = json!([{ "id": "g" }]);
        json["metadata"] = json!({ "createdAt": "now" });
    }
    json
}

/// What a run returns or why it fails, and the way it took.
fn run(ruleset: &RuleSet, input: &Json) -> Json {
    let mut ruleset = ruleset.clone();
    // These inputs are about the rules, not about the random schema.
    ruleset.config.input_schema.clear();
    ruleset.config.max_depth = 20;
    ruleset.config.enable_trace = true;
    ruleset.config.timeout_ms = 0;
    ruleset.compile().unwrap();
    let input: Value = serde_json::from_value(input.clone()).unwrap();
    let executor = RuleExecutor::with_trace(ordo_core::trace::TraceConfig::full());
    match executor.execute(&ruleset, input) {
        Ok(result) => {
            let steps = result.trace.map(|t| {
                let steps = t.steps.iter();
                steps
                    .map(|s| json!([s.step_id, s.step_name, s.next_step, s.variables_snapshot]))
                    .collect::<Vec<_>>()
            });
            json!({ "code": result.code, "message": result.message, "output": result.output, "steps": steps })
        }
        Err(e) => e.to_string().into(),
    }
}

pub fn write(json: &Json) -> String {
    match studio_to_text(&studio(json.clone())) {
        Ok(written) => written.text,
        Err(e) => panic!("{e:?}\n{json:#}"),
    }
}

/// Compare line by line, for a readable failure.
fn assert_same(a: &str, b: &str) {
    for (i, (a, b)) in a.lines().zip(b.lines()).enumerate() {
        assert_eq!(a, b, "line {}", i + 1);
    }
    assert_eq!(a.len(), b.len());
}

/// Check one ruleset and return its text.
fn round_trip(json: &Json) -> String {
    let before = studio(json.clone());
    let text = write(json);
    let after = read(&text);

    // The engine gets the same rules, and runs them the same way.
    let (a, b) = (engine(&before), engine(&after));
    assert_eq!(first_difference(&a, &b), None, "{text}");
    for input in [
        json!({ "amount": 7, "user": { "age": 30, "name": "gold" }, "vip": true, "tags": ["a", 1], "费用": 2.5 }),
        json!({ "amount": -40.5, "user": { "age": "x" }, "vip": false, "tags": [], "a": 1 }),
    ] {
        assert_eq!(run(&a, &input), run(&b, &input), "{text}");
    }

    // Names, descriptions, labels and schemas are all there.
    let expected = [
        "canvas positions",
        "branch ids",
        "branch labels that only repeat",
        "step groups",
        "the editor's time stamps",
        // Names of array items, and types the engine reads as `any`
        "`config.inputSchema",
        "`config.outputSchema",
        "`subRules[].inputSchema",
    ];
    for dropped in dropped_data(json, &after) {
        let known = expected.iter().any(|e| dropped.starts_with(e));
        assert!(known, "{dropped} is lost\n{json:#}\n{text}");
    }

    // From here on nothing changes any more.
    assert_same(&Document::parse(&text).unwrap().to_string(), &text);
    let again = studio_to_text(&after).unwrap().text;
    assert_same(&again, &text);
    assert_eq!(to_json(&read(&again)), to_json(&after));
    text
}

#[test]
fn generated_rulesets_survive_the_round_trip() {
    let mut all = String::new();
    for seed in 0..200 {
        all.push_str(&round_trip(&ruleset(seed)));
    }
    // The generator covers the language, not just a corner of it.
    for construct in [
        "version = ",
        "description",
        "tags",
        "timeout_ms",
        "trace",
        "require_default",
        "metadata {",
        "input {",
        "output {",
        "array of ",
        "array? of ",
        " required = ",
        "?\n",
        "decision ",
        "when ",
        "else ",
        "action ",
        " = call ",
        "  call ",
        "params",
        "log info ",
        "log \"",
        "table ",
        "hit = first",
        "collect",
        "= sum",
        "= count",
        "= min",
        "= max",
        "| else",
        "| -",
        "..",
        " in ",
        "not in ",
        "| when ",
        "=> ",
        "run ",
        "sub_rule ",
        "return_policy = continue",
        "= propagate_terminal",
        "result ",
        "code",
        "message",
    ] {
        assert!(
            all.contains(construct) || all.contains(&construct.replace(" = ", " ")),
            "no {construct:?}"
        );
    }
}

/// Comments, blank lines and odd spacing anywhere between two lines change
/// nothing but themselves.
#[test]
fn comments_survive_anywhere() {
    for seed in 0..100 {
        let text = write(&ruleset(seed));
        let plain = read(&text);
        let r = &mut Random(seed);
        let mut comments = Vec::new();
        let mut noisy = String::new();
        let mut comment = |r: &mut Random, out: &mut String| {
            comments.push(format!(
                "# {} {}",
                comments.len(),
                r.pick(&["a", "\"b", "} -> |", "注"])
            ));
            out.push_str(comments.last().unwrap());
        };
        for line in text.lines() {
            if r.one_in(5) {
                noisy.push_str(r.pick(&["", "   ", "\t"]));
                comment(r, &mut noisy);
                noisy.push_str(r.pick(&["\n", "\n\n", "\r\n"]));
            }
            noisy.push_str(r.pick(&["", "  ", "\t\t"]));
            noisy.push_str(line);
            if r.one_in(5) {
                noisy.push_str(r.pick(&["", " "]));
                comment(r, &mut noisy);
            }
            noisy.push_str(r.pick(&["\n", "\n", "  \n", "\n\n\n"]));
        }
        assert_eq!(to_json(&read(&noisy)), to_json(&plain), "{noisy}");

        let document = Document::parse(&noisy).unwrap();
        assert_eq!(document.comments(), comments.len());
        let formatted = document.to_string();
        let mut rest = formatted.as_str();
        for comment in &comments {
            let at = rest.find(comment.as_str());
            let at =
                at.unwrap_or_else(|| panic!("{comment} is lost or moved\n{noisy}\n{formatted}"));
            rest = &rest[at + comment.len()..];
        }
        let again = Document::parse(&formatted).unwrap();
        assert_same(&again.to_string(), &formatted);
        assert_eq!(to_json(&again.to_studio().unwrap()), to_json(&plain));
    }
}
