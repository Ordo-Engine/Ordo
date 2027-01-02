//! Studio model → syntax tree.

use std::collections::BTreeMap;

use ordo_core::expr::ExprParser;
use ordo_core::rule::{InputField, InputFieldType};
use serde_json::Value as Json;

use crate::convert::{convert_expr, expr_to_log_message, terminal_message_to_engine_string};
use crate::types::condition::condition_to_expr_string;
use crate::types::step::StudioTerminalMessage;
use crate::types::*;

use super::expr_source::{constant, expr_to_text, json_literal, quote};
use super::expr_text::ExprText;
use super::parser::LOG_LEVELS;
use super::syntax::*;

/// Conditions longer than this are written over several lines.
const CONDITION_WIDTH: usize = 100;

/// Collects everything that cannot be written, instead of the first thing.
#[derive(Default)]
struct Writer {
    problems: Vec<String>,
    notes: Vec<String>,
    place: String,
}

/// The items of the file, and notes about what is written differently; or why
/// the ruleset has no text form.
pub fn from_studio(ruleset: &StudioRuleSet) -> Result<(Vec<Item>, Vec<String>), Vec<String>> {
    let mut writer = Writer::default();
    let mut items = vec![writer.ruleset(ruleset)];
    for step in &ruleset.steps {
        items.push(writer.step(step, None));
    }
    let sub_rules: BTreeMap<_, _> = ruleset.sub_rules.iter().collect();
    for (name, graph) in sub_rules {
        items.push(writer.sub_rule(name, graph));
    }
    if writer.problems.is_empty() {
        Ok((items.into_iter().map(Item::new).collect(), writer.notes))
    } else {
        Err(writer.problems)
    }
}

fn setting(key: &'static str, value: SettingValue) -> Item {
    Item::new(Node::Setting { key, value })
}

fn text_setting(key: &'static str, text: &Option<String>) -> Option<Item> {
    let text = text.as_ref().filter(|t| !t.is_empty())?;
    Some(setting(key, SettingValue::Text(text.clone())))
}

fn name_setting(key: &'static str, name: &str) -> Item {
    setting(key, SettingValue::Name(Name::new(name)))
}

/// An empty block is left out.
fn group(key: &'static str, nodes: Vec<Node>) -> Option<Item> {
    (!nodes.is_empty()).then(|| {
        Item::new(Node::Group {
            key,
            block: Block::of(nodes),
        })
    })
}

impl Writer {
    fn problem(&mut self, message: impl std::fmt::Display) {
        let message = format!("{}: {message}", self.place);
        self.problems.push(message);
    }

    fn ruleset(&mut self, ruleset: &StudioRuleSet) -> Node {
        let config = &ruleset.config;
        self.place = "the ruleset".to_string();
        let mut items = Vec::new();
        items.extend(text_setting("description", &config.description));
        items.extend(
            config
                .version
                .as_ref()
                .map(|v| setting("version", SettingValue::Text(v.clone()))),
        );
        items.extend(
            config
                .tags
                .as_ref()
                .filter(|tags| !tags.is_empty())
                .map(|tags| setting("tags", SettingValue::Texts(tags.clone()))),
        );
        items.extend(
            config
                .timeout
                .map(|t| setting("timeout_ms", SettingValue::Int(t))),
        );
        items.extend(
            config
                .enable_trace
                .map(|t| setting("trace", SettingValue::Bool(t))),
        );
        items.extend(
            config
                .require_default
                .map(|r| setting("require_default", SettingValue::Bool(r))),
        );
        items.push(name_setting("start", &ruleset.start_step_id));
        let metadata: BTreeMap<_, _> = config.metadata.iter().collect();
        let labels = metadata
            .into_iter()
            .map(|(name, text)| Node::Label {
                name: Name::new(name),
                text: text.clone(),
            })
            .collect();
        items.extend(group("metadata", labels).map(Item::apart));
        items.extend(self.schema("input", &config.input_schema));
        items.extend(self.schema("output", &config.output_schema));
        Node::Ruleset {
            name: Name::new(&config.name),
            block: Block {
                items,
                ..Block::default()
            },
        }
    }

