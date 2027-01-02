//! An expression as written in a `.ordo` file.
//!
//! The text is kept token by token, so the formatter can fix the spacing and
//! keep parentheses, line breaks and comments. What it means is decided by
//! `ordo_core`'s expression parser alone.

use ordo_core::expr::{Expr, ExprParser, ExprSyntaxError};

use super::diagnostic::Span;
use super::lexer::{lex, Tok};
use super::width::display_width;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// A field, a variable, a function name, `true`, `null`
    Word,
    /// Any other value
    Value,
    Infix,
    /// `-` and `!` in front of a value
    Prefix,
    /// `not` and `if`
    PrefixWord,
    Open,
    Close,
    Comma,
    Colon,
}

#[derive(Debug, Clone)]
enum Piece {
    Token {
        role: Role,
        text: String,
        span: Span,
    },
    Break,
    Comment(String),
}

#[derive(Debug, Clone, Default)]
pub struct ExprText {
    pieces: Vec<Piece>,
}

/// Whether `word` continues an expression after a value.
pub fn is_infix_word(word: &str) -> bool {
    matches!(
        word,
        "and" | "or" | "in" | "not" | "contains" | "then" | "else"
    )
}

impl ExprText {
    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    fn last_token(&self) -> Option<(Role, &str)> {
        self.pieces.iter().rev().find_map(|p| match p {
            Piece::Token { role, text, .. } => Some((*role, text.as_str())),
            _ => None,
        })
    }

    /// Whether the text so far is incomplete without another value.
    pub fn needs_value(&self) -> bool {
        match self.last_token() {
            None => true,
            Some((Role::Infix, "not")) => false,
            Some((role, _)) => !matches!(role, Role::Word | Role::Value | Role::Close),
        }
    }

    /// Whether a token can be part of the expression at this point.
    pub fn accepts(&self, kind: Tok, text: &str) -> bool {
        if self.needs_value() {
            return !matches!(kind, Tok::Eof | Tok::Sym("->" | "=>" | "|"));
        }
        match kind {
            Tok::Word => is_infix_word(text),
            Tok::Number | Tok::Str | Tok::Eof => false,
            Tok::Sym("(") => matches!(self.last_token(), Some((Role::Word, _))),
            Tok::Sym("[" | "{" | "!" | "->" | "=>" | "|" | "?") => false,
            _ => true,
        }
    }

