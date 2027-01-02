//! `ordo validate` — compile a ruleset offline and report structured errors.
//!
//! Runs the same pipeline the platform's `convert` endpoint does: studio→engine
//! conversion (per-step error attribution), concept materialization, graph
//! validation, and expression compilation.

use anyhow::Result;
use clap::Args;
use ordo_core::prelude::RuleSet;
use ordo_studio_format::{materialize_concepts, ConvertError, StudioRuleSet};
use serde::Serialize;
use std::path::Path;

use crate::project::{Project, RulesetSource};
use crate::rule_text::TextErrors;

#[derive(Args)]
pub struct ValidateArgs {
    /// Ruleset name to validate (default: every ruleset in the project)
    name: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct RulesetReport {
    pub ruleset: String,
    pub ok: bool,
    pub errors: Vec<ValidationError>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ValidationError>,
}

#[derive(Serialize, Default)]
pub(crate) struct ValidationError {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    pub message: String,
    /// Place in a `.ordo` file: of the problem, or else of its step
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    /// The message with the line of the file it is about
    #[serde(skip)]
    pub excerpt: Option<String>,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(excerpt) = &self.excerpt {
            return f.write_str(excerpt);
        }
        match (&self.step_id, self.line) {
            (Some(step), Some(line)) => write!(f, "[{step}] {} (line {line})", self.message),
            (Some(step), None) => write!(f, "[{step}] {}", self.message),
            (None, _) => f.write_str(&self.message),
        }
    }
}

impl ValidationError {
    /// An error that stopped a file from loading; one for each place in a
    /// `.ordo` file that is wrong.
    fn from_load(error: &anyhow::Error) -> Vec<Self> {
        let Some(errors) = error.downcast_ref::<TextErrors>() else {
            return vec![Self {
                // `{:#}` includes the cause chain (e.g. the serde detail of
                // *why* the file is malformed), not just the outer context.
                message: format!("{error:#}"),
                ..Self::default()
            }];
        };
        let diagnostics = errors.diagnostics.iter();
        diagnostics
            .map(|d| Self {
                message: d.message.clone(),
                line: Some(d.line),
                column: Some(d.column),
                excerpt: Some(d.render(&errors.file, &errors.source)),
                ..Self::default()
            })
            .collect()
    }
}

pub fn run(args: ValidateArgs, json: bool) -> Result<()> {
    let project = Project::discover(None)?;
    let validating_whole_project = args.name.is_none();
    let names = match args.name {
        Some(n) => vec![crate::project::ruleset_name(&n)],
        None => project.ruleset_names()?,
    };
    let concepts = project.load_concepts()?;

    let mut reports = Vec::with_capacity(names.len() + 2);
    for name in &names {
        reports.push(validate_one(&project, name, &concepts));
    }
    // Catalog-level (not per-ruleset), but a bad data_type/null_policy here
    // would otherwise only surface as a 4xx from `ordo push` — same class of
    // problem `validate_one` already catches for rulesets, extended to the
    // two files it never touched. Only when validating the whole project —
    // `ordo validate <one-ruleset>` shouldn't also report on unrelated files.
    if validating_whole_project {
        if let Some(report) = validate_catalog_file(&project.facts_path(), "facts.json", |v| {
            crate::catalog::validate_facts(v)
        })? {
            reports.push(report);
        }
        if let Some(report) =
            validate_catalog_file(&project.concepts_path(), "concepts.json", |v| {
                crate::catalog::validate_concepts(v)
            })?
        {
            reports.push(report);
        }
    }

    let all_ok = reports.iter().all(|r| r.ok);

    if json {
        crate::output::emit_json(&serde_json::json!({ "ok": all_ok, "rulesets": reports }))?;
    } else {
        for r in &reports {
            if r.ok {
                println!("✓ {}", r.ruleset);
            } else {
                println!("✗ {}", r.ruleset);
                for e in &r.errors {
                    println!("    {}", e.to_string().replace('\n', "\n    "));
                }
            }
            for w in &r.warnings {
                match &w.step_id {
                    Some(_) => println!("    warning {w}"),
                    None => println!("    warning: {w}"),
                }
            }
        }
        if names.is_empty() {
            println!("(no rulesets found)");
        }
    }

    if !all_ok {
        std::process::exit(1);
    }
    Ok(())
}

pub(crate) fn validate_one(
    project: &Project,
    name: &str,
    concepts: &[ordo_studio_format::ConceptDefinition],
) -> RulesetReport {
    let loaded = project.read_ruleset(name).and_then(|source| {
        let studio = match &source {
            RulesetSource::Json(_) => source.to_studio(name)?,
            RulesetSource::Text(text) => text.to_runnable()?,
        };
        Ok((source, studio))
    });
    match loaded {
        Ok((source, studio)) => {
            let mut report = validate_studio(name, studio, concepts);
            if let RulesetSource::Text(text) = source {
                for error in report.errors.iter_mut().chain(&mut report.warnings) {
                    let step = error.step_id.as_deref();
                    error.line = step.and_then(|step| text.document.step_line(step));
                }
            }
            report
        }
        Err(e) => RulesetReport {
            ruleset: name.to_string(),
            warnings: Vec::new(),
            ok: false,
            errors: ValidationError::from_load(&e),
        },
    }
}

