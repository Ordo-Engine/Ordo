//! Errors in a `.ordo` file: where they are and what was expected.

use serde::Serialize;

use super::width::display_width;

/// A byte range of the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn to(self, other: Span) -> Self {
        Self::new(self.start, other.end.max(self.start))
    }
}

/// One problem in a `.ordo` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// Line, from 1
    pub line: usize,
    /// Column in characters, from 1
    pub column: usize,
    /// A plain sentence: what is wrong or what was expected
    pub message: String,
}

impl Diagnostic {
    /// `<file>:<line>:<column>: <message>`, followed by the line of the source
    /// with a mark under the column.
    pub fn render(&self, file: &str, source: &str) -> String {
        let head = format!("{file}:{}:{}: {}", self.line, self.column, self.message);
        let Some(text) = source.lines().nth(self.line - 1) else {
            return head;
        };
        // A very long line would bury the message.
        if text.trim().is_empty() || display_width(text) > 200 {
            return head;
        }
        let text = text.trim_end().replace('\t', " ");
        let number = self.line.to_string();
        let before: String = text.chars().take(self.column - 1).collect();
        format!(
            "{head}\n  {number} | {text}\n  {:gutter$} | {:pad$}^",
            "",
            "",
            gutter = number.len(),
            pad = display_width(&before),
        )
    }
}

/// All problems of one file, as the command line and the server print them.
pub fn render_all(diagnostics: &[Diagnostic], file: &str, source: &str) -> String {
    const SHOWN: usize = 20;
    let mut out: Vec<String> = diagnostics
        .iter()
        .take(SHOWN)
        .map(|d| d.render(file, source))
        .collect();
    if diagnostics.len() > SHOWN {
        out.push(format!("… and {} more", diagnostics.len() - SHOWN));
    }
    out.join("\n")
}

/// The problems on one line, for a log or a status page.
pub fn summary(diagnostics: &[Diagnostic]) -> String {
    const SHOWN: usize = 3;
    let mut out: Vec<String> = diagnostics
        .iter()
        .take(SHOWN)
        .map(|d| format!("line {}, column {}: {}", d.line, d.column, d.message))
        .collect();
    if diagnostics.len() > SHOWN {
        out.push(format!("{} more", diagnostics.len() - SHOWN));
    }
    out.join("; ")
}

/// Turns byte offsets into lines and columns.
#[derive(Debug, Clone, Default)]
pub struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    pub fn new(source: &str) -> Self {
        let starts = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { starts }
    }

    pub fn line(&self, offset: usize) -> usize {
        self.starts.partition_point(|start| *start <= offset)
    }

    pub fn diagnostic(&self, source: &str, span: Span, message: String) -> Diagnostic {
        let line = self.line(span.start);
        let column = source
            .get(self.starts[line - 1]..span.start)
            .map_or(0, |before| before.chars().count());
        Diagnostic {
            line,
            column: column + 1,
            message,
        }
    }
}
