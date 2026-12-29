//! Rule model definitions
//!
//! Defines the structure of rule sets

use super::input_schema::InputField;
use super::step::{Action, ActionKind, Step, StepKind, SubRuleGraph};
use crate::error::Result;
use hashbrown::HashMap as FastMap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// RuleSet configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleSetConfig {
    /// RuleSet name
    pub name: String,

    /// Tenant ID (optional, for multi-tenancy)
    #[serde(default)]
    pub tenant_id: Option<String>,

    /// RuleSet version
    #[serde(default = "default_version")]
    pub version: String,

    /// Description
    #[serde(default)]
    pub description: String,

    /// Entry step ID
    #[serde(default = "default_entry_step")]
    pub entry_step: String,

    /// Field missing behavior (default: lenient)
    #[serde(default)]
    pub field_missing: FieldMissingBehavior,

    /// Max execution depth
    #[serde(default = "default_max_depth")]
    pub max_depth: usize,

    /// Timeout in milliseconds (0 = no timeout)
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,

    /// Whether to enable tracing
    #[serde(default)]
    pub enable_trace: bool,

    /// Custom metadata
    #[serde(default)]
    pub metadata: HashMap<String, String>,

    /// Declared input fields, checked before execution (empty = no check)
    #[serde(default, alias = "inputSchema", skip_serializing_if = "Vec::is_empty")]
    pub input_schema: Vec<InputField>,

    /// Report a decision table that can fail for lack of a `default` row as an
    /// error in `ordo validate` instead of a warning. Execution is the same.
    #[serde(default, alias = "requireDefault", skip_serializing_if = "is_false")]
    pub require_default: bool,
}

fn default_version() -> String {
    "1.0.0".to_string()
}

fn default_entry_step() -> String {
    "start".to_string()
}

fn default_max_depth() -> usize {
    100
}

fn default_timeout_ms() -> u64 {
    5000
}