fn validate_studio(
    name: &str,
    studio: StudioRuleSet,
    concepts: &[ordo_studio_format::ConceptDefinition],
) -> RulesetReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    // studio → engine (per-step attribution on failure)
    let mut engine: RuleSet = match RuleSet::try_from(studio) {
        Ok(e) => e,
        Err(ConvertError::Expr(step_id, msg)) => {
            errors.push(ValidationError {
                step_id: Some(step_id),
                message: msg,
                ..Default::default()
            });
            return RulesetReport {
                ruleset: name.to_string(),
                warnings: Vec::new(),
                ok: false,
                errors,
            };
        }
        Err(e) => {
            errors.push(ValidationError {
                step_id: None,
                message: e.to_string(),
                ..Default::default()
            });
            return RulesetReport {
                ruleset: name.to_string(),
                warnings: Vec::new(),
                ok: false,
                errors,
            };
        }
    };

    // materialize concepts
    if let Err(e) = materialize_concepts(&mut engine, concepts) {
        errors.push(ValidationError {
            step_id: None,
            message: e.to_string(),
            ..Default::default()
        });
        return RulesetReport {
            ruleset: name.to_string(),
            warnings: Vec::new(),
            ok: false,
            errors,
        };
    }

    // compile every expression (surfaces parse errors), collecting every error
    // with its step id instead of stopping at the first one
    for (step_id, message) in engine.compile_all() {
        errors.push(ValidationError {
            step_id: Some(step_id),
            message,
            ..Default::default()
        });
    }

    // a field outside the declared input schema is a typo that would
    // quietly never match at run time (conditions that failed to parse are
    // skipped: they were already reported above)
    for (step_id, path) in ordo_core::rule::undeclared_fields(&engine) {
        errors.push(ValidationError {
            step_id: Some(step_id),
            message: format!("`{path}` is not in the input schema"),
            ..Default::default()
        });
    }

    // a `$name` nothing assigns is almost always a typo: a condition does not
    // fail on it at run time, it quietly does not match
    for (step_id, var) in ordo_core::rule::undefined_variables(&engine) {
        let scope = if engine.steps.contains_key(&step_id) {
            "any step"
        } else {
            // a sub-rule sees its bindings and its own variables only
            "any step of this sub-rule"
        };
        errors.push(ValidationError {
            step_id: Some(step_id),
            message: format!("`{var}` is not defined by {scope}"),
            ..Default::default()
        });
    }

    // graph validation (missing/dangling steps, sub-rule cycles)
    if let Err(graph_errors) = engine.validate() {
        for msg in graph_errors {
            errors.push(ValidationError {
                step_id: None,
                message: msg,
                ..Default::default()
            });
        }
    }

    // test inputs rarely reach the input no row matches: warn, or fail when
    // the ruleset opts in with `requireDefault`
    for step_id in engine.tables_without_default() {
        let item = ValidationError {
            step_id: Some(step_id),
            message: "decision table has no `default` row: an input that matches no row fails at run time".to_string(),
            ..Default::default()
        };
        if engine.config.require_default {
            errors.push(item);
        } else {
            warnings.push(item);
        }
    }

    RulesetReport {
        ruleset: name.to_string(),
        ok: errors.is_empty(),
        errors,
        warnings,
    }
}

/// Validate a catalog file (`facts.json` / `concepts.json`) with `validator`,
/// wrapped as a `RulesetReport` under `label` — reuses the exact same
/// report/print/JSON shape as a ruleset, since the CLI output already prints
/// `✓/✗ <name>` generically. `None` when the file doesn't exist (consistent
/// with `ordo push`'s "an absent catalog file is skipped, not an error"). A
/// read/parse failure becomes a failed report rather than aborting the whole
/// `ordo validate` run, matching how `validate_one` handles an unreadable
/// ruleset.
fn validate_catalog_file(
    path: &Path,
    label: &str,
    validator: impl Fn(&[serde_json::Value]) -> Vec<String>,
) -> Result<Option<RulesetReport>> {
    let values = match crate::project::read_json_array(path) {
        Ok(None) => return Ok(None),
        Ok(Some(v)) => v,
        Err(e) => {
            return Ok(Some(RulesetReport {
                ruleset: label.to_string(),
                warnings: Vec::new(),
                ok: false,
                errors: vec![ValidationError {
                    step_id: None,
                    message: format!("{e:#}"),
                    ..Default::default()
                }],
            }))
        }
    };
    let errors = validator(&values)
        .into_iter()
        .map(|message| ValidationError {
            step_id: None,
            message,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    Ok(Some(RulesetReport {
        ruleset: label.to_string(),
        warnings: Vec::new(),
        ok: errors.is_empty(),
        errors,
    }))
}