    fn sub_rule(&mut self, name: &str, graph: &StudioSubRuleGraph) -> Node {
        self.place = format!("sub-rule `{name}`");
        let mut items = vec![name_setting("start", &graph.entry_step)];
        items.extend(self.schema("input", &graph.input_schema));
        items.extend(self.schema("output", &graph.output_schema));
        for step in &graph.steps {
            items.push(Item::new(self.step(step, Some(name))).apart());
        }
        Node::SubRule {
            name: Name::new(name),
            block: Block {
                items,
                ..Block::default()
            },
        }
    }

    // ── Schemas ─────────────────────────────────────────────────────────────

    fn schema(&mut self, key: &'static str, schema: &Option<Json>) -> Option<Item> {
        let schema = schema.as_ref().filter(|s| !s.is_null())?;
        let fields: Vec<InputField> = match serde_json::from_value(schema.clone()) {
            Ok(fields) => fields,
            Err(e) => {
                self.problem(format_args!(
                    "its {key} schema is not a list of fields: {e}"
                ));
                return None;
            }
        };
        let fields = fields.iter().map(|f| self.field(f)).collect();
        group(key, fields).map(Item::apart)
    }

    fn field(&mut self, field: &InputField) -> Node {
        let default = field
            .default_value
            .as_ref()
            .and_then(|value| serde_json::to_value(value).ok())
            .and_then(|value| self.literal(&value));
        let is_object = field.field_type == InputFieldType::Object;
        let mut innermost = field;
        while let Some(item) = &innermost.item_type {
            innermost = item;
        }
        let nested = (!innermost.fields.is_empty())
            .then(|| Block::of(innermost.fields.iter().map(|f| self.field(f))));
        let short = is_object && field.required && default.is_none() && nested.is_some();
        let optional = !field.required && default.is_none();
        Node::Field(Box::new(Field {
            name: Name::new(&field.name),
            ty: (!short).then(|| type_expr(field, optional)),
            required: field.required && default.is_some(),
            default,
            description: field.description.clone().filter(|d| !d.is_empty()),
            fields: nested,
        }))
    }

    // ── Expressions ─────────────────────────────────────────────────────────

    fn literal(&mut self, value: &Json) -> Option<ExprText> {
        match json_literal(value) {
            Ok(source) => self.source(&source),
            Err(e) => {
                self.problem(e);
                None
            }
        }
    }

    fn value(&mut self, expr: &StudioExpr) -> ExprText {
        let text = convert_expr(expr.clone(), "")
            .map_err(|e| e.to_string())
            .and_then(|expr| expr_to_text(&expr));
        text.unwrap_or_else(|e| {
            self.problem(e);
            ExprText::default()
        })
    }

    /// Source text the engine reads, as in a condition or a table cell.
    fn source(&mut self, source: &str) -> Option<ExprText> {
        let expr = match ExprParser::parse(source) {
            Ok(expr) => expr,
            Err(e) => {
                self.problem(format_args!("`{source}` is not a valid expression: {e}"));
                return None;
            }
        };
        // Keep the writer's own words where the text means the same.
        let as_written =
            ExprText::from_source(source).filter(|text| text.parse().is_ok_and(|e| e == expr));
        match as_written.map_or_else(|| expr_to_text(&expr), Ok) {
            Ok(text) => Some(text),
            Err(e) => {
                self.problem(e);
                None
            }
        }
    }

    // ── Steps ───────────────────────────────────────────────────────────────

