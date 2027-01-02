//! Syntax tree → Studio model.

use hashbrown::{HashMap, HashSet};
use serde_json::{json, Value as Json};

use crate::convert_reverse::expr_to_studio;
use crate::types::step::StudioTerminalMessage;
use crate::types::*;

use super::diagnostic::Span;
use super::expr_source::{constant, quote};
use super::expr_text::ExprText;
use super::from_studio::range;
use super::parser::{one_of, suggest};
use super::syntax::*;

pub type Problems = Vec<(Span, String)>;

pub fn to_studio(items: &[Item]) -> Result<StudioRuleSet, Problems> {
    let mut problems = Problems::new();
    let mut config = None;
    let mut steps = Steps::default();
    let mut sub_rules: HashMap<String, StudioSubRuleGraph> = HashMap::new();
    for item in items {
        match &item.node {
            Node::Ruleset { name, block } => {
                if config.is_some() {
                    problems.push((name.span, "a file holds one `ruleset` block".to_string()));
                    continue;
                }
                config = Some(ruleset(name, block, &mut problems));
            }
            Node::SubRule { name, block } => {
                let graph = sub_rule(name, block, &mut problems);
                if sub_rules.insert(name.text.clone(), graph).is_some() {
                    problems.push((
                        name.span,
                        format!("there is already a sub-rule called `{}`", name.text),
                    ));
                }
            }
            _ => steps.add(item, &mut problems),
        }
    }
    let Some((config, start)) = config else {
        problems.push((
            Span::default(),
            "a `ruleset \"<name>\" { … }` block is missing".to_string(),
        ));
        return Err(problems);
    };
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(StudioRuleSet {
        config,
        start_step_id: start,
        steps: steps.list,
        sub_rules,
        groups: None,
        metadata: None,
    })
}

/// Names that lead nowhere: steps, sub-rules and the first step. An empty name
/// is a connection that was left open on purpose.
pub fn broken_references(items: &[Item]) -> Problems {
    fn check(name: &Name, known: &HashSet<&str>, what: &str, problems: &mut Problems) {
        if name.text.is_empty() || known.contains(name.text.as_str()) {
            return;
        }
        let hint = suggest(&name.text, known.iter().copied())
            .map(|known| format!(": did you mean `{known}`?"));
        problems.push((
            name.span,
            format!(
                "there is no {what} called `{}`{}",
                name.text,
                hint.unwrap_or_default()
            ),
        ));
    }
    fn graph(items: &[Item], start: &Block, sub_rules: &HashSet<&str>, problems: &mut Problems) {
        let steps: HashSet<&str> = items
            .iter()
            .filter_map(|item| match &item.node {
                Node::Step { id, .. } => Some(id.text.as_str()),
                _ => None,
            })
            .collect();
        for item in &start.items {
            if let Node::Setting {
                key: "start",
                value: SettingValue::Name(name),
            } = &item.node
            {
                check(name, &steps, "step", problems);
            }
        }
        for item in items {
            let Node::Step { block, .. } = &item.node else {
                continue;
            };
            for item in &block.items {
                match &item.node {
                    Node::When { target, .. } | Node::Else { target } | Node::Next { target } => {
                        check(target, &steps, "step", problems)
                    }
                    Node::Setting {
                        key: "sub_rule",
                        value: SettingValue::Name(name),
                    } => check(name, sub_rules, "sub-rule", problems),
                    _ => {}
                }
            }
        }
    }

    let sub_rules: HashSet<&str> = items
        .iter()
        .filter_map(|item| match &item.node {
            Node::SubRule { name, .. } => Some(name.text.as_str()),
            _ => None,
        })
        .collect();
    let mut problems = Problems::new();
    for item in items {
        match &item.node {
            Node::Ruleset { block, .. } => graph(items, block, &sub_rules, &mut problems),
            Node::SubRule { block, .. } => graph(&block.items, block, &sub_rules, &mut problems),
            _ => {}
        }
    }
    problems
}

// ── Blocks ──────────────────────────────────────────────────────────────────

/// The settings of a block, each given at most once.
struct Settings<'a>(Vec<(&'static str, &'a SettingValue)>);