    pub fn push(&mut self, kind: Tok, text: &str, span: Span) {
        let value_expected = self.needs_value();
        let role = match kind {
            Tok::Word if value_expected && matches!(text, "not" | "if") => Role::PrefixWord,
            Tok::Word if !value_expected && is_infix_word(text) => Role::Infix,
            Tok::Word => Role::Word,
            Tok::Sym("(" | "[" | "{") => Role::Open,
            Tok::Sym(")" | "]" | "}") => Role::Close,
            Tok::Sym(",") => Role::Comma,
            Tok::Sym(":") => Role::Colon,
            Tok::Sym("!") => Role::Prefix,
            Tok::Sym("-") if value_expected => Role::Prefix,
            Tok::Sym(_) => Role::Infix,
            _ => Role::Value,
        };
        // Strings are written with double quotes.
        let text = match text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
            Some(inner) if kind == Tok::Str && !inner.contains(['"', '\\']) => {
                format!("\"{inner}\"")
            }
            _ => text.to_string(),
        };
        self.pieces.push(Piece::Token { role, text, span });
    }

    pub fn push_break(&mut self) {
        if !matches!(self.pieces.last(), None | Some(Piece::Break)) {
            self.pieces.push(Piece::Break);
        }
    }

    pub fn push_comment(&mut self, text: &str) {
        self.pieces.push(Piece::Comment(text.to_string()));
        self.pieces.push(Piece::Break);
    }

    pub fn span(&self) -> Span {
        let mut spans = self.pieces.iter().filter_map(|p| match p {
            Piece::Token { span, .. } => Some(*span),
            _ => None,
        });
        let first = spans.next().unwrap_or_default();
        spans.next_back().map_or(first, |last| first.to(last))
    }

    /// An expression that is not in a `.ordo` file, such as a condition in JSON.
    pub fn from_source(source: &str) -> Option<Self> {
        let lexed = lex(source);
        if !lexed.errors.is_empty() {
            return None;
        }
        let mut text = Self::default();
        for token in lexed.tokens {
            match token.kind {
                Tok::Newline | Tok::Eof => {}
                Tok::Comment | Tok::Bad => return None,
                kind => text.push(
                    kind,
                    &source[token.span.start..token.span.end],
                    Span::default(),
                ),
            }
        }
        Some(text)
    }

    fn space_between(before: Role, after: Role) -> bool {
        use Role::*;
        !matches!(
            (before, after),
            (_, Comma | Colon | Close) | (Open | Prefix, _) | (Word, Open)
        )
    }

    /// The expression on one line, without comments. This is what the
    /// expression parser reads and what JSON holds.
    pub fn source(&self) -> String {
        self.source_with_starts().0
    }

    /// Also returns where each token starts, in characters.
    fn source_with_starts(&self) -> (String, Vec<(usize, Span)>) {
        let mut out = String::new();
        let mut chars = 0;
        let mut starts = Vec::new();
        let mut last = None;
        for piece in &self.pieces {
            let Piece::Token { role, text, span } = piece else {
                continue;
            };
            if last.is_some_and(|last| Self::space_between(last, *role)) {
                out.push(' ');
                chars += 1;
            }
            starts.push((chars, *span));
            out.push_str(text);
            chars += text.chars().count();
            last = Some(*role);
        }
        (out, starts)
    }

    /// The meaning, or the place and a description of the syntax error.
    pub fn parse(&self) -> Result<Expr, (Span, String)> {
        let (source, starts) = self.source_with_starts();
        ExprParser::parse_with_position(&source).map_err(|error| {
            let at = starts
                .iter()
                .enumerate()
                .rfind(|(_, (start, _))| *start <= error.position)
                .filter(|_| error.position < source.chars().count());
            let token = |i: usize| -> String {
                self.pieces
                    .iter()
                    .filter_map(|p| match p {
                        Piece::Token { text, .. } => Some(text.clone()),
                        _ => None,
                    })
                    .nth(i)
                    .unwrap_or_default()
            };
            match at {
                Some((i, (_, span))) => (*span, explain(&error, Some(&token(i)), "")),
                None => {
                    let end = starts.last().map_or(Span::default(), |(_, span)| *span);
                    let last = token(starts.len().saturating_sub(1));
                    (Span::new(end.end, end.end), explain(&error, None, &last))
                }
            }
        })
    }

    pub fn is_multi_line(&self) -> bool {
        self.pieces
            .iter()
            .any(|p| matches!(p, Piece::Break | Piece::Comment(_)))
    }

    /// Whether nothing can follow the last token on its line.
    pub fn ends_with_comment(&self) -> bool {
        let last = self.pieces.iter().rfind(|p| !matches!(p, Piece::Break));
        matches!(last, Some(Piece::Comment(_)))
    }

    /// Start a new line before every `&&` and `||` outside parentheses when
    /// the expression is too long for one line.
    pub fn break_if_long(mut self, max: usize) -> Self {
        if self.is_multi_line() || display_width(&self.source()) <= max {
            return self;
        }
        let mut depth = 0;
        let mut pieces = Vec::new();
        for piece in self.pieces {
            if let Piece::Token { role, text, .. } = &piece {
                match role {
                    Role::Open => depth += 1,
                    Role::Close => depth -= 1,
                    Role::Infix if depth == 0 && matches!(text.as_str(), "&&" | "||") => {
                        pieces.push(Piece::Break)
                    }
                    _ => {}
                }
            }
            pieces.push(piece);
        }
        self.pieces = pieces;
        self
    }

    /// The text as the formatter writes it. Lines after the first are indented
    /// relative to `indent`.
    pub fn print(&self, indent: usize) -> String {
        if !self.is_multi_line() {
            return self.source();
        }
        let mut out = String::new();
        let mut depth = 0usize;
        // A line that continues outside parentheses is indented one step, and
        // so is everything after it.
        let mut continued = 0;
        let mut last = None;
        let mut line_start = false;
        for (i, piece) in self.pieces.iter().enumerate() {
            if line_start && !matches!(piece, Piece::Break) {
                let closing = self.pieces[i..]
                    .iter()
                    .take_while(|p| {
                        matches!(
                            p,
                            Piece::Token {
                                role: Role::Close,
                                ..
                            }
                        )
                    })
                    .count();
                let level = depth.saturating_sub(closing);
                if level == 0 && closing == 0 {
                    continued = 1;
                }
                out.push('\n');
                out.push_str(&" ".repeat(indent + 2 * (level + continued)));
            }
            match piece {
                Piece::Break => {
                    line_start = true;
                    last = None;
                    continue;
                }
                Piece::Comment(text) => {
                    if !line_start {
                        out.push_str("  ");
                    }
                    out.push_str(text);
                }
                Piece::Token { role, text, .. } => {
                    if last.is_some_and(|last| Self::space_between(last, *role)) {
                        out.push(' ');
                    }
                    out.push_str(text);
                    match role {
                        Role::Open => depth += 1,
                        Role::Close => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                    last = Some(*role);
                }
            }
            line_start = false;
        }
        out
    }
}

