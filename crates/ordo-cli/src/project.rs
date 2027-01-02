//! An Ordo decision project on disk — a folder of files that the CLI (and any
//! coding agent) reads and edits like source code.
//!
//! Layout (mirrors the Studio project model):
//! ```text
//! ordo.yaml              project + link config
//! rulesets/<name>.json   a ruleset in studio format, or
//! rulesets/<name>.ordo   the same in the Ordo rule language
//! facts.json             fact catalog
//! concepts.json          concept catalog
//! tests/<name>.json      test cases for a ruleset
//! contracts/<name>.json  decision contract
//! AGENTS.md              coding-agent guidance
//! ```
//!
//! Local ops (validate/run/trace/test) resolve a project ruleset to an engine
//! `RuleSet` entirely offline — studio→engine conversion plus concept
//! materialization from `concepts.json`, the same pipeline the platform runs.

use anyhow::{Context, Result};
use ordo_core::prelude::{CompiledRuleSet, RuleSet};
use ordo_studio_format::{
    engine_to_studio, studio_draft_to_engine_with_concepts, ConceptDefinition, StudioRuleSet,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::rule_text::{has_ordo_extension, read_ordo_file, OrdoFile, RuleText};

pub const CONFIG_FILE: &str = "ordo.yaml";

/// Normalize a ruleset identifier the user might type — a bare name, a
/// `rulesets/<name>.json` path, or `<name>.json` (or `.ordo`) — down to the
/// bare name.
pub fn ruleset_name(id: &str) -> String {
    let s = id.strip_prefix("rulesets/").unwrap_or(id);
    s.strip_suffix(".json")
        .or_else(|| s.strip_suffix(".ordo"))
        .unwrap_or(s)
        .to_string()
}

/// A ruleset file as read from disk or from git.
pub enum RulesetSource {
    Json(String),
    Text(Box<RuleText>),
}

impl RulesetSource {
    /// The ruleset in studio format, normalizing an engine-format JSON file
    /// (steps as an object — e.g. a template).
    pub fn to_studio(&self, name: &str) -> Result<StudioRuleSet> {
        match self {
            RulesetSource::Json(text) => parse_studio(name, text),
            RulesetSource::Text(text) => text.to_studio(),
        }
    }

    /// The executable engine `RuleSet`: studio→engine plus concept
    /// materialization. This mirrors the platform's `convert` endpoint, offline.
    pub fn to_engine(&self, name: &str, concepts: &[ConceptDefinition]) -> Result<RuleSet> {
        let studio = match self {
            RulesetSource::Json(text) => parse_studio(name, text)?,
            RulesetSource::Text(text) => text.to_runnable()?,
        };
        studio_draft_to_engine_with_concepts(&studio, concepts).map_err(|e| anyhow::anyhow!("{e}"))
    }
}

/// Read a JSON array file as raw `Value`s (not a typed struct — used where the
/// caller needs every field, including ones a typed deserialize would drop or
/// reject). `None` when the file doesn't exist; an empty file is `Some(vec![])`.
pub fn read_json_array(path: &Path) -> Result<Option<Vec<serde_json::Value>>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(Some(Vec::new()));
    }
    serde_json::from_str(&text)
        .map(Some)
        .with_context(|| format!("invalid JSON in {}", path.display()))
}

/// Project + link configuration, persisted as `ordo.yaml`. The link fields are
/// populated by `ordo link` (Phase 2) and are safe to commit (ids, not secrets).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectConfig {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_url: Option<String>,
    /// Environment name → id aliases, cached by `link` to resolve `--env`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub environments: std::collections::BTreeMap<String, String>,
}

/// A resolved project rooted at the directory containing `ordo.yaml`.
pub struct Project {
    pub root: PathBuf,
    /// Parsed `ordo.yaml`. Consumed by the platform-sync commands (Phase 2).
    #[allow(dead_code)]
    pub config: ProjectConfig,
}

