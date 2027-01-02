//! Splits a `.ordo` file into tokens.
//!
//! Words, numbers and strings are read exactly as `ordo_core`'s expression
//! parser reads them, because expressions are handed to that parser.

use super::diagnostic::Span;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tok {
    /// A word with dots and a leading `$`: `applicant.age`, `$dti`, `when`
    Word,
    Number,
    /// A string with its quotes
    Str,
    Sym(&'static str),
    Comment,
    Newline,
    /// Already reported
    Bad,
    Eof,
}

#[derive(Debug, Clone, Copy)]
pub struct Token {
    pub kind: Tok,
    pub span: Span,
}

/// Longest first.
const SYMBOLS: &[&str] = &[
    "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "..", "{", "}", "(", ")", "[", "]", ",", ":",
    "|", "<", ">", "=", "!", "+", "-", "*", "/", "%", "?",
];

const CURLY_QUOTES: [char; 8] = ['“', '”', '„', '＂', '‘', '’', '「', '」'];

/// Characters an input method or a word processor puts in place of ASCII ones.
const LOOKALIKES: &[(char, char)] = &[
    ('：', ':'),
    ('，', ','),
    ('（', '('),
    ('）', ')'),
    ('【', '['),
    ('】', ']'),
    ('｛', '{'),
    ('｝', '}'),
    ('｜', '|'),
    ('＝', '='),
    ('＞', '>'),
    ('＜', '<'),
    ('＃', '#'),
    ('＄', '$'),
    ('！', '!'),
    ('？', '?'),
    ('－', '-'),
    ('–', '-'),
    ('—', '-'),
    ('−', '-'),
];

pub fn is_word_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

pub struct Lexed {
    /// Ends with an `Eof` token
    pub tokens: Vec<Token>,
    pub errors: Vec<(Span, String)>,
}

pub fn lex(source: &str) -> Lexed {
    let mut tokens = Vec::new();
    let mut errors = Vec::new();
    let mut pos = 0;
    while let Some(c) = source[pos..].chars().next() {
        let start = pos;
        let rest = &source[pos..];
        let kind = if c == '\n' {
            pos += 1;
            Tok::Newline
        } else if c.is_whitespace() || c == '\u{feff}' {
            pos += c.len_utf8();
            continue;
        } else if c == '#' {
            let end = rest.find('\n').unwrap_or(rest.len());
            pos += rest[..end].trim_end().len();
            Tok::Comment
        } else if is_word_start(c) {
            pos += c.len_utf8();
            pos += prefix_len(&source[pos..], is_word_char);
            Tok::Word
        } else if c.is_ascii_digit() {
            pos += number_len(rest);
            Tok::Number
        } else if c == '"' || c == '\'' {
            let (len, closed) = string_len(rest, c);
            pos += len;
            if closed {
                Tok::Str
            } else {
                errors.push((
                    Span::new(start, start + 1),
                    format!("this text is not closed: add {c} at its end, on the same line"),
                ));
                Tok::Bad
            }
        } else if CURLY_QUOTES.contains(&c) {
            // Up to the closing quote, to report the text once.
            let line = rest.lines().next().unwrap_or(rest);
            let close = line
                .char_indices()
                .skip(1)
                .find(|(_, c)| *c == '"' || CURLY_QUOTES.contains(c));
            pos += close.map_or(c.len_utf8(), |(i, c)| i + c.len_utf8());
            errors.push((
                Span::new(start, start + c.len_utf8()),
                format!("write texts in straight quotes: `\"` instead of `{c}`"),
            ));
            Tok::Bad
        } else if let Some(symbol) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) {
            pos += symbol.len();
            Tok::Sym(symbol)
        } else {
            // Report a run of stray characters once.
            pos += c.len_utf8();
            while source[pos..].starts_with(c) {
                pos += c.len_utf8();
            }
            errors.push((Span::new(start, pos), stray_character(c)));
            Tok::Bad
        };
        tokens.push(Token {
            kind,
            span: Span::new(start, pos),
        });
    }
    tokens.push(Token {
        kind: Tok::Eof,
        span: Span::new(source.len(), source.len()),
    });
    Lexed { tokens, errors }
}

fn stray_character(c: char) -> String {
    if let Some((_, ascii)) = LOOKALIKES.iter().find(|(wide, _)| *wide == c) {
        return format!("use `{ascii}` instead of `{c}`");
    }
    match c {
        ';' => "remove the `;`: a statement ends at the end of its line".to_string(),
        '&' => "`&` is not an operator: use `&&`".to_string(),
        c if c.is_control() => format!("unexpected control character U+{:04X}", c as u32),
        c => format!("unexpected character `{c}`"),
    }
}

fn prefix_len(s: &str, test: impl Fn(char) -> bool) -> usize {
    s.find(|c| !test(c)).unwrap_or(s.len())
}

fn number_len(s: &str) -> usize {
    let digits = |s: &str| prefix_len(s, |c| c.is_ascii_digit());
    let int = digits(s);
    match s[int..].strip_prefix('.').map(digits) {
        Some(fraction) if fraction > 0 => int + 1 + fraction,
        _ => int,
    }
}

/// Length of the string literal at the start of `s`, and whether it is closed
/// before the end of the line.
fn string_len(s: &str, quote: char) -> (usize, bool) {
    let mut chars = s.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        match c {
            '\n' => return (s[..i].trim_end().len(), false),
            '\\' => match chars.clone().next() {
                Some((_, '\n')) | None => {}
                Some(_) => {
                    chars.next();
                }
            },
            c if c == quote => return (i + 1, true),
            _ => {}
        }
    }
    (s.trim_end().len(), false)
}