/// Say in a plain sentence what the expression parser did not accept.
fn explain(error: &ExprSyntaxError, found: Option<&str>, last: &str) -> String {
    let message = error.message.as_str();
    if message.starts_with("Expression nesting depth") {
        return "this expression is nested too deeply (at most 50 levels)".to_string();
    }
    if message.starts_with("Expression too long") {
        return "this expression is too long (at most 4096 bytes): split it into steps".to_string();
    }
    if let Some(number) = message.strip_prefix("Invalid integer: ") {
        return format!("the number {number} is too large");
    }
    let value_missing =
        message.starts_with("Unexpected character at position") || message == "Expected identifier";
    match found {
        // The parser quotes a character it read where a value should start as
        // `Some('x')`, and one it did not expect after a value as `'x'`.
        Some(found) if value_missing && !message.contains(": '") => {
            format!("expected a value, found `{found}`")
        }
        Some(found) if value_missing => {
            format!("expected an operator such as `&&` or `==`, found `{found}`")
        }
        None if value_missing => format!("expected a value after `{last}`"),
        Some(found) => format!("{}, found `{found}`", plain(message)),
        None => format!("{} after `{last}`", plain(message)),
    }
}

/// `Expected ')' after exists path` → ``expected `)` after exists path``
fn plain(message: &str) -> String {
    let message = message.replace('\'', "`");
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(s: &str) -> String {
        ExprText::from_source(s).unwrap().source()
    }

    #[test]
    fn spacing_is_normalized() {
        assert_eq!(source("a>1&&b  ==  -2"), "a > 1 && b == -2");
        assert_eq!(source("round( a/ b ,2 )"), "round(a / b, 2)");
        assert_eq!(source("! ( a or not b )"), "!(a or not b)");
        assert_eq!(source("x not in ['a', \"b\"]"), "x not in [\"a\", \"b\"]");
        assert_eq!(source("{ \"a\":1 , \"b\":[ ] }"), "{\"a\": 1, \"b\": []}");
        assert_eq!(
            source("if a then -b else c - -1"),
            "if a then -b else c - -1"
        );
        assert_eq!(
            source("if (a) then now( ) else (b)"),
            "if (a) then now() else (b)"
        );
        assert_eq!(
            source(r#"x == 'it is "quoted"'"#),
            r#"x == 'it is "quoted"'"#
        );
    }

    #[test]
    fn errors_are_plain_sentences() {
        let error = |s: &str| {
            ExprText::from_source(s)
                .unwrap()
                .parse()
                .map_err(|(_, m)| m)
                .unwrap_err()
        };
        assert_eq!(error("a == "), "expected a value after `==`");
        assert_eq!(error("a + * b"), "expected a value, found `*`");
        assert_eq!(
            error("a = 1"),
            "expected an operator such as `&&` or `==`, found `=`"
        );
        assert_eq!(error("(a"), "expected `)` after `a`");
        assert_eq!(error("(a]"), "expected `)`, found `]`");
        assert_eq!(
            error("if a b"),
            "expected `then` after condition, found `b`"
        );
        assert_eq!(
            error("99999999999999999999"),
            "the number 99999999999999999999 is too large"
        );
        assert!(error(&format!("{}1{}", "(".repeat(60), ")".repeat(60))).contains("too deeply"));
    }
}