impl<'a> Settings<'a> {
    fn of(block: &'a Block, problems: &mut Problems) -> Self {
        let mut found: Vec<(&'static str, &SettingValue)> = Vec::new();
        for item in &block.items {
            let Node::Setting { key, value } = &item.node else {
                continue;
            };
            if found.iter().any(|(k, _)| k == key) {
                problems.push((item.span, format!("`{key}` is already set above")));
            }
            found.push((key, value));
        }
        Self(found)
    }

    fn get(&self, key: &str) -> Option<&'a SettingValue> {
        self.0.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    fn text(&self, key: &str) -> Option<String> {
        match self.get(key) {
            Some(SettingValue::Text(text)) => Some(text.clone()),
            _ => None,
        }
    }

    fn name(&self, key: &str) -> Option<&'a Name> {
        match self.get(key) {
            Some(SettingValue::Name(name)) => Some(name),
            _ => None,
        }
    }

    fn int(&self, key: &str) -> Option<u64> {
        match self.get(key) {
            Some(SettingValue::Int(value)) => Some(*value),
            _ => None,
        }
    }

    fn bool(&self, key: &str) -> Option<bool> {
        match self.get(key) {
            Some(SettingValue::Bool(value)) => Some(*value),
            _ => None,
        }
    }

    /// One of a few words.
    fn choice(&self, key: &str, options: &[&str], problems: &mut Problems) -> Option<String> {
        let name = self.name(key)?;
        if !options.contains(&name.text.as_str()) {
            let options = one_of(options.iter().map(|o| format!("`{o}`")).collect());
            let message = format!("`{key}` is {options}, not `{}`", name.text);
            problems.push((name.span, message));
        }
        Some(name.text.clone())
    }
}

/// The content of a group such as `output { … }`, which a block has once.
fn group<'a>(block: &'a Block, key: &str, problems: &mut Problems) -> Option<&'a Block> {
    let mut groups = block.items.iter().filter_map(|item| match &item.node {
        Node::Group { key: k, block } if *k == key => Some((item.span, block)),
        _ => None,
    });
    let first = groups.next().map(|(_, block)| block);
    for (span, _) in groups {
        problems.push((span, format!("there is already an `{key}` block above")));
    }
    first
}

fn start_step(
    settings: &Settings,
    what: &str,
    name: &Name,
    problems: &mut Problems,
) -> Option<String> {
    let start = settings.name("start");
    if start.is_none() {
        let message = format!(
            "{what} `{}` does not say where it starts: add `start = <step>`",
            name.text
        );
        problems.push((name.span, message));
    }
    start.map(|s| s.text.clone())
}

fn ruleset(name: &Name, block: &Block, problems: &mut Problems) -> (StudioConfig, String) {
    let settings = Settings::of(block, problems);
    let start = start_step(&settings, "the ruleset", name, problems).unwrap_or_default();
    let labels = group(block, "metadata", problems);
    let metadata = labels.map_or_else(HashMap::new, |labels| {
        labels
            .items
            .iter()
            .filter_map(|item| match &item.node {
                Node::Label { name, text } => Some((name.text.clone(), text.clone())),
                _ => None,
            })
            .collect()
    });
    let config = StudioConfig {
        name: name.text.clone(),
        version: settings.text("version"),
        description: settings.text("description"),
        tags: match settings.get("tags") {
            Some(SettingValue::Texts(tags)) => Some(tags.clone()),
            _ => None,
        },
        enable_trace: settings.bool("trace"),
        timeout: settings.int("timeout_ms"),
        input_schema: schema(block, "input", problems),
        output_schema: schema(block, "output", problems),
        metadata,
        require_default: settings.bool("require_default"),
    };
    (config, start)
}

fn sub_rule(name: &Name, block: &Block, problems: &mut Problems) -> StudioSubRuleGraph {
    let settings = Settings::of(block, problems);
    let start = start_step(&settings, "the sub-rule", name, problems);
    let mut steps = Steps::default();
    for item in &block.items {
        steps.add(item, problems);
    }
    StudioSubRuleGraph {
        entry_step: start.unwrap_or_default(),
        steps: steps.list,
        input_schema: schema(block, "input", problems),
        output_schema: schema(block, "output", problems),
    }
}

// ── Schemas ─────────────────────────────────────────────────────────────────

fn schema(block: &Block, key: &str, problems: &mut Problems) -> Option<Json> {
    group(block, key, problems).map(|fields| fields_json(fields, problems))
}