    fn step(&mut self, step: &StudioStep, graph: Option<&str>) -> Node {
        self.place = match graph {
            Some(graph) => format!("step `{graph}/{}`", step.id),
            None => format!("step `{}`", step.id),
        };
        let mut items: Vec<Item> = text_setting("description", &step.description)
            .into_iter()
            .collect();
        let word = match &step.kind {
            StudioStepKind::Decision {
                branches,
                default_next_step_id,
            } => {
                for branch in branches {
                    items.extend(self.branch(branch));
                }
                items.extend(default_next_step_id.as_ref().map(|target| {
                    Item::new(Node::Else {
                        target: Name::new(target),
                    })
                }));
                StepWord::Decision
            }
            StudioStepKind::Action {
                assignments,
                external_calls,
                logging,
                next_step_id,
            } => {
                for a in assignments {
                    items.push(Item::new(Node::Assign {
                        name: Name::new(&a.name),
                        value: self.value(&a.value),
                    }));
                }
                for call in external_calls {
                    items.push(Item::new(self.call(call)));
                }
                items.extend(logging.as_ref().map(|log| Item::new(self.log(log))));
                items.push(next(next_step_id));
                StepWord::Action
            }
            StudioStepKind::Terminal {
                code,
                message,
                output,
            } => {
                items.push(setting("code", SettingValue::Text(code.clone())));
                items.extend(self.message(message.as_ref()));
                let output = output
                    .iter()
                    .map(|field| Node::Entry {
                        name: Name::new(&field.name),
                        value: self.value(&field.value),
                    })
                    .collect();
                items.extend(group("output", output));
                StepWord::Result
            }
            StudioStepKind::SubRule {
                ref_name,
                bindings,
                outputs,
                return_policy,
                next_step_id,
            } => {
                items.push(name_setting("sub_rule", ref_name));
                items.extend(
                    return_policy
                        .as_ref()
                        .map(|policy| name_setting("return_policy", policy)),
                );
                let bindings = bindings
                    .iter()
                    .map(|b| Node::Entry {
                        name: Name::new(&b.field),
                        value: self.value(&b.expr),
                    })
                    .collect();
                items.extend(group("input", bindings));
                let outputs = outputs
                    .iter()
                    .map(|o| Node::Copy {
                        name: Name::new(&o.parent_var),
                        from: Name::new(&o.child_var),
                    })
                    .collect();
                items.extend(group("output", outputs));
                let ends_here = return_policy.as_deref() == Some("propagate_terminal");
                if !(ends_here && next_step_id.is_empty()) {
                    items.push(next(next_step_id));
                }
                StepWord::Run
            }
            StudioStepKind::DecisionTable {
                hit_policy,
                aggregate,
                inputs,
                outputs,
                rules,
                default,
                next_step_id,
            } => {
                let words = [("hit", hit_policy), ("aggregate", aggregate)];
                items.extend(
                    words
                        .into_iter()
                        .filter_map(|(key, word)| Some(name_setting(key, word.as_ref()?))),
                );
                let mut rows = self.table(inputs, outputs, rules, default.as_deref());
                if !items.is_empty() {
                    rows[0] = rows[0].clone().apart();
                }
                items.extend(rows);
                items.push(next(next_step_id).apart());
                StepWord::Table
            }
        };
        Node::Step {
            word,
            id: Name::new(&step.id),
            title: (step.name != step.id).then(|| step.name.clone()),
            block: Block {
                items,
                ..Block::default()
            },
        }
    }

    fn branch(&mut self, branch: &StudioBranch) -> Option<Item> {
        let source = condition_to_expr_string(&branch.condition);
        let written = matches!(branch.condition, StudioCondition::Expression { .. });
        let condition = if written {
            self.source(&source)?
        } else {
            // Conditions built in the editor carry a parenthesis around every part.
            match ExprParser::parse(&source) {
                Ok(expr) => match expr_to_text(&expr) {
                    Ok(text) => text,
                    Err(e) => {
                        self.problem(e);
                        return None;
                    }
                },
                Err(e) => {
                    self.problem(format_args!("`{source}` is not a valid expression: {e}"));
                    return None;
                }
            }
        };
        // Conversion from the engine format keeps the condition as the label.
        let repeats = |label: &str| {
            label == source
                || ExprText::from_source(label).is_some_and(|l| l.source() == condition.source())
        };
        Some(Item::new(Node::When {
            target: Name::new(&branch.next_step_id),
            label: branch
                .label
                .clone()
                .filter(|label| !label.is_empty() && !repeats(label)),
            condition: condition.break_if_long(CONDITION_WIDTH),
        }))
    }

