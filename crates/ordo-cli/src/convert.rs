//! `ordo convert` — rewrite a ruleset between JSON and the Ordo rule language.
//!
//! Prints the result unless told where to put it. Nothing is overwritten, and
//! the original is only removed with `--replace`.

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use ordo_core::prelude::RuleSet;
use ordo_studio_format::text::{dropped_data, first_difference, studio_to_text};
use ordo_studio_format::{engine_to_studio, StudioRuleSet};
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::project::{read_ruleset_file, ruleset_name, Project, RulesetSource};
use crate::rule_text::{comments, has_ordo_extension};

#[derive(Args)]
pub struct ConvertArgs {
    /// Ruleset name, or a .json or .ordo file (default: every ruleset in the
    /// project, with --to and --replace)
    ruleset: Option<String>,

    /// Format to convert to (default: the other one)
    #[arg(long, value_enum)]
    to: Option<Format>,

    /// Write to this file instead of printing
    #[arg(short, long, value_name = "FILE", conflicts_with = "replace")]
    output: Option<PathBuf>,

    /// Write the new file next to the original and delete the original
    #[arg(long)]
    replace: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Ordo,
    Json,
}

impl Format {
    fn of(path: &Path) -> Self {
        match has_ordo_extension(path) {
            true => Format::Ordo,
            false => Format::Json,
        }
    }

    fn other(self) -> Self {
        match self {
            Format::Ordo => Format::Json,
            Format::Json => Format::Ordo,
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Format::Ordo => "ordo",
            Format::Json => "json",
        }
    }
}

/// A converted ruleset.
struct Converted {
    text: String,
    /// What the new format does not hold, in sentences
    lost: Vec<String>,
}

pub fn run(args: ConvertArgs, json: bool) -> Result<()> {
    let Some(ruleset) = &args.ruleset else {
        return convert_all(&args, json);
    };
    let as_file = Path::new(ruleset);
    let project = match as_file.extension().is_some() && as_file.is_file() {
        true => None,
        false => Some(Project::discover(None)?),
    };
    let path = match &project {
        Some(project) => project.ruleset_path(&ruleset_name(ruleset))?,
        None => as_file.to_path_buf(),
    };
    let label = |path: &Path| match &project {
        Some(project) => project.relative(path),
        None => path.display().to_string(),
    };
    let to = args.to.unwrap_or(Format::of(&path).other());
    if to == Format::of(&path) {
        anyhow::bail!("{} is already in that format", label(&path));
    }
    let converted = convert(&path, &label(&path))?;

    let target = match (&args.output, args.replace) {
        (Some(output), _) => Some(output.clone()),
        (None, true) => Some(path.with_extension(to.extension())),
        (None, false) => None,
    };
    if let Some(target) = &target {
        write_new(target, &converted.text)?;
    }
    if args.replace {
        std::fs::remove_file(&path)
            .with_context(|| format!("failed to delete {}", path.display()))?;
    }

    if json {
        return crate::output::emit_json(&serde_json::json!({
            "from": label(&path),
            "to": target.as_deref().map(label),
            "replaced": args.replace,
            "not_kept": converted.lost,
            "content": target.is_none().then_some(&converted.text),
        }));
    }
    match &target {
        None => print!("{}", converted.text),
        Some(target) => {
            println!("wrote {}", label(target));
            if args.replace {
                println!("deleted {}", label(&path));
            }
        }
    }
    for lost in &converted.lost {
        eprintln!("note: {lost}");
    }
    Ok(())
}

/// Convert every ruleset of the project that is not in the format yet.
fn convert_all(args: &ConvertArgs, json: bool) -> Result<()> {
    let (Some(to), true) = (args.to, args.replace) else {
        anyhow::bail!(
            "name a ruleset, or convert every ruleset of the project with `--to ordo --replace`"
        );
    };
    let project = Project::discover(None)?;
    // Convert all of them before the first file is touched.
    let mut converted = Vec::new();
    for name in project.ruleset_names()? {
        let path = project.ruleset_path(&name)?;
        if Format::of(&path) != to {
            converted.push((convert(&path, &project.relative(&path))?, path));
        }
    }
    let mut files = Vec::new();
    for (converted, path) in &converted {
        let target = path.with_extension(to.extension());
        write_new(&target, &converted.text)?;
        std::fs::remove_file(path)
            .with_context(|| format!("failed to delete {}", path.display()))?;
        let (from, target) = (project.relative(path), project.relative(&target));
        if !json {
            println!("{from} → {target}");
            for lost in &converted.lost {
                eprintln!("  note: {lost}");
            }
        }
        files.push(serde_json::json!({ "from": from, "to": target, "not_kept": converted.lost }));
    }
    if json {
        return crate::output::emit_json(&serde_json::json!({ "converted": files }));
    }
    if files.is_empty() {
        println!("Every ruleset is already in that format.");
    }
    Ok(())
}

/// `label` names the file in messages.
fn convert(path: &Path, label: &str) -> Result<Converted> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    match read_ruleset_file(path, label)? {
        RulesetSource::Text(text) => {
            let studio = text.to_studio()?;
            let count = text.document.comments();
            let lost = (count > 0).then(|| {
                format!(
                    "{} in {label} cannot be kept: JSON has no place for them",
                    comments(count)
                )
            });
            Ok(Converted {
                text: format!("{}\n", serde_json::to_string_pretty(&studio)?),
                lost: lost.into_iter().collect(),
            })
        }
        RulesetSource::Json(source) => {
            let raw: Value = serde_json::from_str(&source)
                .with_context(|| format!("invalid JSON in {label}"))?;
            json_to_text(&name, raw).with_context(|| format!("cannot convert {label}"))
        }
    }
}

fn json_to_text(name: &str, raw: Value) -> Result<Converted> {
    let is_engine_format = raw.get("steps").is_some_and(Value::is_object);
    let (studio, raw): (StudioRuleSet, Value) = if is_engine_format {
        let engine: RuleSet = serde_json::from_value(raw)
            .with_context(|| format!("invalid engine-format ruleset '{name}'"))?;
        let studio = engine_to_studio(&engine);
        // The engine format can do a few things Studio has no step for.
        if let Some(place) = first_difference(&engine, &RuleSet::try_from(studio.clone())?) {
            anyhow::bail!(
                "`{place}` uses a feature that only the engine's JSON format has, \
                 such as `call_rule_set` or `field_missing`"
            );
        }
        let raw = serde_json::to_value(&studio)?;
        (studio, raw)
    } else {
        let studio = serde_json::from_value(raw.clone())
            .with_context(|| format!("invalid studio-format ruleset '{name}'"))?;
        (studio, raw)
    };
    let written =
        studio_to_text(&studio).map_err(|reasons| anyhow::anyhow!("{}", reasons.join("\n")))?;
    let back = crate::rule_text::RuleText::parse(name, written.text.clone())?.to_studio()?;
    let mut lost = written.notes;
    let dropped = dropped_data(&raw, &back);
    if !dropped.is_empty() {
        lost.push(format!("not kept in .ordo text: {}", dropped.join(", ")));
    }
    Ok(Converted {
        text: written.text,
        lost,
    })
}

/// Write a file that must not exist yet.
fn write_new(path: &Path, content: &str) -> Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => anyhow::anyhow!(
                "{} already exists. Nothing was changed: delete or move it first",
                path.display()
            ),
            _ => anyhow::anyhow!("failed to write {}: {e}", path.display()),
        })?;
    file.write_all(content.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))
}