fn fields_json(block: &Block, problems: &mut Problems) -> Json {
    let mut seen: Vec<&str> = Vec::new();
    let mut fields = Vec::new();
    for item in &block.items {
        let Node::Field(field) = &item.node else {
            continue;
        };
        let name = field.name.text.as_str();
        if seen.contains(&name) {
            problems.push((
                field.name.span,
                format!("there is already a field `{name}`"),
            ));
        }
        seen.push(name);
        fields.push(field_json(field, problems));
    }
    Json::Array(fields)
}

fn field_json(field: &Field, problems: &mut Problems) -> Json {
    let nested = field.fields.as_ref().map(|f| fields_json(f, problems));
    let default = field.default.as_ref().and_then(literal);
    let mut json = match &field.ty {
        Some(ty) => {
            let required = field.required || (!ty.optional && default.is_none());
            type_json(&field.name.text, ty, required, nested)
        }
        None => json!({
            "name": field.name.text,
            "type": "object",
            "required": true,
            "fields": nested,
        }),
    };
    if let Some(description) = &field.description {
        json["description"] = description.as_str().into();
    }
    if let Some(default) = default {
        json["defaultValue"] = default;
    }
    json
}

fn type_json(name: &str, ty: &TypeExpr, required: bool, nested: Option<Json>) -> Json {
    let mut json = json!({ "name": name, "type": ty.word });
    if required {
        json["required"] = true.into();
    }
    match &ty.item {
        // The engine does not use the name of an array item.
        Some(item) => json["itemType"] = type_json("item", item, !item.optional, nested),
        None => {
            if let Some(nested) = nested {
                json["fields"] = nested;
            }
        }
    }
    json
}

// ── Steps ───────────────────────────────────────────────────────────────────

#[derive(Default)]
struct Steps {
    list: Vec<StudioStep>,
    ids: HashSet<String>,
}

impl Steps {
    fn add(&mut self, item: &Item, problems: &mut Problems) {
        let Node::Step {
            word,
            id,
            title,
            block,
        } = &item.node
        else {
            return;
        };
        if !self.ids.insert(id.text.clone()) {
            problems.push((
                id.span,
                format!("there is already a step called `{}`", id.text),
            ));
        }
        let settings = Settings::of(block, problems);
        self.list.push(StudioStep {
            id: id.text.clone(),
            name: title.clone().unwrap_or_else(|| id.text.clone()),
            description: settings.text("description"),
            position: None,
            system_generated: None,
            kind: match word {
                StepWord::Decision => decision(id, block, problems),
                StepWord::Action => action(id, block, problems),
                StepWord::Table => table(id, block, &settings, problems),
                StepWord::Run => run(id, block, &settings, problems),
                StepWord::Result => result(id, block, &settings, problems),
            },
        });
    }
}

fn value(expr: &ExprText) -> StudioExpr {
    match expr.parse() {
        Ok(expr) => expr_to_studio(&expr),
        // The parser of the file only keeps expressions that parse.
        Err(_) => StudioExpr::Literal {
            value: Json::Null,
            value_type: None,
        },
    }
}

fn literal(expr: &ExprText) -> Option<Json> {
    expr.parse().ok().as_ref().and_then(constant)
}

/// `name = expression` lines
fn values(block: Option<&Block>) -> Vec<(String, StudioExpr)> {
    block
        .into_iter()
        .flat_map(|block| &block.items)
        .filter_map(|item| match &item.node {
            Node::Entry { name, value: expr } => Some((name.text.clone(), value(expr))),
            _ => None,
        })
        .collect()
}

/// The step after this one. `None` is reported.
fn next_step(id: &Name, block: &Block, problems: &mut Problems) -> Option<String> {
    let mut targets = block.items.iter().filter_map(|item| match &item.node {
        Node::Next { target } => Some((item.span, target)),
        _ => None,
    });
    let first = targets.next().map(|(_, target)| target.text.clone());
    for (span, _) in targets {
        problems.push((span, format!("`{}` already has a next step above", id.text)));
    }
    if first.is_none() {
        problems.push((
            id.span,
            format!(
                "`{}` does not say which step comes next: add `-> <step>` as its last line",
                id.text
            ),
        ));
    }
    first
}

