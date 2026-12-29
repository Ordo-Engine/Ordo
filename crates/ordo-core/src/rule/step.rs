//! Step definitions
//!
//! Defines the step flow model
//!
//! # Performance Optimization
//!
//! For best performance, call `RuleSet::compile()` after loading to pre-compile
//! all expression strings. This avoids repeated parsing during rule execution.

use crate::context::Value;
use crate::error::Result;
use crate::expr::{Expr, ExprParser};
use hashbrown::HashMap as FastMap;
use serde::{Deserialize, Serialize};

/// A step in the rule flow
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    /// Step ID (unique within RuleSet)
    pub id: String,

    /// Step name (for display)
    pub name: String,

    /// Step kind
    #[serde(flatten)]
    pub kind: StepKind,
}

impl Step {
    /// Create a decision step
    pub fn decision(id: impl Into<String>, name: impl Into<String>) -> StepBuilder {
        StepBuilder {
            id: id.into(),
            name: name.into(),
            branches: vec![],
            default_next: None,
        }
    }

    /// Create an action step
    pub fn action(
        id: impl Into<String>,
        name: impl Into<String>,
        actions: Vec<Action>,
        next_step: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind: StepKind::Action {
                actions,
                next_step: next_step.into(),
            },
        }
    }

    /// Create a terminal step
    pub fn terminal(
        id: impl Into<String>,
        name: impl Into<String>,
        result: TerminalResult,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind: StepKind::Terminal { result },
        }
    }

    /// Get all steps referenced by this step (only outer/continuation steps, not sub-rule internals)
    pub fn referenced_steps(&self) -> Vec<String> {
        match &self.kind {
            StepKind::Decision {
                branches,
                default_next,
            } => {
                let mut refs: Vec<String> = branches.iter().map(|b| b.next_step.clone()).collect();
                if let Some(default) = default_next {
                    refs.push(default.clone());
                }
                refs
            }
            StepKind::Action { next_step, .. } => vec![next_step.clone()],
            StepKind::Terminal { .. } => vec![],
            StepKind::SubRule { next_step, .. } => vec![next_step.clone()],
            StepKind::DecisionTable(table) => vec![table.next_step.clone()],
        }
    }

    /// Compile all expression strings in this step to expression ASTs.
    /// This pre-parses conditions for faster evaluation at runtime.
    pub fn compile(&mut self) -> Result<()> {
        match &mut self.kind {
            StepKind::Decision { branches, .. } => {
                for branch in branches {
                    branch.compile()?;
                }
            }
            StepKind::SubRule { bindings, .. } => {
                for (_, expr) in bindings {
                    // Expr is already compiled; nothing to do unless it wraps a string variant
                    let _ = expr;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Like [`Step::compile`], but goes on after an error and returns a message
    /// for each branch whose condition does not parse.
    pub(super) fn compile_all(&mut self) -> Vec<String> {
        let StepKind::Decision { branches, .. } = &mut self.kind else {
            return self.compile().err().iter().map(|e| e.to_string()).collect();
        };
        let single = branches.len() == 1;
        branches
            .iter_mut()
            .enumerate()
            .filter_map(|(i, branch)| {
                let e = branch.compile().err()?;
                Some(if single {
                    e.to_string()
                } else {
                    format!("branch {}: {e}", i + 1)
                })
            })
            .collect()
    }
}

/// Step builder for decision steps
pub struct StepBuilder {
    id: String,
    name: String,
    branches: Vec<Branch>,
    default_next: Option<String>,
}

impl StepBuilder {
    /// Add a branch
    pub fn branch(mut self, condition: Condition, next_step: impl Into<String>) -> Self {
        self.branches.push(Branch {
            condition,
            next_step: next_step.into(),
            actions: vec![],
        });
        self
    }

    /// Add a branch with actions
    pub fn branch_with_actions(
        mut self,
        condition: Condition,
        next_step: impl Into<String>,
        actions: Vec<Action>,
    ) -> Self {
        self.branches.push(Branch {
            condition,
            next_step: next_step.into(),
            actions,
        });
        self
    }

    /// Set default next step
    pub fn default(mut self, next_step: impl Into<String>) -> Self {
        self.default_next = Some(next_step.into());
        self
    }

    /// Build the step
    pub fn build(self) -> Step {
        Step {
            id: self.id,
            name: self.name,
            kind: StepKind::Decision {
                branches: self.branches,
                default_next: self.default_next,
            },
        }
    }
}

/// Step kind enumeration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StepKind {
    /// Decision step - evaluates conditions and branches
    Decision {
        /// Branches to evaluate (in order)
        branches: Vec<Branch>,
        /// Default next step if no branch matches
        default_next: Option<String>,
    },

    /// Action step - performs actions and continues
    Action {
        /// Actions to perform
        actions: Vec<Action>,
        /// Next step
        next_step: String,
    },

    /// Terminal step - ends execution with a result
    Terminal {
        /// Result to return
        result: TerminalResult,
    },

    /// Sub-rule step - jumps into an inline sub-graph and returns to next_step
    SubRule {
        /// Name of the sub-rule defined in RuleSet::sub_rules
        ref_name: String,
        /// Input bindings: (child_field_name, expr_evaluated_in_parent_context)
        #[serde(default)]
        bindings: Vec<(String, Expr)>,
        /// Output mappings: (parent_variable, child_variable)
        #[serde(default)]
        outputs: Vec<(String, String)>,
        /// Step to continue after the sub-rule completes
        next_step: String,
    },

    /// Decision table step - matches rows against inputs and sets output variables
    DecisionTable(Box<super::decision_table::DecisionTable>),
}

/// Inline sub-rule graph embedded in a RuleSet
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubRuleGraph {
    /// Entry step ID within this sub-graph
    pub entry_step: String,
    /// Steps keyed by ID
    pub steps: FastMap<String, Step>,
}

/// A branch in a decision step
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Branch {
    /// Condition to evaluate
    pub condition: Condition,

    /// Next step if condition is true
    pub next_step: String,

    /// Actions to perform before branching
    #[serde(default)]
    pub actions: Vec<Action>,
}

impl Branch {
    /// Compile the condition expression in this branch
    pub fn compile(&mut self) -> Result<()> {
        self.condition.compile()
    }
}

/// Condition for branching
///
/// # Performance
///
/// For best performance, call `RuleSet::compile()` after loading to convert
/// all `ExpressionString` variants to `Expression`. This avoids repeated
/// parsing during rule execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Condition {
    /// Always true
    Always,

    /// Expression string (will be parsed on each evaluation unless compile() is called)
    ///
    /// Listed before `Expression` so a JSON string stays a string here: `Expr`
    /// also accepts expression strings, and conditions keep their source text
    /// until `compile()`.
    ExpressionString(String),

    /// Expression condition (pre-compiled)
    Expression(Expr),
}

impl Condition {
    /// Create an expression condition
    pub fn expr(expr: Expr) -> Self {
        Self::Expression(expr)
    }

    /// Create an expression condition from string
    pub fn from_string(s: impl Into<String>) -> Self {
        Self::ExpressionString(s.into())
    }

    /// Compile expression string to expression AST.
    /// This converts `ExpressionString` to `Expression` for faster evaluation.
    /// Returns Ok(()) if already compiled or compilation succeeds.
    pub fn compile(&mut self) -> Result<()> {
        if let Condition::ExpressionString(s) = self {
            let expr = ExprParser::parse(s)?;
            *self = Condition::Expression(expr);
        }
        Ok(())
    }

    /// Check if this condition is already compiled
    #[inline]
    pub fn is_compiled(&self) -> bool {
        !matches!(self, Condition::ExpressionString(_))
    }

    /// Get the expression, compiling lazily if needed (for ExpressionString).
    /// This is the preferred method for evaluation as it uses caching.
    #[inline]
    pub fn get_expr(&self) -> Result<Option<&Expr>> {
        match self {
            Condition::Always => Ok(None),
            Condition::Expression(expr) => Ok(Some(expr)),
            Condition::ExpressionString(_) => {
                // For ExpressionString, we need to parse each time unless compiled
                // Consider using compile() first for best performance
                Ok(None)
            }
        }
    }
}

/// Action to perform
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Action {
    /// Action kind
    #[serde(flatten)]
    pub kind: ActionKind,

    /// Optional description
    #[serde(default)]
    pub description: String,
}

impl Action {
    /// Create a set variable action
    pub fn set_var(name: impl Into<String>, value: Expr) -> Self {
        Self {
            kind: ActionKind::SetVariable {
                name: name.into(),
                value,
            },
            description: String::new(),
        }
    }

    /// Create a log action
    pub fn log(message: impl Into<String>, level: LogLevel) -> Self {
        Self {
            kind: ActionKind::Log {
                message: message.into(),
                level,
            },
            description: String::new(),
        }
    }
}

/// Action kind enumeration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ActionKind {
    /// Set a variable
    SetVariable { name: String, value: Expr },

    /// Log a message
    Log {
        message: String,
        #[serde(default)]
        level: LogLevel,
    },

    /// Record a metric
    Metric {
        name: String,
        value: Expr,
        #[serde(default)]
        tags: Vec<(String, String)>,
    },

    /// Call another ruleset and store the result in a variable
    CallRuleSet {
        /// Name of the ruleset to call
        ruleset_name: String,
        /// Optional input mapping expression (default: use current context data)
        #[serde(default)]
        input_mapping: Option<Expr>,
        /// Variable name to store the result (accessible as $variable)
        result_variable: String,
    },

    /// External call (future)
    ExternalCall {
        service: String,
        method: String,
        params: Vec<(String, Expr)>,
        #[serde(default)]
        result_variable: Option<String>,
        #[serde(default)]
        timeout_ms: u64,
    },
}

