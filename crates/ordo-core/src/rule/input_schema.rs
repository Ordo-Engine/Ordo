//! Input contract for a RuleSet
//!
//! A ruleset can declare the input fields it expects. Before execution the
//! input is checked against the declaration: missing required fields and type
//! mismatches are rejected with one error listing every problem, and missing
//! optional fields with a default are filled in. Without this, a missing field
//! silently makes a condition false (e.g. `age < 18` passes when `age` is not
//! sent), which is fail-open for hard business rules.
//!
//! The shape matches the Studio editor's `SchemaField`, so a schema authored
//! there is enforced by the engine as-is.

use super::model::{step_label, RuleSet};
use super::step::{Action, ActionKind, Condition, Step, StepKind, SubRuleGraph};
use crate::context::Value;
use crate::error::{OrdoError, Result};
use crate::expr::Expr;
use hashbrown::HashMap as FastMap;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Declared type of an input field
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputFieldType {
    String,
    /// Integer or float
    Number,
    /// Exact decimal (money). Numbers and numeric strings are converted to a
    /// decimal value before execution; send amounts as strings to keep more
    /// than ~15 significant digits.
    Decimal,
    Boolean,
    Array,
    Object,
    /// No type check (also used for unrecognized type names)
    #[default]
    #[serde(other)]
    Any,
}

/// One declared input field
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputField {
    /// Field name (one path segment; nest with `fields`)
    pub name: String,

    /// Expected type
    #[serde(rename = "type", default)]
    pub field_type: InputFieldType,

    /// Must be present and non-null
    #[serde(default)]
    pub required: bool,

    /// Description (documentation only)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Value used when the field is absent (or null)
    #[serde(
        default,
        rename = "defaultValue",
        alias = "default_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_value: Option<Value>,

    /// Nested fields, for `object`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<InputField>,

    /// Element schema, for `array`
    #[serde(
        default,
        rename = "itemType",
        alias = "item_type",
        skip_serializing_if = "Option::is_none"
    )]
    pub item_type: Option<Box<InputField>>,
}

/// Validate `input` against `schema`, filling in defaults.
///
/// Returns `OrdoError::InvalidInput` listing every violation.
pub fn apply_input_schema(schema: &[InputField], input: &mut Value) -> Result<()> {
    if schema.is_empty() {
        return Ok(());
    }
    let mut errors = Vec::new();
    match input {
        Value::Object(_) => check_fields(schema, input, "", &mut errors),
        Value::Null => {
            *input = Value::object(std::collections::HashMap::new());
            check_fields(schema, input, "", &mut errors);
        }
        other => errors.push(format!("input: expected object, got {}", other.type_name())),
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(OrdoError::InvalidInput { errors })
    }
}

fn check_fields(fields: &[InputField], obj: &mut Value, prefix: &str, errors: &mut Vec<String>) {
    let Value::Object(map) = obj else {
        return;
    };
    for field in fields {
        let path = if prefix.is_empty() {
            field.name.clone()
        } else {
            format!("{prefix}.{}", field.name)
        };
        let absent = matches!(map.get(field.name.as_str()), None | Some(Value::Null));
        if absent {
            if let Some(default) = &field.default_value {
                map.insert(field.name.as_str().into(), default.clone());
            } else if field.required {
                errors.push(format!("{path}: required field is missing"));
                continue;
            } else if fills_from_defaults(field) {
                // An optional object whose nested fields carry defaults: create it so
                // rules can rely on `parent.child` without the caller sending `{}`.
                map.insert(
                    field.name.as_str().into(),
                    Value::object(std::collections::HashMap::new()),
                );
            } else {
                continue;
            }
        }
        if let Some(value) = map.get_mut(field.name.as_str()) {
            check_value(field, value, &path, errors);
        }
    }
}

/// Whether an absent optional object can be built from its fields' defaults:
/// it has nested fields, none of them is required without a default, and at
/// least one has a default (directly or through a nested object).
fn fills_from_defaults(field: &InputField) -> bool {
    field.field_type == InputFieldType::Object
        && !field.fields.is_empty()
        && !field
            .fields
            .iter()
            .any(|f| f.required && f.default_value.is_none())
        && field
            .fields
            .iter()
            .any(|f| f.default_value.is_some() || fills_from_defaults(f))
}