fn decision(id: &Name, block: &Block, problems: &mut Problems) -> StudioStepKind {
    let mut branches = Vec::new();
    let mut default = None;
    for item in &block.items {
        match &item.node {
            Node::When {
                condition,
                target,
                label,
            } => {
                if default.is_some() {
                    problems.push((
                        item.span,
                        "`else` is the last line of a decision: move this `when` above it"
                            .to_string(),
                    ));
                }
                branches.push(StudioBranch {
                    id: format!("{}-b{}", id.text, branches.len()),
                    label: label.clone(),
                    condition: StudioCondition::Expression {
                        expression: condition.source(),
                    },
                    next_step_id: target.text.clone(),
                });
            }
            Node::Else { target } => {
                if default.is_some() {
                    problems.push((item.span, "a decision has one `else`".to_string()));
                }
                default = Some(target.text.clone());
            }
            _ => {}
        }
    }
    StudioStepKind::Decision {
        branches,
        default_next_step_id: default,
    }
}

fn action(id: &Name, block: &Block, problems: &mut Problems) -> StudioStepKind {
    let mut assignments = Vec::new();
    let mut external_calls = Vec::new();
    let mut logging = None;
    for item in &block.items {
        match &item.node {
            Node::Assign { name, value: expr } => {
                // The engine sets the variables of a step first, then makes its
                // calls, then logs. Another order on paper would mislead.
                if !external_calls.is_empty() || logging.is_some() {
                    problems.push((
                        item.span,
                        format!(
                            "an action sets its variables before it calls and logs: \
                             move `{} = …` up, or into the next step",
                            name.text
                        ),
                    ));
                }
                assignments.push(StudioAssignment {
                    name: name.text.clone(),
                    value: value(expr),
                });
            }
            Node::Call {
                result,
                target,
                method,
                block,
            } => {
                if logging.is_some() {
                    problems.push((
                        item.span,
                        "an action logs after its calls: move this `call` above `log`".to_string(),
                    ));
                }
                let empty = Block::default();
                let body = block.as_ref().unwrap_or(&empty);
                let params = values(group(body, "params", problems));
                let mut seen: Vec<&str> = Vec::new();
                for (name, _) in &params {
                    if seen.contains(&name.as_str()) {
                        problems.push((item.span, format!("the parameter `{name}` is set twice")));
                    }
                    seen.push(name);
                }
                external_calls.push(StudioExternalCall {
                    call_type: method.clone(),
                    target: target.clone(),
                    params: params.into_iter().collect(),
                    result_variable: result.as_ref().map(|r| r.text.clone()),
                    timeout: Settings::of(body, problems).int("timeout_ms"),
                });
            }
            Node::Log { level, message } => {
                if logging.is_some() {
                    problems.push((item.span, "an action logs once".to_string()));
                }
                logging = Some(StudioLogging {
                    message: StudioExpr::Literal {
                        value: message.as_str().into(),
                        value_type: None,
                    },
                    level: level.clone(),
                });
            }
            _ => {}
        }
    }
    StudioStepKind::Action {
        assignments,
        external_calls,
        logging,
        next_step_id: next_step(id, block, problems).unwrap_or_default(),
    }
}

fn result(
    id: &Name,
    block: &Block,
    settings: &Settings,
    problems: &mut Problems,
) -> StudioStepKind {
    let code = settings.text("code");
    if code.is_none() {
        problems.push((
            id.span,
            format!("the result `{}` has no `code = \"…\"`", id.text),
        ));
    }
    StudioStepKind::Terminal {
        code: code.unwrap_or_default(),
        message: settings.text("message").map(StudioTerminalMessage::String),
        output: values(group(block, "output", problems))
            .into_iter()
            .map(|(name, value)| StudioOutputField { name, value })
            .collect(),
    }
}

fn run(id: &Name, block: &Block, settings: &Settings, problems: &mut Problems) -> StudioStepKind {
    let policies = ["continue", "propagate_terminal"];
    let return_policy = settings.choice("return_policy", &policies, problems);
    let name = settings.name("sub_rule");
    if name.is_none() {
        problems.push((
            id.span,
            format!(
                "`{}` does not say what it runs: add `sub_rule = <name>`",
                id.text
            ),
        ));
    }
    // The result of the sub-rule ends the ruleset, so nothing comes next.
    let ends_here = return_policy.as_deref() == Some("propagate_terminal")
        && !block
            .items
            .iter()
            .any(|i| matches!(i.node, Node::Next { .. }));
    let next_step_id = match ends_here {
        true => String::new(),
        false => next_step(id, block, problems).unwrap_or_default(),
    };
    StudioStepKind::SubRule {
        ref_name: name.map(|n| n.text.clone()).unwrap_or_default(),
        bindings: values(group(block, "input", problems))
            .into_iter()
            .map(|(field, expr)| StudioSubRuleBinding { field, expr })
            .collect(),
        outputs: group(block, "output", problems)
            .into_iter()
            .flat_map(|block| &block.items)
            .filter_map(|item| match &item.node {
                Node::Copy { name, from } => Some(StudioSubRuleOutput {
                    parent_var: name.text.clone(),
                    child_var: from.text.clone(),
                }),
                _ => None,
            })
            .collect(),
        return_policy,
        next_step_id,
    }
}

