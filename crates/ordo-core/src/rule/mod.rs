//! Rule module
//!
//! Provides rule models and step flow execution, including:
//! - RuleSet definition
//! - Step flow model (Decision Step, Action Step, Terminal Step)
//! - Condition and branch definitions
//! - Metric sink abstraction for custom metrics

mod compiled;
mod compiled_executor;
mod compiler;
mod decision_table;
mod executor;
mod input_schema;
mod metrics;
mod model;
mod step;

pub use compiled::{
    get_enterprise_plugin,
    register_enterprise_plugin,
    CompiledAction,
    CompiledBranch,
    CompiledCondition,
    CompiledMetadata,
    CompiledOutput,
    CompiledRuleSet,
    CompiledStep,
    // Enterprise plugin system
    EnterprisePlugin,
    NoOpEnterprisePlugin,
    FIELD_MISSING_DEFAULT,
    FIELD_MISSING_LENIENT,
    FIELD_MISSING_STRICT,
};
pub use compiled_executor::CompiledRuleExecutor;
pub use compiler::RuleSetCompiler;
pub use decision_table::{Aggregate, CompiledTableRow, DecisionTable, HitPolicy, TableRule};
pub use executor::{
    BatchExecutionResult, ExecutionOptions, ExecutionResult, RuleExecutor, SingleExecutionResult,
};
pub use input_schema::{
    apply_input_schema, undeclared_fields, undefined_variables, InputField, InputFieldType,
};
pub use metrics::{LoggingMetricSink, MetricSink, MetricType, NoOpMetricSink};
pub use model::{FieldMissingBehavior, RuleSet, RuleSetConfig};
pub use step::{
    Action, ActionKind, Branch, Condition, LogLevel, Step, StepKind, SubRuleGraph, TerminalResult,
};

use std::sync::Arc;

/// Trait for resolving ruleset names to RuleSet instances.
/// Used by the executor to support CallRuleSet actions.
pub trait RuleSetResolver: Send + Sync {
    fn resolve(&self, name: &str) -> Option<Arc<RuleSet>>;
}