/// Step id as diagnostics report it: `<graph>/<step>` inside an inline sub-rule.
pub(super) fn step_label(graph: Option<&str>, step_id: &str) -> String {
    match graph {
        Some(graph) => format!("{graph}/{step_id}"),
        None => step_id.to_string(),
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Field missing behavior
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldMissingBehavior {
    /// Treat missing field as null (lenient)
    #[default]
    Lenient,
    /// Return error on missing field (strict)
    Strict,
    /// Use default value if provided
    Default,
}

/// Complete RuleSet definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleSet {
    /// Configuration
    pub config: RuleSetConfig,

    /// Steps by ID (hashbrown for faster lookup in the execution hot loop)
    pub steps: FastMap<String, Step>,

    /// Inline sub-rule graphs referenced by StepKind::SubRule
    #[serde(default)]
    pub sub_rules: FastMap<String, SubRuleGraph>,
}

impl RuleSet {
    /// Create a new RuleSet
    pub fn new(name: impl Into<String>, entry_step: impl Into<String>) -> Self {
        Self {
            config: RuleSetConfig {
                name: name.into(),
                tenant_id: None,
                version: default_version(),
                description: String::new(),
                entry_step: entry_step.into(),
                field_missing: FieldMissingBehavior::default(),
                max_depth: default_max_depth(),
                timeout_ms: default_timeout_ms(),
                enable_trace: false,
                metadata: HashMap::new(),
                input_schema: Vec::new(),
                require_default: false,
            },
            steps: FastMap::new(),
            sub_rules: FastMap::new(),
        }
    }

    /// Add a sub-rule graph
    pub fn add_sub_rule(&mut self, name: impl Into<String>, graph: SubRuleGraph) -> &mut Self {
        self.sub_rules.insert(name.into(), graph);
        self
    }

    /// Add a step
    pub fn add_step(&mut self, step: Step) -> &mut Self {
        self.steps.insert(step.id.clone(), step);
        self
    }

    /// Get a step by ID
    pub fn get_step(&self, id: &str) -> Option<&Step> {
        self.steps.get(id)
    }

    /// Names of the rulesets this ruleset calls directly through
    /// `call_rule_set` actions, in steps and inline sub-rules.
    ///
    /// Does not allocate when the ruleset calls nothing.
    pub fn called_rulesets(&self) -> Vec<&str> {
        fn collect<'a>(names: &mut Vec<&'a str>, actions: &'a [Action]) {
            for action in actions {
                if let ActionKind::CallRuleSet { ruleset_name, .. } = &action.kind {
                    if !names.contains(&ruleset_name.as_str()) {
                        names.push(ruleset_name.as_str());
                    }
                }
            }
        }
        let mut names: Vec<&str> = Vec::new();
        let steps = self
            .steps
            .values()
            .chain(self.sub_rules.values().flat_map(|g| g.steps.values()));
        for step in steps {
            match &step.kind {
                StepKind::Action { actions, .. } => collect(&mut names, actions),
                StepKind::Decision { branches, .. } => {
                    for branch in branches {
                        collect(&mut names, &branch.actions);
                    }
                }
                _ => {}
            }
        }
        names
    }

    /// Decision tables that fail at run time on an input no row matches, by the
    /// step id diagnostics report (`<graph>/<step>` inside a sub-rule).
    pub fn tables_without_default(&self) -> Vec<String> {
        let graphs = self.sub_rules.iter().map(|(n, g)| (Some(n), &g.steps));
        let mut found: Vec<(Option<&String>, &String)> = std::iter::once((None, &self.steps))
            .chain(graphs)
            .flat_map(|(graph, steps)| steps.iter().map(move |(id, step)| (graph, id, step)))
            .filter(|(_, _, step)| {
                matches!(&step.kind, StepKind::DecisionTable(t) if t.can_fail_without_match())
            })
            .map(|(graph, id, _)| (graph, id))
            .collect();
        found.sort();
        found
            .into_iter()
            .map(|(graph, id)| step_label(graph.map(String::as_str), id))
            .collect()
    }

    /// Get entry step
    pub fn entry_step(&self) -> Option<&Step> {
        self.steps.get(&self.config.entry_step)
    }

    /// Validate the RuleSet
    pub fn validate(&self) -> std::result::Result<(), Vec<String>> {
        use super::step::StepKind;

        let mut errors = Vec::new();

        // Check entry step exists
        if !self.steps.contains_key(&self.config.entry_step) {
            errors.push(format!("Entry step '{}' not found", self.config.entry_step));
        }

        // Check all referenced steps and sub-rules exist
        for step in self.steps.values() {
            for next_step in step.referenced_steps() {
                if !self.steps.contains_key(&next_step) {
                    errors.push(format!(
                        "Step '{}' references non-existent step '{}'",
                        step.id, next_step
                    ));
                }
            }
            if let StepKind::SubRule { ref_name, .. } = &step.kind {
                if !self.sub_rules.contains_key(ref_name) {
                    errors.push(format!(
                        "Step '{}' references non-existent sub-rule '{}'",
                        step.id, ref_name
                    ));
                }
            }
        }

        // Validate each sub-rule graph's internal integrity
        for (name, graph) in &self.sub_rules {
            if !graph.steps.contains_key(&graph.entry_step) {
                errors.push(format!(
                    "Sub-rule '{}' entry step '{}' not found",
                    name, graph.entry_step
                ));
            }
            for step in graph.steps.values() {
                for next_step in step.referenced_steps() {
                    if !graph.steps.contains_key(&next_step) {
                        errors.push(format!(
                            "Sub-rule '{}' step '{}' references non-existent step '{}'",
                            name, step.id, next_step
                        ));
                    }
                }
            }
        }

        // Cycle detection on sub-rule call graph
        if let Err(cycle) = self.check_sub_rule_cycles() {
            errors.push(cycle);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// DFS cycle detection on the sub-rule → sub-rule call graph.
    fn check_sub_rule_cycles(&self) -> std::result::Result<(), String> {
        use super::step::StepKind;
        use std::collections::HashSet;

        fn dfs(
            name: &str,
            sub_rules: &FastMap<String, SubRuleGraph>,
            visiting: &mut HashSet<String>,
            visited: &mut HashSet<String>,
        ) -> std::result::Result<(), String> {
            if visiting.contains(name) {
                return Err(format!(
                    "Cycle detected in sub-rule call graph at '{}'",
                    name
                ));
            }
            if visited.contains(name) {
                return Ok(());
            }
            visiting.insert(name.to_string());
            if let Some(graph) = sub_rules.get(name) {
                for step in graph.steps.values() {
                    if let StepKind::SubRule { ref_name, .. } = &step.kind {
                        dfs(ref_name, sub_rules, visiting, visited)?;
                    }
                }
            }
            visiting.remove(name);
            visited.insert(name.to_string());
            Ok(())
        }

        let mut visiting = HashSet::new();
        let mut visited = HashSet::new();
        for name in self.sub_rules.keys() {
            dfs(name, &self.sub_rules, &mut visiting, &mut visited)?;
        }
        Ok(())
    }

    /// Load from JSON string (raw, without compilation)
    ///
    /// **Note**: For production use, prefer `from_json_compiled()` which pre-compiles
    /// expression strings for better runtime performance.
    pub fn from_json(json: &str) -> std::result::Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    /// Load from YAML string (raw, without compilation)
    ///
    /// **Note**: For production use, prefer `from_yaml_compiled()` which pre-compiles
    /// expression strings for better runtime performance.
    pub fn from_yaml(yaml: &str) -> std::result::Result<Self, serde_yaml::Error> {
        serde_yaml::from_str(yaml)
    }

    /// Serialize to JSON
    pub fn to_json(&self) -> std::result::Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Serialize to YAML
    pub fn to_yaml(&self) -> std::result::Result<String, serde_yaml::Error> {
        serde_yaml::to_string(self)
    }

    /// Compile all expression strings in this ruleset to expression ASTs.
    ///
    /// This pre-parses all condition expressions for faster evaluation at runtime.
    /// **Strongly recommended** to call this after loading a ruleset from JSON/YAML
    /// to avoid repeated parsing during rule execution.
    ///
    /// # Performance Impact
    ///
    /// Without compilation: Each execution parses expression strings on every evaluation.
    /// With compilation: Expressions are parsed once and reused for all executions.
    ///
    /// # Example
    /// ```
    /// use ordo_core::prelude::*;
    ///
    /// let json = r#"{
    ///     "config": { "name": "test", "entry_step": "start" },
    ///     "steps": {
    ///         "start": {
    ///             "id": "start",
    ///             "name": "Start",
    ///             "type": "terminal",
    ///             "result": { "code": "OK" }
    ///         }
    ///     }
    /// }"#;
    ///
    /// // Recommended: use from_json_compiled() instead
    /// let ruleset = RuleSet::from_json_compiled(json).unwrap();
    /// ```
    pub fn compile(&mut self) -> Result<()> {
        for step in self.steps.values_mut() {
            step.compile()?;
        }
        for graph in self.sub_rules.values_mut() {
            for step in graph.steps.values_mut() {
                step.compile()?;
            }
        }
        Ok(())
    }

    /// Compile every expression string, collecting all errors instead of
    /// stopping at the first one.
    ///
    /// Same work as [`RuleSet::compile`], but returns `(step_id, message)`
    /// diagnostics for tooling (`ordo validate`), in step order: what fails to
    /// parse is reported and stays uncompiled, everything else is compiled.
    /// Steps inside an inline sub-rule graph report `<graph>/<step>`.
    pub fn compile_all(&mut self) -> Vec<(String, String)> {
        fn compile_steps(
            graph: Option<&str>,
            steps: &mut FastMap<String, Step>,
            errors: &mut Vec<(String, String)>,
        ) {
            let mut steps: Vec<(&String, &mut Step)> = steps.iter_mut().collect();
            steps.sort_by_key(|(id, _)| *id);
            for (id, step) in steps {
                for message in step.compile_all() {
                    errors.push((step_label(graph, id), message));
                }
            }
        }

        let mut errors = Vec::new();
        compile_steps(None, &mut self.steps, &mut errors);
        let mut graphs: Vec<(&String, &mut SubRuleGraph)> = self.sub_rules.iter_mut().collect();
        graphs.sort_by_key(|(name, _)| *name);
        for (name, graph) in graphs {
            compile_steps(Some(name), &mut graph.steps, &mut errors);
        }
        errors
    }

    /// Load from JSON string and compile expressions.
    ///
    /// **Recommended** for production use. This method automatically pre-compiles
    /// all expression strings for optimal runtime performance.
    pub fn from_json_compiled(json: &str) -> Result<Self> {
        let mut ruleset: Self = serde_json::from_str(json)
            .map_err(|e| crate::error::OrdoError::parse_error(e.to_string()))?;
        ruleset.compile()?;
        Ok(ruleset)
    }

    /// Load from YAML string and compile expressions.
    ///
    /// **Recommended** for production use. This method automatically pre-compiles
    /// all expression strings for optimal runtime performance.
    pub fn from_yaml_compiled(yaml: &str) -> Result<Self> {
        let mut ruleset: Self = serde_yaml::from_str(yaml)
            .map_err(|e| crate::error::OrdoError::parse_error(e.to_string()))?;
        ruleset.compile()?;
        Ok(ruleset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::step::{Branch, Condition, StepKind, TerminalResult};

    #[test]
    fn test_ruleset_validation() {
        let mut ruleset = RuleSet::new("test", "start");

        // Should fail: entry step doesn't exist
        assert!(ruleset.validate().is_err());

        // Add entry step
        ruleset.add_step(Step {
            id: "start".to_string(),
            name: "Start".to_string(),
            kind: StepKind::Decision {
                branches: vec![Branch {
                    condition: Condition::Always,
                    next_step: "end".to_string(),
                    actions: vec![],
                }],
                default_next: None,
            },
        });

        // Should fail: references non-existent step
        assert!(ruleset.validate().is_err());

        // Add end step
        ruleset.add_step(Step {
            id: "end".to_string(),
            name: "End".to_string(),
            kind: StepKind::Terminal {
                result: TerminalResult::default(),
            },
        });

        // Should pass now
        assert!(ruleset.validate().is_ok());
    }
}