fn check_value(field: &InputField, value: &mut Value, path: &str, errors: &mut Vec<String>) {
    let ok = match field.field_type {
        InputFieldType::Any => true,
        InputFieldType::String => matches!(value, Value::String(_)),
        InputFieldType::Number => matches!(value, Value::Int(_) | Value::Float(_)),
        InputFieldType::Decimal => {
            let converted = match &*value {
                Value::String(s) => crate::expr::parse_decimal(s.trim()),
                other => crate::context::to_decimal(other),
            };
            match converted {
                Some(d) => {
                    *value = Value::Decimal(d);
                    true
                }
                None => false,
            }
        }
        InputFieldType::Boolean => matches!(value, Value::Bool(_)),
        InputFieldType::Array => matches!(value, Value::Array(_)),
        InputFieldType::Object => matches!(value, Value::Object(_)),
    };
    if !ok {
        let field_type = match field.field_type {
            InputFieldType::String => "string",
            InputFieldType::Number => "number",
            InputFieldType::Decimal => "decimal",
            InputFieldType::Boolean => "boolean",
            InputFieldType::Array => "array",
            InputFieldType::Object => "object",
            InputFieldType::Any => "any",
        };
        errors.push(format!(
            "{path}: expected {field_type}, got {}",
            value.type_name()
        ));
        return;
    }
    if !field.fields.is_empty() && matches!(value, Value::Object(_)) {
        check_fields(&field.fields, value, path, errors);
    }
    if let (Some(item), Value::Array(items)) = (&field.item_type, value) {
        for (i, element) in items.iter_mut().enumerate() {
            let element_path = format!("{path}[{i}]");
            if matches!(element, Value::Null) {
                if item.required {
                    errors.push(format!("{element_path}: required element is null"));
                }
                continue;
            }
            check_value(item, element, &element_path, errors);
        }
    }
}

/// Input fields a ruleset reads but its input schema does not declare, as
/// `(step id, field path)` pairs. Empty when no schema is declared.
///
/// With a schema, a field outside it is almost always a typo: the input
/// check passes, the field is then missing at run time, and its comparison
/// quietly stops matching. Call after `RuleSet::compile()`.
pub fn undeclared_fields(ruleset: &RuleSet) -> Vec<(String, String)> {
    let schema = &ruleset.config.input_schema;
    if schema.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut step_ids: Vec<&String> = ruleset.steps.keys().collect();
    step_ids.sort();
    for id in step_ids {
        let mut refs = Vec::new();
        step_fields(&ruleset.steps[id], &mut refs);
        for FieldRef { path, .. } in refs {
            // `$name` is a variable and `$data.x` external data, not input.
            if path.starts_with('$') {
                continue;
            }
            if !declares(schema, &path) && !found.contains(&(id.clone(), path.clone())) {
                found.push((id.clone(), path));
            }
        }
    }
    found
}

/// A field or `$variable` an expression reads.
struct FieldRef {
    path: String,
    /// Only tested with `exists(...)`
    exists: bool,
}

fn step_fields(step: &Step, refs: &mut Vec<FieldRef>) {
    let mut expr = |e: &Expr| expr_fields(e, refs);
    match &step.kind {
        StepKind::Decision { branches, .. } => {
            for branch in branches {
                if let Condition::Expression(e) = &branch.condition {
                    expr(e);
                }
                for action in &branch.actions {
                    action_exprs(action, &mut expr);
                }
            }
        }
        StepKind::Action { actions, .. } => {
            for action in actions {
                action_exprs(action, &mut expr);
            }
        }
        StepKind::Terminal { result } => result.output.iter().for_each(|(_, e)| expr(e)),
        StepKind::SubRule { bindings, .. } => bindings.iter().for_each(|(_, e)| expr(e)),
        StepKind::DecisionTable(table) => {
            for row in &table.compiled_rules {
                row.condition.iter().for_each(&mut expr);
                row.outputs.iter().for_each(&mut expr);
            }
            table.compiled_default.iter().flatten().for_each(&mut expr);
        }
    }
}