    /// The engine does not evaluate a message: an expression there shows up as
    /// its source text. So that is what is written.
    fn note_fixed_text(&mut self, what: &str, expr: &StudioExpr) {
        let is_text = matches!(
            expr,
            StudioExpr::Literal {
                value: Json::String(_),
                ..
            }
        );
        if !is_text {
            self.notes.push(format!(
                "{}: its {what} is an expression, which the engine does not evaluate. \
                 The text the engine shows is written instead",
                self.place
            ));
        }
    }

    fn message(&mut self, message: Option<&StudioTerminalMessage>) -> Option<Item> {
        if let Some(StudioTerminalMessage::Expr(expr)) = message {
            self.note_fixed_text("message", expr);
        }
        text_setting(
            "message",
            &Some(terminal_message_to_engine_string(message.cloned())),
        )
    }

    fn log(&mut self, log: &StudioLogging) -> Node {
        self.note_fixed_text("log message", &log.message);
        let level = log.level.as_deref().filter(|level| {
            let known = LOG_LEVELS.contains(level);
            if !known {
                // The engine logs at `info` then.
                self.notes.push(format!(
                    "{}: the log level `{level}` does not exist and is left out",
                    self.place
                ));
            }
            known
        });
        Node::Log {
            level: level.map(str::to_string),
            message: expr_to_log_message(log.message.clone()),
        }
    }

    fn call(&mut self, call: &StudioExternalCall) -> Node {
        let mut items = Vec::new();
        items.extend(
            call.timeout
                .map(|t| setting("timeout_ms", SettingValue::Int(t))),
        );
        let params: BTreeMap<_, _> = call.params.iter().collect();
        let params = params
            .into_iter()
            .map(|(name, value)| Node::Entry {
                name: Name::new(name),
                value: self.value(value),
            })
            .collect();
        items.extend(group("params", params));
        Node::Call {
            result: call.result_variable.as_ref().map(Name::new),
            target: call.target.clone(),
            method: call.call_type.clone(),
            block: (!items.is_empty()).then(|| Block {
                items,
                ..Block::default()
            }),
        }
    }

    // ── Tables ──────────────────────────────────────────────────────────────

    fn table(
        &mut self,
        inputs: &[String],
        outputs: &[String],
        rules: &[Json],
        default: Option<&[Json]>,
    ) -> Vec<Item> {
        let mut rows = vec![Item::new(Node::Header {
            inputs: inputs.iter().filter_map(|i| self.source(i)).collect(),
            outputs: outputs.iter().map(Name::new).collect(),
        })];
        let step = self.place.clone();
        for (i, rule) in rules.iter().enumerate() {
            self.place = format!("{step}, row {}", i + 1);
            let cells = |key: &str| rule.get(key).and_then(Json::as_array);
            let (Some(when), Some(then)) = (cells("when"), cells("then")) else {
                self.problem("a row needs a `when` and a `then` list");
                continue;
            };
            if (when.len(), then.len()) != (inputs.len(), outputs.len()) {
                self.problem("the number of cells does not match the number of columns");
                continue;
            }
            rows.push(Item::new(Node::Row {
                input: RowInput::Cells(
                    when.iter()
                        .map(|cell| self.input_cell(cell).unwrap_or(Cell::Any))
                        .collect(),
                ),
                outputs: self.output_cells(then),
            }));
        }
        if let Some(default) = default {
            self.place = format!("{step}, default row");
            rows.push(Item::new(Node::Row {
                input: RowInput::Else,
                outputs: self.output_cells(default),
            }));
        }
        self.place = step;
        rows
    }