impl Project {
    /// Walk up from `start` (default: cwd) until a directory holds `ordo.yaml`.
    pub fn discover(start: Option<&Path>) -> Result<Project> {
        let start = match start {
            Some(p) => p.to_path_buf(),
            None => std::env::current_dir().context("cannot determine current directory")?,
        };
        let mut dir = start.as_path();
        loop {
            let cfg = dir.join(CONFIG_FILE);
            if cfg.is_file() {
                let text = std::fs::read_to_string(&cfg)
                    .with_context(|| format!("failed to read {}", cfg.display()))?;
                let config: ProjectConfig = serde_yaml::from_str(&text)
                    .with_context(|| format!("invalid {}", CONFIG_FILE))?;
                return Ok(Project {
                    root: dir.to_path_buf(),
                    config,
                });
            }
            match dir.parent() {
                Some(parent) => dir = parent,
                None => anyhow::bail!(
                    "not inside an Ordo project (no {} found in this or any parent directory). Run `ordo init` first.",
                    CONFIG_FILE
                ),
            }
        }
    }

    pub fn rulesets_dir(&self) -> PathBuf {
        self.root.join("rulesets")
    }
    pub fn tests_dir(&self) -> PathBuf {
        self.root.join("tests")
    }
    pub fn json_path(&self, name: &str) -> PathBuf {
        self.rulesets_dir().join(format!("{name}.json"))
    }
    pub fn ordo_path(&self, name: &str) -> PathBuf {
        self.rulesets_dir().join(format!("{name}.ordo"))
    }

    /// The one file a ruleset is in, if there is one. Two files with the same
    /// name are an error: whichever were used, an edit to the other would be
    /// ignored.
    pub fn find_ruleset(&self, name: &str) -> Result<Option<PathBuf>> {
        let (json, ordo) = (self.json_path(name), self.ordo_path(name));
        match (json.is_file(), is_rule_text(&ordo)) {
            (true, true) => anyhow::bail!(
                "the ruleset '{name}' exists twice, as {} and {}. \
                 Keep one and delete or move the other",
                self.relative(&json),
                self.relative(&ordo)
            ),
            (true, false) => Ok(Some(json)),
            (false, true) => Ok(Some(ordo)),
            (false, false) => Ok(None),
        }
    }

    pub fn ruleset_path(&self, name: &str) -> Result<PathBuf> {
        if let Some(path) = self.find_ruleset(name)? {
            return Ok(path);
        }
        let ordo = self.ordo_path(name);
        if ordo.is_file() {
            anyhow::bail!(
                "{} is a compiled ruleset, which a project cannot check or change. \
                 Run it with `ordo exec --rule`",
                self.relative(&ordo)
            );
        }
        anyhow::bail!(
            "ruleset '{name}' not found ({} or {name}.ordo)",
            self.json_path(name).display()
        )
    }

    /// A path as messages show it: from the project root, with `/` on every
    /// system.
    pub fn relative(&self, path: &Path) -> String {
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        let parts: Vec<_> = relative.iter().map(|part| part.to_string_lossy()).collect();
        match relative.is_absolute() {
            true => relative.display().to_string(),
            false => parts.join("/"),
        }
    }

    pub fn read_ruleset(&self, name: &str) -> Result<RulesetSource> {
        let path = self.ruleset_path(name)?;
        read_ruleset_file(&path, &self.relative(&path))
    }
    pub fn tests_path(&self, name: &str) -> PathBuf {
        self.tests_dir().join(format!("{name}.json"))
    }
    pub fn facts_path(&self) -> PathBuf {
        self.root.join("facts.json")
    }
    pub fn concepts_path(&self) -> PathBuf {
        self.root.join("concepts.json")
    }