fn action_exprs(action: &Action, f: &mut impl FnMut(&Expr)) {
    match &action.kind {
        ActionKind::SetVariable { value, .. } | ActionKind::Metric { value, .. } => f(value),
        ActionKind::CallRuleSet { input_mapping, .. } => input_mapping.iter().for_each(f),
        ActionKind::ExternalCall { params, .. } => params.iter().for_each(|(_, e)| f(e)),
        ActionKind::Log { .. } => {}
    }
}

fn expr_fields(expr: &Expr, refs: &mut Vec<FieldRef>) {
    match expr {
        Expr::Field(path) | Expr::Exists(path) => refs.push(FieldRef {
            path: path.clone(),
            exists: matches!(expr, Expr::Exists(_)),
        }),
        Expr::Literal(_) => {}
        Expr::Binary { left, right, .. } => {
            expr_fields(left, refs);
            expr_fields(right, refs);
        }
        Expr::Unary { operand, .. } => expr_fields(operand, refs),
        Expr::Call { args, .. } | Expr::Array(args) | Expr::Coalesce(args) => {
            args.iter().for_each(|e| expr_fields(e, refs))
        }
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => {
            expr_fields(condition, refs);
            expr_fields(then_branch, refs);
            expr_fields(else_branch, refs);
        }
        Expr::Object(pairs) => pairs.iter().for_each(|(_, e)| expr_fields(e, refs)),
    }
}

/// Variables read as `$name` that nothing in the ruleset ever assigns, as
/// `(step id, "$name")` pairs (steps of an inline sub-rule graph report
/// `<graph>/<step>`). Call after `RuleSet::compile()` or `compile_all()`.
///
/// In a condition such a variable is not an error at run time: it is missing
/// and the comparison false, so a typo silently changes the result. The check does not look at the order of
/// steps, and only reports a name that can never have a value:
///
/// - Assigned means a `set_variable` action, a decision table output, the
///   result of a `call_rule_set` or `external_call`, or a sub-rule output.
/// - The steps and each sub-rule graph are checked on their own, because a
///   sub-rule starts with its bindings and none of the caller's variables.
/// - `$name` falls back to an input field of that name (see `Context::get`).
///   `$data` is external data from the host and never reported. Other names
///   count when the input schema or a sub-rule binding declares them.
/// - A name that is tested with `exists($name)` is expected to be missing.
pub fn undefined_variables(ruleset: &RuleSet) -> Vec<(String, String)> {
    let mut graphs: Vec<(&String, &SubRuleGraph)> = ruleset.sub_rules.iter().collect();
    graphs.sort_by_key(|(name, _)| *name);

    let mut found = Vec::new();
    undefined_in_steps(ruleset, None, &ruleset.steps, &mut found);
    for (name, graph) in graphs {
        undefined_in_steps(ruleset, Some(name), &graph.steps, &mut found);
    }
    found
}

fn undefined_in_steps(
    ruleset: &RuleSet,
    graph: Option<&str>,
    steps: &FastMap<String, Step>,
    found: &mut Vec<(String, String)>,
) {
    let mut known: HashSet<&str> = HashSet::from(["data"]);
    match graph {
        None => known.extend(
            ruleset
                .config
                .input_schema
                .iter()
                .filter_map(|field| field.name.strip_prefix('$')),
        ),
        Some(graph) => known.extend(bound_variables(ruleset, graph)),
    }

    let mut ids: Vec<&String> = steps.keys().collect();
    ids.sort();
    let mut reads: Vec<(&String, String)> = Vec::new();
    let mut tested: HashSet<String> = HashSet::new();
    for id in ids {
        let step = &steps[id];
        assigned_variables(step, &mut known);
        if tests_unparsed_field(step) {
            // Its `exists($name)` cannot be read. The parse error is reported
            // already; the names are checked once it is fixed.
            return;
        }
        let mut refs = Vec::new();
        step_fields(step, &mut refs);
        for field in refs {
            let Some(name) = field.path.strip_prefix('$') else {
                continue;
            };
            let name = name.split('.').next().unwrap_or(name).to_string();
            if field.exists {
                tested.insert(name);
            } else if !name.is_empty() {
                reads.push((id, name));
            }
        }
    }

    let mut reported = HashSet::new();
    for (id, name) in reads {
        if known.contains(name.as_str()) || tested.contains(&name) {
            continue;
        }
        let entry = (step_label(graph, id), format!("${name}"));
        if reported.insert(entry.clone()) {
            found.push(entry);
        }
    }
}

