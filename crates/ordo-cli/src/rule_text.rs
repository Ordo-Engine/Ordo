//! Ruleset files in the Ordo rule language (`.ordo` text).

use anyhow::{Context, Result};
use ordo_core::prelude::CompiledRuleSet;
use ordo_studio_format::text::{render_all, Diagnostic, Document};
use ordo_studio_format::StudioRuleSet;
use std::fmt;
use std::path::Path;

/// The errors of a `.ordo` file. Prints each with its place in the file.
#[derive(Debug)]
pub struct TextErrors {
    pub file: String,
    pub source: String,
    pub diagnostics: Vec<Diagnostic>,
}

impl fmt::Display for TextErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&render_all(&self.diagnostics, &self.file, &self.source))
    }
}

impl std::error::Error for TextErrors {}

/// A ruleset read from text, with the parsed file.
pub struct RuleText {
    pub file: String,
    pub source: String,
    pub document: Document,
}

impl RuleText {
    /// `file` is the name error messages use.
    pub fn parse(file: &str, source: String) -> Result<Self> {
        match Document::parse(&source) {
            Ok(document) => Ok(Self {
                file: file.to_string(),
                source,
                document,
            }),
            Err(diagnostics) => Err(TextErrors {
                file: file.to_string(),
                source,
                diagnostics,
            }
            .into()),
        }
    }

    pub fn to_studio(&self) -> Result<StudioRuleSet> {
        self.document.to_studio().map_err(|e| self.errors(e))
    }

    /// Like `to_studio`, for running the rules: every step that is named must
    /// exist.
    pub fn to_runnable(&self) -> Result<StudioRuleSet> {
        let broken = self.document.broken_references();
        match self.document.to_studio() {
            Ok(studio) if broken.is_empty() => Ok(studio),
            Ok(_) => Err(self.errors(broken)),
            Err(mut problems) => {
                problems.extend(broken);
                problems.sort_by_key(|d| (d.line, d.column));
                Err(self.errors(problems))
            }
        }
    }

    fn errors(&self, diagnostics: Vec<Diagnostic>) -> anyhow::Error {
        TextErrors {
            file: self.file.clone(),
            source: self.source.clone(),
            diagnostics,
        }
        .into()
    }
}

/// What a file that ends in `.ordo` holds.
pub enum OrdoFile {
    Text(String),
    /// A compiled ruleset, recognized by its header
    Compiled(Vec<u8>),
}

pub fn read_ordo_file(path: &Path) -> Result<OrdoFile> {
    let bytes =
        std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    ordo_file(bytes).with_context(|| path.display().to_string())
}

pub fn ordo_file(bytes: Vec<u8>) -> Result<OrdoFile> {
    if CompiledRuleSet::has_magic(&bytes) {
        return Ok(OrdoFile::Compiled(bytes));
    }
    String::from_utf8(bytes).map(OrdoFile::Text).map_err(|_| {
        anyhow::anyhow!("neither a compiled ruleset (no ORDO header) nor text in UTF-8")
    })
}

/// Whether a path ends in `.ordo`.
pub fn has_ordo_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ordo"))
}

/// `3 comments`
pub fn comments(count: usize) -> String {
    match count {
        1 => "1 comment".to_string(),
        n => format!("{n} comments"),
    }
}
