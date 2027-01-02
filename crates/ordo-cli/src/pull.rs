//! `ordo pull` — fetch rulesets + catalog from the platform into local files.

use anyhow::Result;
use clap::Args;
use ordo_studio_format::text::{studio_to_text, Document};
use serde_json::Value;

use crate::project::{studio_from_json, Project};
use crate::rule_text::{comments, has_ordo_extension};

#[derive(Args)]
pub struct PullArgs {}

pub async fn run(_args: PullArgs, json: bool) -> Result<()> {
    let project = Project::discover(None)?;
    let linked = crate::api::linked(&project)?;

    std::fs::create_dir_all(project.rulesets_dir())?;
    let metas = linked
        .client
        .list_rulesets(&linked.org_id, &linked.project_id)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    std::fs::create_dir_all(project.tests_dir())?;
    let mut pulled = Vec::new();
    let mut test_files = 0usize;
    for meta in &metas {
        let rs = linked
            .client
            .get_ruleset(&linked.org_id, &linked.project_id, &meta.name)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        pulled.push(save_draft(&project, &meta.name, rs.draft)?);

        // Test cases for this ruleset → tests/<name>.json (written when present).
        let tests = linked
            .client
            .list_tests(&linked.project_id, &meta.name)
            .await
            .map_err(|e| anyhow::anyhow!("failed to fetch tests for '{}': {e}", meta.name))?;
        if !tests.is_empty() {
            std::fs::write(
                project.tests_path(&meta.name),
                format!("{}\n", serde_json::to_string_pretty(&tests)?),
            )?;
            test_files += 1;
        }
    }

    // Decision contracts → contracts/<ruleset>.json
    let contracts = linked
        .client
        .list_contracts(&linked.project_id)
        .await
        .map_err(|e| anyhow::anyhow!("failed to fetch contracts: {e}"))?;
    if !contracts.is_empty() {
        std::fs::create_dir_all(project.root.join("contracts"))?;
        for c in &contracts {
            if let Some(name) = c.get("ruleset_name").and_then(|v| v.as_str()) {
                std::fs::write(
                    project.root.join("contracts").join(format!("{name}.json")),
                    format!("{}\n", serde_json::to_string_pretty(c)?),
                )?;
            }
        }
    }

    // catalog — written verbatim as facts.json / concepts.json.
    // Propagate on error rather than overwriting the local catalog with `[]`.
    let facts = linked
        .client
        .list_facts(&linked.project_id)
        .await
        .map_err(|e| anyhow::anyhow!("failed to fetch facts: {e}"))?;
    std::fs::write(
        project.facts_path(),
        format!("{}\n", serde_json::to_string_pretty(&facts)?),
    )?;
    let concepts = linked
        .client
        .list_concepts(&linked.project_id)
        .await
        .map_err(|e| anyhow::anyhow!("failed to fetch concepts: {e}"))?;
    std::fs::write(
        project.concepts_path(),
        format!("{}\n", serde_json::to_string_pretty(&concepts)?),
    )?;

    if json {
        crate::output::emit_json(&serde_json::json!({
            "rulesets": pulled.iter().map(|r| &r.name).collect::<Vec<_>>(), "facts": facts.len(), "concepts": concepts.len(),
            "test_files": test_files, "contracts": contracts.len(),
            "notes": pulled.iter().flat_map(|r| &r.notes).collect::<Vec<_>>(),
        }))?;
    } else {
        println!(
            "Pulled {} ruleset(s), {} fact(s), {} concept(s), {} test file(s), {} contract(s)",
            pulled.len(),
            facts.len(),
            concepts.len(),
            test_files,
            contracts.len()
        );
        for ruleset in &pulled {
            println!("  {}", ruleset.file);
            for note in &ruleset.notes {
                println!("    note: {note}");
            }
        }
    }
    Ok(())
}

struct Pulled {
    name: String,
    file: String,
    notes: Vec<String>,
}

