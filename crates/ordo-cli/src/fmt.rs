//! `ordo fmt` — canonically format ruleset files: JSON (studio format, also
//! normalizing any engine-format file to studio on the way) and `.ordo` text,
//! whose comments are kept.

use anyhow::{Context, Result};
use clap::Args;

use crate::project::{parse_studio, read_ruleset_file, Project, RulesetSource};

#[derive(Args)]
pub struct FmtArgs {
    /// Ruleset name to format (default: every ruleset in the project)
    name: Option<String>,

    /// Report which files would change without writing them
    #[arg(long)]
    check: bool,
}

pub fn run(args: FmtArgs, json: bool) -> Result<()> {
    let project = Project::discover(None)?;
    let names = match args.name {
        Some(n) => vec![crate::project::ruleset_name(&n)],
        None => project.ruleset_names()?,
    };

    let mut changed = Vec::new();
    for name in &names {
        let path = project.ruleset_path(name)?;
        let (before, after) = match read_ruleset_file(&path, &project.relative(&path))? {
            RulesetSource::Text(text) => (text.source, text.document.to_string()),
            RulesetSource::Json(before) => {
                let studio = parse_studio(name, &before)?;
                let after = format!("{}\n", serde_json::to_string_pretty(&studio)?);
                (before, after)
            }
        };
        if before != after {
            changed.push(name.clone());
            if !args.check {
                std::fs::write(&path, &after)
                    .with_context(|| format!("failed to write {}", path.display()))?;
            }
        }
    }

    if json {
        crate::output::emit_json(&serde_json::json!({ "changed": changed, "check": args.check }))?;
    } else if changed.is_empty() {
        println!("All rulesets already formatted.");
    } else {
        let verb = if args.check {
            "would reformat"
        } else {
            "formatted"
        };
        for name in &changed {
            println!("{verb} {name}");
        }
    }

    if args.check && !changed.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}