// ── Tables ──────────────────────────────────────────────────────────────────

fn table(id: &Name, block: &Block, settings: &Settings, problems: &mut Problems) -> StudioStepKind {
    let hit_policy = settings.choice("hit", &["first", "collect"], problems);
    let collects = hit_policy.as_deref() == Some("collect");
    let aggregate = settings.choice("aggregate", &["sum", "count", "min", "max"], problems);
    if let (Some(_), false, Some(name)) = (&aggregate, collects, settings.name("aggregate")) {
        problems.push((
            name.span,
            "`aggregate` needs `hit = collect`: with `first` there is only one row".to_string(),
        ));
    }
    let mut columns = None;
    let mut rules = Vec::new();
    let mut default: Option<Vec<Json>> = None;
    for item in &block.items {
        match &item.node {
            Node::Header { inputs, outputs } => {
                let outputs: Vec<String> = outputs.iter().map(|o| o.text.clone()).collect();
                columns = Some((inputs.iter().map(ExprText::source).collect(), outputs));
            }
            Node::Row { input, outputs } => {
                if default.is_some() {
                    problems.push((
                        item.span,
                        "the `else` row is the last row: move this row above it".to_string(),
                    ));
                }
                let then: Vec<Json> = outputs.iter().map(output_cell).collect();
                match input {
                    RowInput::Cells(cells) => {
                        let when: Vec<Json> = cells.iter().map(input_cell).collect();
                        rules.push(json!({ "when": when, "then": then }));
                    }
                    RowInput::Else if collects => problems.push((
                        item.span,
                        "a table with `hit = collect` has no `else` row: \
                         with no match its outputs are empty"
                            .to_string(),
                    )),
                    RowInput::Else => default = Some(then),
                }
            }
            _ => {}
        }
    }
    if columns.is_none() {
        problems.push((
            id.span,
            format!(
                "the table `{}` has no header: add `| <input> => <output> |`",
                id.text
            ),
        ));
    }
    let (inputs, outputs) = columns.unwrap_or_default();
    StudioStepKind::DecisionTable {
        hit_policy,
        aggregate,
        inputs,
        outputs,
        rules,
        default,
        next_step_id: next_step(id, block, problems).unwrap_or_default(),
    }
}

/// The cell as `ordo_core::rule::DecisionTable` reads it.
fn input_cell(cell: &Cell) -> Json {
    match cell {
        Cell::Any => "-".into(),
        Cell::Compare(op, value) => format!("{op} {}", value.source()).into(),
        Cell::Range(low, high) => format!("{low}..{high}").into(),
        Cell::In { negated, list } => {
            let not = if *negated { "not " } else { "" };
            format!("{not}in {}", list.source()).into()
        }
        Cell::When(condition) => format!("= {}", condition.source()).into(),
        Cell::Value(value) => match literal(value) {
            Some(Json::String(text)) if is_plain_text(&text) => text.into(),
            Some(Json::String(text)) => format!("== {}", quote(&text)).into(),
            // JSON `null` means any value.
            None | Some(Json::Null) => "== null".into(),
            Some(value) => value,
        },
    }
}

/// Whether the engine reads a cell with this string as the string itself, and
/// not as a wildcard, a comparison, a range or an expression.
fn is_plain_text(text: &str) -> bool {
    let special = ["=", ">", "<", "!=", "in ", "not in "];
    text.trim() == text
        && !matches!(text, "" | "-" | "*")
        && !special.iter().any(|prefix| text.starts_with(prefix))
        && range(text).is_none()
}

fn output_cell(cell: &ExprText) -> Json {
    match literal(cell) {
        Some(Json::String(text)) if text.trim_start().starts_with('=') => {
            format!("= {}", quote(&text)).into()
        }
        Some(value) => value,
        None => format!("= {}", cell.source()).into(),
    }
}