    /// Reads a cell the way `ordo_core::rule::DecisionTable` does. `None` is
    /// reported.
    fn input_cell(&mut self, cell: &Json) -> Option<Cell> {
        let Some(text) = cell.as_str().map(str::trim) else {
            return match cell {
                Json::Null => Some(Cell::Any),
                value => self.literal(value).map(Cell::Value),
            };
        };
        if matches!(text, "" | "*" | "-") {
            return Some(Cell::Any);
        }
        for op in [">=", "<=", "!=", "==", ">", "<"] {
            if let Some(rest) = text.strip_prefix(op) {
                return self.source(rest).map(|value| Cell::Compare(op, value));
            }
        }
        if let Some(rest) = text.strip_prefix('=') {
            return self.source(rest).map(Cell::When);
        }
        for (prefix, negated) in [("not in ", true), ("in ", false)] {
            if let Some(rest) = text.strip_prefix(prefix) {
                return self.source(rest).map(|list| Cell::In { negated, list });
            }
        }
        if let Some((low, high)) = range(text) {
            let (Some(low), Some(high)) = (low, high) else {
                self.problem(format_args!("the range `{text}` has no end"));
                return None;
            };
            return Some(Cell::Range(low, high));
        }
        self.source(&quote(text)).map(Cell::Value)
    }

    fn output_cells(&mut self, cells: &[Json]) -> Vec<ExprText> {
        cells
            .iter()
            .map(|cell| {
                let expression = cell
                    .as_str()
                    .and_then(|text| text.trim_start().strip_prefix('='));
                let text = match expression {
                    Some(source) => {
                        let text = self.source(source.trim());
                        let value = text.as_ref().and_then(|t| t.parse().ok());
                        match value.as_ref().and_then(constant) {
                            // `"= 5"` is the value 5.
                            Some(value) => self.literal(&value),
                            None => text,
                        }
                    }
                    None => self.literal(cell),
                };
                text.unwrap_or_default()
            })
            .collect()
    }
}

fn next(target: &str) -> Item {
    Item::new(Node::Next {
        target: Name::new(target),
    })
}

/// The two ends of a cell such as `18..65`, if the engine reads it as a range.
/// An end is `None` when it is not finite.
pub fn range(cell: &str) -> Option<(Option<String>, Option<String>)> {
    let (low, high) = cell.split_once("..")?;
    Some((bound(low)?, bound(high)?))
}

fn bound(text: &str) -> Option<Option<String>> {
    let text = text.trim();
    if let Ok(int) = text.parse::<i64>() {
        return Some(Some(int.to_string()));
    }
    let number = text.parse::<f64>().ok()?;
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let as_written = text
        .strip_prefix('-')
        .unwrap_or(text)
        .split_once('.')
        .is_some_and(|(int, fraction)| digits(int) && digits(fraction));
    if as_written {
        return Some(Some(text.to_string()));
    }
    // `1e3`, `.5`: written out, since expressions do not have these forms.
    let finite = number.is_finite().then(|| Json::from(number));
    Some(finite.and_then(|n| json_literal(&n).ok()))
}

fn type_expr(field: &InputField, optional: bool) -> TypeExpr {
    let word = match field.field_type {
        InputFieldType::String => "string",
        InputFieldType::Number => "number",
        InputFieldType::Decimal => "decimal",
        InputFieldType::Boolean => "boolean",
        InputFieldType::Array => "array",
        InputFieldType::Object => "object",
        InputFieldType::Any => "any",
    };
    TypeExpr {
        word: word.to_string(),
        optional,
        item: field
            .item_type
            .as_ref()
            .map(|item| Box::new(type_expr(item, !item.required))),
    }
}
