//! `ordo diff` — compare local ruleset files against the platform's drafts.

use anyhow::{Context, Result};
use clap::Args;
use ordo_api_client::ApiError;
use ordo_studio_format::text::studio_to_text;
use ordo_studio_format::StudioRuleSet;

use crate::project::{studio_from_json, Project, RulesetSource};

#[derive(Args)]
pub struct DiffArgs {
    /// Ruleset name (default: every ruleset in the project)
    name: Option<String>,
}

pub async fn run(args: DiffArgs, json: bool) -> Result<()> {
    let project = Project::discover(None)?;
    let linked = crate::api::linked(&project)?;
    let names = match &args.name {
        Some(n) => vec![crate::project::ruleset_name(n)],
        None => project.ruleset_names()?,
    };

    let mut rows = Vec::new();
    for name in &names {
        let source = project.read_ruleset(name)?;
        let local = source.to_studio(name)?;
        let server = match linked
            .client
            .get_ruleset(&linked.org_id, &linked.project_id, name)
            .await
        {
            Ok(r) => Some(
                studio_from_json(name, r.draft)
                    .with_context(|| format!("parsing the server draft for '{name}'"))?,
            ),
            Err(ApiError::Http { status: 404, .. }) => None,
            Err(e) => return Err(anyhow::anyhow!("{e}")),
        };
        let status = match &server {
            None => "local-only",
            Some(s) if same(&source, &local, s)? => "in-sync",
            Some(_) => "differs",
        };
        rows.push((name.clone(), status));
    }

    if json {
        let out: Vec<_> = rows
            .iter()
            .map(|(n, s)| serde_json::json!({ "ruleset": n, "status": s }))
            .collect();
        crate::output::emit_json(&serde_json::json!({ "rulesets": out }))?;
    } else {
        for (name, status) in &rows {
            println!("{status:<11} {name}");
        }
    }
    Ok(())
}

/// Whether the local file says the same as the draft. A `.ordo` file is compared
/// as text: it holds no canvas positions, so these do not count as a difference.
fn same(source: &RulesetSource, local: &StudioRuleSet, draft: &StudioRuleSet) -> Result<bool> {
    match source {
        RulesetSource::Json(_) => Ok(serde_json::to_value(local)? == serde_json::to_value(draft)?),
        RulesetSource::Text(_) => {
            let text = |ruleset| studio_to_text(ruleset).ok().map(|t| t.text);
            let local = text(local);
            Ok(local.is_some() && local == text(draft))
        }
    }
}