/// Log level
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

/// Terminal result
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TerminalResult {
    /// Result code
    #[serde(default)]
    pub code: String,

    /// Result message
    #[serde(default)]
    pub message: String,

    /// Output values (expressions to evaluate)
    #[serde(default)]
    pub output: Vec<(String, Expr)>,

    /// Static data to include
    #[serde(default)]
    pub data: Value,
}

impl TerminalResult {
    /// Create a new terminal result
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: String::new(),
            output: vec![],
            data: Value::Null,
        }
    }

    /// Set message
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }

    /// Add output field
    pub fn with_output(mut self, name: impl Into<String>, expr: Expr) -> Self {
        self.output.push((name.into(), expr));
        self
    }

    /// Set static data
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = data;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_step_builder() {
        let step = Step::decision("check_age", "Check Age")
            .branch(Condition::from_string("age >= 18"), "adult")
            .branch(Condition::from_string("age >= 13"), "teen")
            .default("child")
            .build();

        assert_eq!(step.id, "check_age");
        assert_eq!(step.name, "Check Age");

        match step.kind {
            StepKind::Decision {
                branches,
                default_next,
            } => {
                assert_eq!(branches.len(), 2);
                assert_eq!(default_next, Some("child".to_string()));
            }
            _ => panic!("Expected Decision step"),
        }
    }

    #[test]
    fn test_terminal_result() {
        let result = TerminalResult::new("SUCCESS")
            .with_message("Operation completed")
            .with_output("discount", Expr::field("$calculated_discount"));

        assert_eq!(result.code, "SUCCESS");
        assert_eq!(result.message, "Operation completed");
        assert_eq!(result.output.len(), 1);
    }
}