/// `$name` fields that callers bind into the input of sub-rule `graph`.
fn bound_variables<'a>(ruleset: &'a RuleSet, graph: &str) -> Vec<&'a str> {
    let nested = ruleset.sub_rules.values().flat_map(|g| g.steps.values());
    let mut names = Vec::new();
    for step in ruleset.steps.values().chain(nested) {
        if let StepKind::SubRule {
            ref_name, bindings, ..
        } = &step.kind
        {
            if ref_name == graph {
                names.extend(bindings.iter().filter_map(|(f, _)| f.strip_prefix('$')));
            }
        }
    }
    names
}

/// Whether the step has a condition that did not parse and may test a field
/// with `exists`.
fn tests_unparsed_field(step: &Step) -> bool {
    let StepKind::Decision { branches, .. } = &step.kind else {
        return false;
    };
    branches
        .iter()
        .any(|b| matches!(&b.condition, Condition::ExpressionString(s) if s.contains("exists")))
}

/// Record every variable name the step can assign in the current context.
fn assigned_variables<'a>(step: &'a Step, names: &mut HashSet<&'a str>) {
    fn from_actions<'a>(actions: &'a [Action], names: &mut HashSet<&'a str>) {
        for action in actions {
            match &action.kind {
                ActionKind::SetVariable { name, .. } => {
                    names.insert(name);
                }
                ActionKind::CallRuleSet {
                    result_variable, ..
                } => {
                    names.insert(result_variable);
                }
                ActionKind::ExternalCall {
                    result_variable: Some(name),
                    ..
                } => {
                    names.insert(name);
                }
                _ => {}
            }
        }
    }
    match &step.kind {
        StepKind::Decision { branches, .. } => {
            for branch in branches {
                from_actions(&branch.actions, names);
            }
        }
        StepKind::Action { actions, .. } => from_actions(actions, names),
        StepKind::Terminal { .. } => {}
        StepKind::SubRule { outputs, .. } => {
            names.extend(outputs.iter().map(|(parent_var, _)| parent_var.as_str()));
        }
        StepKind::DecisionTable(table) => names.extend(table.outputs.iter().map(String::as_str)),
    }
}