    /// Every ruleset name (sorted) — the stems of `rulesets/*.json` and of the
    /// `.ordo` files that hold text.
    pub fn ruleset_names(&self) -> Result<Vec<String>> {
        let dir = self.rulesets_dir();
        let mut names = Vec::new();
        if dir.is_dir() {
            for entry in std::fs::read_dir(&dir)
                .with_context(|| format!("failed to read {}", dir.display()))?
            {
                let path = entry?.path();
                let is_json = path.extension().and_then(|e| e.to_str()) == Some("json");
                if is_json || is_rule_text(&path) {
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        names.push(stem.to_string());
                    }
                }
            }
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// Load `concepts.json` (empty if absent). Extra fields (server timestamps)
    /// are ignored.
    pub fn load_concepts(&self) -> Result<Vec<ConceptDefinition>> {
        let path = self.concepts_path();
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str(&text).with_context(|| format!("invalid {}", path.display()))
    }

    /// The project's virtual file tree (the paths an agent sees), mirroring the
    /// Studio file list: config + catalogs + each ruleset's files.
    pub fn list_files(&self) -> Vec<String> {
        let mut files = vec![
            "ordo.yaml".to_string(),
            "facts.json".to_string(),
            "concepts.json".to_string(),
        ];
        if let Ok(names) = self.ruleset_names() {
            for n in &names {
                for path in [self.json_path(n), self.ordo_path(n)] {
                    if path.is_file() {
                        files.push(self.relative(&path));
                    }
                }
                if self.tests_path(n).is_file() {
                    files.push(format!("tests/{n}.json"));
                }
                if self
                    .root
                    .join("contracts")
                    .join(format!("{n}.json"))
                    .is_file()
                {
                    files.push(format!("contracts/{n}.json"));
                }
            }
        }
        files
    }

    /// Resolve a project-relative path, rejecting traversal outside the root.
    pub fn resolve(&self, rel: &str) -> Result<PathBuf> {
        if rel.split(['/', '\\']).any(|seg| seg == "..") {
            anyhow::bail!("path must stay within the project: {rel}");
        }
        Ok(self.root.join(rel))
    }

    /// Build the executable engine `RuleSet` for a ruleset, with the concepts
    /// from `concepts.json`.
    pub fn load_engine(&self, name: &str) -> Result<RuleSet> {
        let source = self.read_ruleset(name)?;
        source.to_engine(name, &self.load_concepts()?)
    }
}

/// Whether a file is a ruleset in the Ordo rule language. A compiled ruleset
/// has the same ending, but is not a file of the project.
fn is_rule_text(path: &Path) -> bool {
    has_ordo_extension(path) && matches!(CompiledRuleSet::is_compiled_file(path), Ok(false))
}

/// Read a JSON or `.ordo` ruleset file; `label` names it in error messages.
pub fn read_ruleset_file(path: &Path, label: &str) -> Result<RulesetSource> {
    if has_ordo_extension(path) {
        return match read_ordo_file(path)? {
            OrdoFile::Text(text) => {
                Ok(RulesetSource::Text(Box::new(RuleText::parse(label, text)?)))
            }
            OrdoFile::Compiled(_) => anyhow::bail!("{label} is a compiled ruleset, not rule text"),
        };
    }
    std::fs::read_to_string(path)
        .map(RulesetSource::Json)
        .with_context(|| format!("failed to read {label}"))
}

/// Parse ruleset file text as a `StudioRuleSet`, normalizing an engine-format
/// file (steps as an object — e.g. a template) into studio format.
pub fn parse_studio(name: &str, text: &str) -> Result<StudioRuleSet> {
    let raw: serde_json::Value =
        serde_json::from_str(text).with_context(|| format!("invalid JSON in {name}"))?;
    studio_from_json(name, raw)
}

/// Like `parse_studio`, for JSON that is already parsed, such as a draft from
/// the platform.
pub fn studio_from_json(name: &str, raw: serde_json::Value) -> Result<StudioRuleSet> {
    if raw.get("steps").map(|s| s.is_object()).unwrap_or(false) {
        // Engine format (steps as a map) → normalize to studio.
        let engine: RuleSet = serde_json::from_value(raw)
            .with_context(|| format!("invalid engine-format ruleset '{name}'"))?;
        Ok(engine_to_studio(&engine))
    } else {
        serde_json::from_value(raw)
            .with_context(|| format!("invalid studio-format ruleset '{name}'"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_at(root: &str) -> Project {
        Project {
            root: PathBuf::from(root),
            config: ProjectConfig {
                project: "t".into(),
                org_id: None,
                project_id: None,
                api_url: None,
                environments: Default::default(),
            },
        }
    }

    #[test]
    fn ruleset_name_normalizes_identifiers() {
        assert_eq!(ruleset_name("loan-approval"), "loan-approval");
        assert_eq!(ruleset_name("loan-approval.json"), "loan-approval");
        assert_eq!(ruleset_name("rulesets/loan-approval.json"), "loan-approval");
        assert_eq!(ruleset_name("rulesets/loan-approval.ordo"), "loan-approval");
    }

    #[test]
    fn resolve_rejects_traversal() {
        let p = project_at("/tmp/proj");
        assert_eq!(
            p.resolve("rulesets/a.json").unwrap(),
            PathBuf::from("/tmp/proj/rulesets/a.json")
        );
        assert!(p.resolve("../secrets").is_err());
        assert!(p.resolve("rulesets/../../etc/passwd").is_err());
    }
}