/// Write a draft in the format the local ruleset has: `.ordo` stays `.ordo`.
fn save_draft(project: &Project, name: &str, draft: Value) -> Result<Pulled> {
    let path = project
        .find_ruleset(name)?
        .unwrap_or_else(|| project.json_path(name));
    let file = project.relative(&path);
    let mut notes = Vec::new();
    if !has_ordo_extension(&path) {
        std::fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&draft)?),
        )?;
    } else {
        let studio = studio_from_json(name, draft)?;
        let new = studio_to_text(&studio).map_err(|reasons| {
            anyhow::anyhow!(
                "the draft of '{name}' cannot be written as {file}:\n{}\n\
                 To pull it as JSON, run `ordo convert {name} --to json --replace` first",
                reasons.join("\n")
            )
        })?;
        let old = std::fs::read_to_string(&path)?;
        let document = Document::parse(&old).ok();
        let same = document
            .as_ref()
            .and_then(|d| studio_to_text(&d.to_studio().ok()?).ok())
            .is_some_and(|old| old.text == new.text);
        // An unchanged ruleset keeps its comments.
        if !same {
            std::fs::write(&path, &new.text)?;
            notes = new.notes;
            match document.map(|d| d.comments()) {
                Some(0) => {}
                Some(count) => notes.push(format!(
                    "the new version has no comments: {} of the old file are gone \
                     (see `git diff`)",
                    comments(count)
                )),
                None => notes
                    .push("the old file had errors and was replaced (see `git diff`)".to_string()),
            }
        }
    }
    Ok(Pulled {
        name: name.to_string(),
        file,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# ours\nruleset \"r\" {\n  start = a\n}\nresult a { code = \"A\"\n}\n";

    fn project(tag: &str, file: &str, content: &str) -> Project {
        let root = std::env::temp_dir().join(format!("ordo-pull-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("rulesets")).unwrap();
        std::fs::write(root.join("ordo.yaml"), "project: t\n").unwrap();
        std::fs::write(root.join("rulesets").join(file), content).unwrap();
        Project::discover(Some(&root)).unwrap()
    }

    fn draft(code: &str) -> Value {
        serde_json::json!({
            "config": { "name": "r" }, "startStepId": "a",
            "steps": [{ "id": "a", "name": "a", "type": "terminal", "code": code,
                        "position": { "x": 1, "y": 2 } }]
        })
    }

    #[test]
    fn a_text_ruleset_is_only_rewritten_when_the_draft_changed() {
        let project = project("text", "r.ordo", TEXT);
        let path = project.ordo_path("r");

        let pulled = save_draft(&project, "r", draft("A")).unwrap();
        assert_eq!(pulled.file, "rulesets/r.ordo");
        assert!(pulled.notes.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), TEXT);

        let pulled = save_draft(&project, "r", draft("B")).unwrap();
        assert!(
            pulled.notes[0].contains("1 comment of the old file"),
            "{:?}",
            pulled.notes
        );
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("code = \"B\""));
        assert!(!project.json_path("r").exists());
        let _ = std::fs::remove_dir_all(&project.root);
    }

    #[test]
    fn a_draft_without_a_text_form_leaves_the_file_alone() {
        let project = project("draft", "r.ordo", TEXT);
        let mut incomplete = draft("A");
        incomplete["steps"][0] = serde_json::json!({
            "id": "a", "name": "a", "type": "decision",
            "branches": [{ "id": "b", "condition": "", "nextStepId": "a" }]
        });
        assert!(save_draft(&project, "r", incomplete).is_err());
        assert_eq!(
            std::fs::read_to_string(project.ordo_path("r")).unwrap(),
            TEXT
        );
        let _ = std::fs::remove_dir_all(&project.root);
    }

    #[test]
    fn a_json_ruleset_gets_the_draft_as_it_is() {
        let project = project("json", "r.json", "{}");
        save_draft(&project, "r", draft("A")).unwrap();
        let text = std::fs::read_to_string(project.json_path("r")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), draft("A"));
        let _ = std::fs::remove_dir_all(&project.root);
    }
}