/// Whether `path` is declared. Past an object without listed fields, or any
/// non-object type, the rest of the path is not checked.
fn declares(fields: &[InputField], path: &str) -> bool {
    let mut fields = fields;
    for segment in path.split('.') {
        let Some(field) = fields.iter().find(|f| f.name == segment) else {
            return false;
        };
        if field.field_type != InputFieldType::Object || field.fields.is_empty() {
            return true;
        }
        fields = &field.fields;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(json: &str) -> Vec<InputField> {
        serde_json::from_str(json).unwrap()
    }

    fn input(json: &str) -> Value {
        serde_json::from_str(json).unwrap()
    }

    fn errors(result: Result<()>) -> Vec<String> {
        match result {
            Err(OrdoError::InvalidInput { errors }) => errors,
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn accepts_studio_shape_and_reports_every_violation() {
        let schema = schema(
            r#"[
              {"name": "age", "type": "number", "required": true},
              {"name": "country", "type": "string", "defaultValue": "CN"},
              {"name": "applicant", "type": "object", "required": true, "fields": [
                {"name": "score", "type": "number", "required": true}
              ]},
              {"name": "items", "type": "array", "itemType": {"name": "item", "type": "object", "fields": [
                {"name": "price", "type": "number", "required": true}
              ]}}
            ]"#,
        );

        let mut ok =
            input(r#"{"age": 30, "applicant": {"score": 700.0}, "items": [{"price": 1}]}"#);
        apply_input_schema(&schema, &mut ok).unwrap();
        assert_eq!(ok.get_path("country"), Some(&Value::string("CN")));

        let mut bad = input(r#"{"applicant": {"score": "700"}, "items": [{"price": 1}, {}]}"#);
        let errs = errors(apply_input_schema(&schema, &mut bad));
        assert_eq!(
            errs,
            vec![
                "age: required field is missing",
                "applicant.score: expected number, got string",
                "items[1].price: required field is missing",
            ]
        );
    }

    #[test]
    fn decimal_fields_are_converted_exactly() {
        let schema = schema(
            r#"[{"name": "price", "type": "decimal", "required": true},
                {"name": "fee", "type": "decimal"},
                {"name": "rate", "type": "decimal"}]"#,
        );
        let mut ok = input(r#"{"price": 0.1, "fee": "12345678901234567.89", "rate": 3}"#);
        apply_input_schema(&schema, &mut ok).unwrap();
        assert_eq!(
            ok.get_path("price"),
            Some(&Value::decimal("0.1".parse().unwrap()))
        );
        assert_eq!(
            ok.get_path("fee"),
            Some(&Value::decimal("12345678901234567.89".parse().unwrap()))
        );
        assert!(ok.get_path("rate").unwrap().is_decimal());

        let errs = errors(apply_input_schema(
            &schema,
            &mut input(r#"{"price": "abc"}"#),
        ));
        assert_eq!(errs, vec!["price: expected decimal, got string"]);
    }

    #[test]
    fn null_counts_as_missing() {
        let schema = schema(r#"[{"name": "age", "type": "number", "required": true}]"#);
        let errs = errors(apply_input_schema(&schema, &mut input(r#"{"age": null}"#)));
        assert_eq!(errs, vec!["age: required field is missing"]);
    }

    #[test]
    fn missing_optional_object_is_built_from_nested_defaults() {
        let schema = schema(
            r#"[
              {"name": "urgency", "type": "object", "fields": [
                {"name": "score", "type": "number", "defaultValue": 0}
              ]},
              {"name": "flags", "type": "object", "fields": [
                {"name": "limits", "type": "object", "fields": [
                  {"name": "max", "type": "number", "defaultValue": 3}
                ]}
              ]},
              {"name": "contact", "type": "object", "fields": [
                {"name": "email", "type": "string", "required": true},
                {"name": "lang", "type": "string", "defaultValue": "en"}
              ]},
              {"name": "extra", "type": "object", "fields": [
                {"name": "note", "type": "string"}
              ]}
            ]"#,
        );
        let mut v = input("{}");
        apply_input_schema(&schema, &mut v).unwrap();
        assert_eq!(v.get_path("urgency.score"), Some(&Value::int(0)));
        assert_eq!(v.get_path("flags.limits.max"), Some(&Value::int(3)));
        // A required nested field means the caller has to send the object.
        assert_eq!(v.get_path("contact"), None);
        // Nothing to fill in, so nothing is created.
        assert_eq!(v.get_path("extra"), None);

        let mut partial = input(r#"{"urgency": {"score": 1.5}}"#);
        apply_input_schema(&schema, &mut partial).unwrap();
        assert_eq!(partial.get_path("urgency.score"), Some(&Value::float(1.5)));
    }

    #[test]
    fn empty_schema_accepts_anything() {
        apply_input_schema(&[], &mut Value::int(1)).unwrap();
    }

    #[test]
    fn reports_fields_the_schema_does_not_declare() {
        let mut ruleset = RuleSet::from_json(
            r#"{
              "config": {"name": "t", "version": "1", "entry_step": "d", "input_schema": [
                {"name": "jev", "type": "object", "fields": [
                  {"name": "intent", "type": "object", "fields": [{"name": "confidence", "type": "number"}]}
                ]},
                {"name": "order", "type": "object"}
              ]},
              "steps": {
                "d": {"id": "d", "name": "d", "type": "decision", "branches": [
                  {"condition": "jev.intent.confidense >= 0.6 && order.amount > 1 && $x > 0 && $data.limits.max > 0", "next_step": "t"},
                  {"condition": "jev.intent.confidence >= 0.6 || amount > 5", "next_step": "t"}
                ], "default_next": "t"},
                "t": {"id": "t", "name": "t", "type": "terminal", "result": {"code": "OK"}}
              }
            }"#,
        )
        .unwrap();
        ruleset.compile().unwrap();
        assert_eq!(
            undeclared_fields(&ruleset),
            vec![
                ("d".to_string(), "jev.intent.confidense".to_string()),
                ("d".to_string(), "amount".to_string()),
            ]
        );

        ruleset.config.input_schema.clear();
        assert!(undeclared_fields(&ruleset).is_empty());
    }

    #[test]
    fn undefined_variables_reports_only_names_no_step_assigns() {
        let mut ruleset = RuleSet::from_json(
            r#"{
              "config": {"name": "t", "version": "1", "entry_step": "d"},
              "steps": {
                "d": {"id": "d", "name": "d", "type": "decision", "branches": [
                  {"condition": "$known > 0 && $unknown_typo > 0 && $data.limits.max > 0", "next_step": "a"},
                  {"condition": "$table_out > 1", "next_step": "t"}
                ], "default_next": "t"},
                "a": {"id": "a", "name": "a", "type": "action",
                  "actions": [{"action": "set_variable", "name": "known", "value": "1"}],
                  "next_step": "tbl"},
                "tbl": {"id": "tbl", "name": "tbl", "type": "decision_table",
                  "inputs": ["x"], "outputs": ["table_out"],
                  "rules": [{"when": ["*"], "then": [1]}], "default": [0], "next_step": "t"},
                "t": {"id": "t", "name": "t", "type": "terminal", "result": {"code": "OK"}}
              }
            }"#,
        )
        .unwrap();
        ruleset.compile().unwrap();
        assert_eq!(
            undefined_variables(&ruleset),
            vec![("d".to_string(), "$unknown_typo".to_string())]
        );
    }

    #[test]
    fn undefined_variables_knows_every_way_to_get_a_value() {
        let mut ruleset = RuleSet::from_json(
            r#"{
              "config": {"name": "t", "version": "1", "entry_step": "calls",
                "input_schema": [{"name": "$region", "type": "string"}]},
              "steps": {
                "calls": {"id": "calls", "name": "calls", "type": "action", "actions": [
                  {"action": "call_rule_set", "ruleset_name": "rate", "result_variable": "rate"},
                  {"action": "external_call", "service": "crm", "method": "get", "params": [], "result_variable": "crm"}
                ], "next_step": "sub"},
                "sub": {"id": "sub", "name": "sub", "type": "sub_rule", "ref_name": "fee",
                  "bindings": [["amount", "amount"], ["$plan", "plan"]],
                  "outputs": [["fee", "total"]], "next_step": "d"},
                "d": {"id": "d", "name": "d", "type": "decision", "branches": [
                  {"condition": "$rate.output.price > 0 && $crm.payload.vip && $fee > 0", "next_step": "t",
                   "actions": [{"action": "set_variable", "name": "from_branch", "value": "1"}]},
                  {"condition": "$region == \"eu\" && $data.limits.max > 0", "next_step": "t"},
                  {"condition": "exists($promo) && $promo.rate > 0", "next_step": "t"}
                ], "default_next": "t"},
                "t": {"id": "t", "name": "t", "type": "terminal", "result": {"code": "OK",
                  "output": [["x", "$from_branch"], ["y", "coalesce($typo, 0)"]]}}
              },
              "sub_rules": {"fee": {"entry_step": "a", "steps": {
                "a": {"id": "a", "name": "a", "type": "action", "actions": [
                  {"action": "set_variable", "name": "base", "value": "$plan.price + $rate.output.price"},
                  {"action": "set_variable", "name": "total", "value": "$base * amount"}
                ], "next_step": "e"},
                "e": {"id": "e", "name": "e", "type": "terminal", "result": {"code": "OK"}}
              }}}
            }"#,
        )
        .unwrap();
        ruleset.compile().unwrap();
        assert_eq!(
            undefined_variables(&ruleset),
            vec![
                ("t".to_string(), "$typo".to_string()),
                // Set by the caller, which a sub-rule cannot see.
                ("fee/a".to_string(), "$rate".to_string()),
            ]
        );
    }

    #[test]
    fn undefined_variables_waits_for_an_unparsed_exists() {
        let mut ruleset = RuleSet::from_json(
            r#"{
              "config": {"name": "t", "version": "1", "entry_step": "d"},
              "steps": {
                "d": {"id": "d", "name": "d", "type": "decision", "branches": [
                  {"condition": "exists($promo) &&", "next_step": "t"},
                  {"condition": "$promo > 1", "next_step": "t"}
                ], "default_next": "t"},
                "t": {"id": "t", "name": "t", "type": "terminal", "result": {"code": "OK"}}
              }
            }"#,
        )
        .unwrap();
        assert_eq!(ruleset.compile_all().len(), 1);
        assert!(undefined_variables(&ruleset).is_empty());
    }
}
