//! The Ordo rule language: rulesets as text, in files that end in `.ordo`.
//!
//! ```text
//! ruleset "age-check" {
//!   start = check
//! }
//!
//! decision check {
//!   when age < 18 -> reject
//!   else          -> accept
//! }
//! …
//! ```
//!
//! The language is another way to write the Studio model ([`StudioRuleSet`]):
//! [`Document::to_studio`] and [`studio_to_text`] convert between the two.
//! Expressions are those of `ordo_core`, read by its parser.
//!
//! Everything works on strings, so this module also runs in the browser.
//! Compiled rulesets use the same file ending; tell them apart with
//! `ordo_core::rule::CompiledRuleSet::has_magic`.

use std::fmt;

use ordo_core::rule::RuleSet;

use crate::types::StudioRuleSet;

mod compare;
mod diagnostic;
mod editor_data;
mod expr_source;
mod expr_text;
mod from_studio;
mod lexer;
mod parser;
mod printer;
mod syntax;
mod to_studio;
mod width;

#[cfg(test)]
mod tests;

pub use compare::first_difference;
pub use diagnostic::{render_all, summary, Diagnostic};
pub use editor_data::{dropped_data, keep_editor_data};

use diagnostic::Span;
use syntax::{Item, Node};

/// A parsed `.ordo` file, with its comments. `to_string` formats it.
#[derive(Debug, Clone)]
pub struct Document {
    source: String,
    parsed: parser::Parsing,
}

impl Document {
    /// Read a file. On errors, every statement that is broken is listed.
    pub fn parse(source: &str) -> Result<Self, Vec<Diagnostic>> {
        Ok(Self {
            parsed: parser::parse(source)?,
            source: source.to_string(),
        })
    }

    /// The ruleset the file describes, without the comments.
    ///
    /// Names of steps that do not exist are not an error here, as in the JSON
    /// form. See [`Document::broken_references`].
    pub fn to_studio(&self) -> Result<StudioRuleSet, Vec<Diagnostic>> {
        to_studio::to_studio(&self.parsed.items).map_err(|problems| self.diagnostics(problems))
    }

    /// Places that name a step or sub-rule the file does not have.
    pub fn broken_references(&self) -> Vec<Diagnostic> {
        self.diagnostics(to_studio::broken_references(&self.parsed.items))
    }

    /// How many comments the file has. JSON cannot hold them.
    pub fn comments(&self) -> usize {
        self.parsed.comments
    }

    /// The line a step is defined on, by the label `ordo_core` reports:
    /// `<step>`, or `<sub-rule>/<step>`.
    pub fn step_line(&self, label: &str) -> Option<usize> {
        fn find<'a>(items: &'a [Item], label: &str) -> Option<&'a Item> {
            items.iter().find_map(|item| match &item.node {
                Node::Step { id, .. } => (id.text == label).then_some(item),
                Node::SubRule { name, block } => {
                    let step = label.strip_prefix(name.text.as_str())?.strip_prefix('/')?;
                    find(&block.items, step)
                }
                _ => None,
            })
        }
        find(&self.parsed.items, label).map(|item| self.parsed.lines.line(item.span.start))
    }

    fn diagnostics(&self, mut problems: Vec<(Span, String)>) -> Vec<Diagnostic> {
        problems.sort_by_key(|(span, _)| span.start);
        problems
            .into_iter()
            .map(|(span, message)| self.parsed.lines.diagnostic(&self.source, span, message))
            .collect()
    }
}

impl fmt::Display for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&printer::print(&self.parsed.items, &self.parsed.end))
    }
}

/// A ruleset written as text.
#[derive(Debug, Clone)]
pub struct RuleText {
    pub text: String,
    /// What is written differently from the model, in sentences
    pub notes: Vec<String>,
}

/// Write a ruleset in the Ordo rule language.
///
/// The text is read back and compared before it is returned: it always gives
/// the same engine rules as `ruleset`. A ruleset that has no text form, such
/// as a draft with an incomplete condition, is refused with every reason.
pub fn studio_to_text(ruleset: &StudioRuleSet) -> Result<RuleText, Vec<String>> {
    let (items, notes) = from_studio::from_studio(ruleset)?;
    let text = printer::print(&items, &[]);

    let read = |e: Vec<Diagnostic>| -> Vec<String> { e.into_iter().map(|d| d.message).collect() };
    let back = Document::parse(&text)
        .and_then(|document| document.to_studio())
        .map_err(read)?;
    let engine = |ruleset: &StudioRuleSet| {
        RuleSet::try_from(ruleset.clone()).map_err(|e| vec![e.to_string()])
    };
    if ruleset.start_step_id.is_empty() {
        // An empty draft has no engine form to compare.
        return Ok(RuleText { text, notes });
    }
    match first_difference(&engine(ruleset)?, &engine(&back)?) {
        None => Ok(RuleText { text, notes }),
        Some(place) => Err(vec![format!(
            "the text form would not mean the same at {place}"
        )]),
    }
}
