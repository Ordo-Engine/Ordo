//! Reads a `.ordo` file into its syntax tree.
//!
//! After an error the parser skips to the next line of the same block and goes
//! on, so that one run reports every broken statement.

use super::diagnostic::{Diagnostic, Lines, Span};
use super::expr_source::constant;
use super::expr_text::{is_infix_word, ExprText};
use super::lexer::{lex, Tok, Token};
use super::syntax::*;

/// Already reported; the caller skips the statement.
struct Reported;
type Parsed<T> = Result<T, Reported>;

/// Nested `{ … }` blocks. Far more than an input schema needs, far less than
/// the stack holds.
const MAX_BLOCKS: usize = 40;

const TOP_LEVEL: [&str; 7] = [
    "ruleset", "decision", "action", "table", "run", "result", "sub_rule",
];

pub const TYPES: [&str; 7] = [
    "string", "number", "decimal", "boolean", "array", "object", "any",
];

pub const LOG_LEVELS: [&str; 4] = ["debug", "info", "warn", "error"];

/// Which statements a block holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum In {
    Ruleset,
    SubRule,
    Step(StepWord),
    /// The body of `call`
    Call,
    /// `input` and `output` of a ruleset or a sub-rule
    Schema,
    /// `name = expression`
    Values,
    /// `name = $variable`
    Variables,
    /// `name = "text"`
    Labels,
}

#[derive(Clone, Copy)]
enum SettingKind {
    Text,
    Name,
    Bool,
    Int,
    Texts,
}

impl In {
    fn settings(self) -> &'static [(&'static str, SettingKind)] {
        use SettingKind::*;
        match self {
            In::Ruleset => &[
                ("version", Text),
                ("description", Text),
                ("start", Name),
                ("tags", Texts),
                ("timeout_ms", Int),
                ("trace", Bool),
                ("require_default", Bool),
            ],
            In::SubRule => &[("start", Name)],
            In::Step(StepWord::Decision | StepWord::Action) => &[("description", Text)],
            In::Step(StepWord::Table) => {
                &[("description", Text), ("hit", Name), ("aggregate", Name)]
            }
            In::Step(StepWord::Run) => &[
                ("description", Text),
                ("sub_rule", Name),
                ("return_policy", Name),
            ],
            In::Step(StepWord::Result) => {
                &[("description", Text), ("code", Text), ("message", Text)]
            }
            In::Call => &[("timeout_ms", Int)],
            In::Schema | In::Values | In::Variables | In::Labels => &[],
        }
    }

    fn groups(self) -> &'static [(&'static str, In)] {
        match self {
            In::Ruleset => &[
                ("input", In::Schema),
                ("output", In::Schema),
                ("metadata", In::Labels),
            ],
            In::SubRule => &[("input", In::Schema), ("output", In::Schema)],
            In::Step(StepWord::Run) => &[("input", In::Values), ("output", In::Variables)],
            In::Step(StepWord::Result) => &[("output", In::Values)],
            In::Call => &[("params", In::Values)],
            _ => &[],
        }
    }

    /// What a statement in this block can look like, for error messages.
    fn expected(self) -> String {
        let fixed: &[&str] = match self {
            In::SubRule => &["a step"],
            In::Step(StepWord::Decision) => &["`when <condition> -> <step>`", "`else -> <step>`"],
            In::Step(StepWord::Action) => &[
                "`<variable> = <expression>`",
                "`call`",
                "`log`",
                "`-> <step>`",
            ],
            In::Step(StepWord::Table) => &["a row that starts with `|`", "`-> <step>`"],
            In::Step(StepWord::Run) => &["`-> <step>`"],
            In::Schema => &["`<field> : <type>`", "`<field> { … }`"],
            In::Values => &["`<name> = <expression>`"],
            In::Variables => &["`<variable> = $<variable of the sub-rule>`"],
            In::Labels => &["`<name> = \"<text>\"`"],
            _ => &[],
        };
        let names = self
            .settings()
            .iter()
            .map(|(name, _)| format!("`{name}`"))
            .chain(self.groups().iter().map(|(name, _)| format!("`{name}`")));
        one_of(fixed.iter().map(|s| s.to_string()).chain(names).collect())
    }
}

/// `a, b or c`
pub fn one_of(mut options: Vec<String>) -> String {
    match options.pop() {
        Some(last) if options.is_empty() => last,
        Some(last) => format!("{} or {last}", options.join(", ")),
        None => String::new(),
    }
}

/// The option a misspelled word probably stands for.
pub fn suggest<'a>(word: &str, options: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let allowed = (word.chars().count() / 3).clamp(1, 3);
    options
        .into_iter()
        .map(|option| (edit_distance(word, option), option))
        .filter(|(distance, _)| *distance <= allowed)
        .min()
        .map(|(_, option)| option)
}

/// Edits between two words; swapping two neighbours counts as one.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 3 || a.len() > 64 {
        return usize::MAX;
    }
    let mut rows = vec![(0..=b.len()).collect::<Vec<_>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let change = rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut best = change.min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            row.push(best);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// Where an expression ends, besides a token that cannot belong to it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Until {
    EndOfLine,
    /// Like `EndOfLine`, but a line that starts with an operator word is the
    /// next statement: a field may be called `in`
    Literal,
    /// The `->` of a `when`, which may stand on the next line
    Arrow,
    /// The `|` or `=>` of a table row, which cannot
    Cell,
}

#[derive(Debug, Clone)]
pub struct Parsing {
    pub items: Vec<Item>,
    pub end: Vec<Trivia>,
    pub comments: usize,
    pub lines: Lines,
}

pub fn parse(source: &str) -> Result<Parsing, Vec<Diagnostic>> {
    let lexed = lex(source);
    let comments = lexed.tokens.iter().filter(|t| t.kind == Tok::Comment);
    let comments = comments.count();
    let mut parser = Parser {
        source,
        lines: Lines::new(source),
        tokens: lexed.tokens,
        pos: 0,
        errors: lexed.errors,
        blocks: Vec::new(),
        unclosed_at: None,
    };
    let (items, end) = parser.file();
    let lines = parser.lines;
    if parser.errors.is_empty() {
        return Ok(Parsing {
            items,
            end,
            comments,
            lines,
        });
    }
    let mut errors = parser.errors;
    errors.sort_by_key(|(span, _)| span.start);
    errors.dedup_by_key(|(span, _)| span.start);
    Err(errors
        .into_iter()
        .map(|(span, message)| lines.diagnostic(source, span, message))
        .collect())
}

struct Parser<'a> {
    source: &'a str,
    lines: Lines,
    tokens: Vec<Token>,
    pos: usize,
    errors: Vec<(Span, String)>,
    /// What each open block is called and where it starts
    blocks: Vec<(String, Span)>,
    /// The step header that showed a block was not closed
    unclosed_at: Option<usize>,
}

impl<'a> Parser<'a> {
    // ── Tokens ──────────────────────────────────────────────────────────────

    fn token(&self, ahead: usize) -> Token {
        let last = self.tokens.len() - 1;
        self.tokens[(self.pos + ahead).min(last)]
    }

    fn kind(&self) -> Tok {
        self.token(0).kind
    }

    fn slice(&self, span: Span) -> &'a str {
        &self.source[span.start..span.end]
    }

    fn text(&self, ahead: usize) -> &'a str {
        self.slice(self.token(ahead).span)
    }

    fn bump(&mut self) -> Token {
        let token = self.token(0);
        self.pos = (self.pos + 1).min(self.tokens.len() - 1);
        token
    }

    fn at(&self, symbol: &str) -> bool {
        matches!(self.kind(), Tok::Sym(s) if s == symbol)
    }

    fn eat(&mut self, symbol: &str) -> bool {
        let found = self.at(symbol);
        if found {
            self.bump();
        }
        found
    }

    fn at_word(&self, word: &str) -> bool {
        self.kind() == Tok::Word && self.text(0) == word
    }

    fn is_sym(&self, ahead: usize, symbol: &str) -> bool {
        matches!(self.token(ahead).kind, Tok::Sym(s) if s == symbol)
    }

    /// How many tokens ahead the next one is that is not a line end or comment.
    fn next_line(&self) -> usize {
        self.skipping(|kind| matches!(kind, Tok::Newline | Tok::Comment))
    }

    /// Like `next_line`, but a comment in between is not skipped: it would be lost.
    fn after_line_ends(&self) -> usize {
        self.skipping(|kind| kind == Tok::Newline)
    }

    fn skipping(&self, skip: impl Fn(Tok) -> bool) -> usize {
        self.tokens[self.pos..]
            .iter()
            .position(|t| !skip(t.kind))
            .unwrap_or(0)
    }

    // ── Errors ──────────────────────────────────────────────────────────────

    fn error<T>(&mut self, span: Span, message: impl Into<String>) -> Parsed<T> {
        self.errors.push((span, message.into()));
        Err(Reported)
    }

    /// The current token, as an error message names it.
    fn found(&self) -> String {
        match self.kind() {
            Tok::Newline | Tok::Comment => "the end of the line".to_string(),
            Tok::Eof => "the end of the file".to_string(),
            _ => {
                let text = self.text(0);
                if text.chars().count() > 40 {
                    format!("`{}…`", text.chars().take(40).collect::<String>())
                } else {
                    format!("`{text}`")
                }
            }
        }
    }

    /// Where a missing piece belongs: right after the previous token if the
    /// line or file ends here.
    fn here(&self) -> Span {
        let token = self.token(0);
        if matches!(token.kind, Tok::Newline | Tok::Comment | Tok::Eof) && self.pos > 0 {
            let end = self.tokens[self.pos - 1].span.end;
            return Span::new(end, end);
        }
        token.span
    }

    fn expected<T>(&mut self, what: &str) -> Parsed<T> {
        if self.kind() == Tok::Bad {
            return Err(Reported);
        }
        let message = format!("expected {what}, found {}", self.found());
        self.error(self.here(), message)
    }

    fn expect(&mut self, symbol: &str, what: &str) -> Parsed<()> {
        if self.eat(symbol) {
            return Ok(());
        }
        self.expected(what)
    }

    /// Skip the rest of the broken statement that began at token `start`, with
    /// any block it opens.
    fn skip_statement(&mut self, start: usize) {
        // A header inside a block means the block was not closed, except that
        // a sub-rule holds steps.
        let holds_steps = self.slice(self.tokens[start].span) == "sub_rule";
        let mut depth = 0;
        loop {
            match self.kind() {
                Tok::Eof => return,
                Tok::Newline if depth == 0 => {
                    self.bump();
                    return;
                }
                Tok::Sym("}") if depth == 0 => return,
                Tok::Sym("}") => depth -= 1,
                Tok::Sym("{") => depth += 1,
                Tok::Word
                    if depth > 0
                        && !holds_steps
                        && self.tokens[self.pos - 1].kind == Tok::Newline
                        && self.header_ahead() =>
                {
                    return
                }
                _ => {}
            }
            self.bump();
        }
    }

    // ── Lines and blocks ────────────────────────────────────────────────────

    /// Comments and blank lines before a statement.
    fn trivia(&mut self) -> Vec<Trivia> {
        let mut trivia = Vec::new();
        loop {
            match self.kind() {
                Tok::Newline => {
                    self.bump();
                    if !matches!(trivia.last(), Some(Trivia::Blank)) {
                        trivia.push(Trivia::Blank);
                    }
                }
                Tok::Comment => {
                    trivia.push(Trivia::Comment(self.text(0).to_string()));
                    self.bump();
                    if self.kind() == Tok::Newline {
                        self.bump();
                    }
                }
                _ => return trivia,
            }
        }
    }

    /// The end of a statement, with the comment behind it.
    fn end_of_line(&mut self) -> Parsed<Option<String>> {
        let comment = (self.kind() == Tok::Comment).then(|| self.text(0).to_string());
        if comment.is_some() {
            self.bump();
        }
        match self.kind() {
            Tok::Newline => {
                self.bump();
                Ok(comment)
            }
            Tok::Eof | Tok::Sym("}") => Ok(comment),
            Tok::Sym(",") => {
                let span = self.token(0).span;
                self.error(span, "remove the `,`: statements are separated by lines")
            }
            _ => self.expected("the end of the line"),
        }
    }

    fn file(&mut self) -> (Vec<Item>, Vec<Trivia>) {
        let mut items = Vec::new();
        loop {
            let before = self.trivia();
            if self.kind() == Tok::Eof {
                return (items, before);
            }
            let start = self.pos;
            match self.top_level() {
                Ok(item) => items.push(Item { before, ..item }),
                Err(Reported) => {
                    self.skip_statement(start);
                    if self.pos == start {
                        self.bump();
                    }
                }
            }
        }
    }

    fn top_level(&mut self) -> Parsed<Item> {
        if self.at("}") {
            let span = self.bump().span;
            return self.error(span, "this `}` closes nothing");
        }
        if self.at_header() {
            return self.finish(Self::header_block);
        }
        let what = one_of(TOP_LEVEL.iter().map(|w| format!("`{w}`")).collect());
        if self.kind() == Tok::Word {
            if let Some(word) = suggest(self.text(0), TOP_LEVEL) {
                let message = format!("unknown word `{}`: did you mean `{word}`?", self.text(0));
                return self.error(self.token(0).span, message);
            }
        }
        self.expected(&what)
    }

    /// Parse a node and what follows it on its last line.
    fn finish(&mut self, node: impl FnOnce(&mut Self) -> Parsed<Node>) -> Parsed<Item> {
        let start = self.pos;
        let node = node(self)?;
        let first = self.tokens[start].span;
        let span = first.to(self.tokens[self.pos.saturating_sub(1)].span);
        if self.unclosed_at == Some(self.pos) {
            // The `}` is missing, and the next block starts right here.
            return Ok(Item {
                before: Vec::new(),
                node,
                after: None,
                span,
            });
        }
        let after = match self.end_of_line() {
            Ok(after) => after,
            Err(Reported) => {
                // The statement itself is fine and stays in the tree.
                self.skip_statement(start);
                None
            }
        };
        Ok(Item {
            before: Vec::new(),
            node,
            after,
            span,
        })
    }

    /// `ruleset`, `sub_rule` or a step.
    fn header_block(&mut self) -> Parsed<Node> {
        let keyword = self.bump();
        let word = self.slice(keyword.span);
        let what = match word {
            "ruleset" => "the name of the ruleset",
            "sub_rule" => "the name of the sub-rule",
            _ => "a name for the step",
        };
        let name = self.name(what)?;
        let step = StepWord::ALL.into_iter().find(|s| s.as_str() == word);
        let title = match step {
            Some(_) if self.kind() == Tok::Str => Some(self.string()),
            _ => None,
        };
        let inside = match (word, step) {
            (_, Some(step)) => In::Step(step),
            ("ruleset", _) => In::Ruleset,
            _ => In::SubRule,
        };
        let block = self.block(inside, &format!("{word} {}", name.text))?;
        Ok(match (step, inside) {
            (Some(word), _) => Node::Step {
                word,
                id: name,
                title,
                block,
            },
            (None, In::Ruleset) => Node::Ruleset { name, block },
            (None, _) => Node::SubRule { name, block },
        })
    }

    /// Whether a top-level word stands here that is not the name of a setting
    /// or variable.
    fn at_header(&self) -> bool {
        self.kind() == Tok::Word && TOP_LEVEL.contains(&self.text(0)) && !self.is_sym(1, "=")
    }

    /// Whether a whole header stands here: `<word> <name> ["title"] {`.
    fn header_ahead(&self) -> bool {
        if !self.at_header() {
            return false;
        }
        let name = self.token(1).kind;
        let mut end = 2;
        if name == Tok::Word {
            // `credit-approval` is several tokens.
            while matches!(
                self.token(end).kind,
                Tok::Sym("-") | Tok::Word | Tok::Number
            ) {
                end += 1;
            }
            if self.token(end).kind == Tok::Str {
                end += 1;
            }
        } else if name == Tok::Str {
            // `table "x" {` inside a schema is a field with a description.
            end += usize::from(self.token(end).kind == Tok::Str);
        } else {
            return false;
        }
        self.is_sym(end, "{")
    }

    fn block(&mut self, inside: In, what: &str) -> Parsed<Block> {
        if self.blocks.len() >= MAX_BLOCKS {
            return self.error(
                self.token(0).span,
                format!("blocks are nested too deeply (at most {MAX_BLOCKS} levels)"),
            );
        }
        // Accept `{` on the next line; the formatter moves it up.
        let ahead = self.after_line_ends();
        if self.is_sym(ahead, "{") {
            self.pos += ahead;
        }
        let open = self.token(0).span;
        if !self.eat("{") {
            let _ = self.expected::<()>(&format!("`{{` after `{what}`"));
            // If the block follows anyway, its content is worth checking.
            if self.kind() != Tok::Newline || !self.at_block_content(inside) {
                return Err(Reported);
            }
        }
        self.blocks.push((what.to_string(), open));
        let block = self.block_content(inside);
        self.blocks.pop();
        block
    }

    /// Whether the next line reads like a statement of `inside`.
    fn at_block_content(&self, inside: In) -> bool {
        let ahead = self.next_line();
        let text = self.text(ahead);
        match self.token(ahead).kind {
            Tok::Sym("|" | "->") => matches!(inside, In::Step(_)),
            Tok::Word => {
                !TOP_LEVEL.contains(&text)
                    && (matches!(text, "when" | "else")
                        || inside.settings().iter().any(|(key, _)| *key == text))
            }
            _ => false,
        }
    }

    fn block_content(&mut self, inside: In) -> Parsed<Block> {
        let mut block = Block::default();
        if self.kind() == Tok::Comment {
            block.open_comment = Some(self.text(0).to_string());
            self.bump();
        }
        if self.kind() == Tok::Newline {
            self.bump();
        }
        loop {
            let before = self.trivia();
            if self.eat("}") {
                block.end = before;
                self.check_columns(&block);
                return Ok(block);
            }
            let may_hold = inside == In::SubRule && !matches!(self.text(0), "ruleset" | "sub_rule");
            if self.kind() == Tok::Eof || (self.header_ahead() && !may_hold) {
                self.report_unclosed();
                block.end = before;
                return Ok(block);
            }
            let start = self.pos;
            let item = self.finish(|p| p.statement(inside));
            match item {
                Ok(item) => block.items.push(Item { before, ..item }),
                Err(Reported) => {
                    self.skip_statement(start);
                    if self.pos == start && !self.at("}") {
                        self.bump();
                    }
                }
            }
        }
    }

    /// A block is still open where it cannot be. Said once, for the innermost.
    fn report_unclosed(&mut self) {
        if self.unclosed_at == Some(self.pos) {
            return;
        }
        self.unclosed_at = Some(self.pos);
        let Some((what, open)) = self.blocks.last().cloned() else {
            return;
        };
        let line = self.lines.line(open.start);
        let message = format!(
            "expected `}}` to close `{what}` (opened on line {line}), found {}",
            self.found()
        );
        let _ = self.error::<()>(self.token(0).span, message);
    }

    // ── Names and values ────────────────────────────────────────────────────

    /// A word or a quoted name.
    fn name(&mut self, what: &str) -> Parsed<Name> {
        let first = self.token(0);
        if first.kind == Tok::Str {
            return Ok(Name {
                text: self.string(),
                span: first.span,
            });
        }
        if first.kind != Tok::Word {
            return self.expected(what);
        }
        if let Some(rest) = self.text(0).strip_prefix('$') {
            let message =
                format!("write `{rest}` without the `$` here: `$` is only for reading a variable");
            return self.error(first.span, message);
        }
        self.bump();
        let mut span = first.span;
        // `credit-approval`: a `-` with a word or number right behind it
        while self.is_sym(0, "-")
            && self.token(0).span.start == span.end
            && matches!(self.token(1).kind, Tok::Word | Tok::Number)
            && self.token(1).span.start == self.token(0).span.end
        {
            self.bump();
            span = span.to(self.bump().span);
            while matches!(self.kind(), Tok::Word | Tok::Number)
                && self.token(0).span.start == span.end
            {
                span = span.to(self.bump().span);
            }
        }
        let text = self.slice(span).to_string();
        if !Name::is_bare(&text) {
            let message = format!("put this name in quotes: \"{text}\"");
            return self.error(span, message);
        }
        Ok(Name { text, span })
    }

    /// The content of a string token.
    fn string(&mut self) -> String {
        let token = self.bump();
        unescape(self.slice(token.span))
    }

    fn quoted(&mut self, what: &str) -> Parsed<String> {
        if self.kind() != Tok::Str {
            return self.expected(&format!("{what} in quotes"));
        }
        Ok(self.string())
    }

    /// A text the engine uses as it stands. Expressions are not evaluated here.
    fn fixed_text(&mut self, key: &str) -> Parsed<String> {
        let hint = match key {
            "message" => ": put computed values in `output`",
            _ => "",
        };
        let message = format!("`{key}` is a fixed text, not an expression{hint}");
        let token = self.token(0);
        if token.kind == Tok::Word {
            return self.error(token.span, message);
        }
        let text = self.quoted(&format!("the text of `{key}`"))?;
        match self.kind() {
            Tok::Sym(",") | Tok::Sym("}") => Ok(text),
            Tok::Sym(_) => self.error(self.token(0).span, message),
            _ => Ok(text),
        }
    }

    fn arrow_target(&mut self, after: &str) -> Parsed<Name> {
        self.expect("->", &format!("`->` and the next step after {after}"))?;
        self.name("the name of the next step")
    }

    fn expr(&mut self, until: Until, what: &str) -> Parsed<ExprText> {
        let mut expr = ExprText::default();
        let mut open: Vec<Token> = Vec::new();
        let mut ifs = 0usize;
        let mut broken = false;
        loop {
            let token = self.token(0);
            match token.kind {
                Tok::Eof => break,
                Tok::Newline | Tok::Comment => {
                    if until == Until::Cell {
                        break;
                    }
                    let ahead = self.next_line();
                    // Only a comment keeps the `->` of a `when` on its own line.
                    let to_arrow =
                        until == Until::Arrow && open.is_empty() && self.is_sym(ahead, "->");
                    if to_arrow && self.is_sym(self.after_line_ends(), "->") {
                        self.pos += ahead;
                        break;
                    }
                    let goes_on = match open.last() {
                        None if until == Until::Literal && !expr.needs_value() => false,
                        None => to_arrow || self.continues(ahead, &expr, ifs),
                        Some(bracket) => !self.starts_statement(ahead, Some(bracket.kind)),
                    };
                    if goes_on && !expr.is_empty() {
                        if token.kind == Tok::Comment {
                            expr.push_comment(self.text(0));
                        } else {
                            expr.push_break();
                        }
                        self.bump();
                        continue;
                    }
                    break;
                }
                Tok::Bad => {
                    broken = true;
                    self.bump();
                    continue;
                }
                _ => {}
            }
            let text = self.text(0);
            match token.kind {
                Tok::Sym("->" | "=>" | "|") => break,
                Tok::Sym("," | ":") if open.is_empty() => break,
                Tok::Sym(close @ (")" | "]" | "}")) => {
                    let matching = match close {
                        ")" => "(",
                        "]" => "[",
                        _ => "{",
                    };
                    match open.last() {
                        Some(top) if matches!(top.kind, Tok::Sym(s) if s == matching) => {
                            open.pop();
                        }
                        // The end of the block around the statement
                        None if close == "}" => break,
                        None => {
                            return self.error(token.span, format!("this `{close}` closes nothing"))
                        }
                        Some(_) => break,
                    }
                }
                _ if !broken && !expr.accepts(token.kind, text) => break,
                Tok::Sym("=") => {
                    return self.error(token.span, "use `==` to compare: a single `=` sets a value")
                }
                Tok::Sym("(" | "[" | "{") => open.push(token),
                Tok::Word if text == "if" && expr.needs_value() => ifs += 1,
                Tok::Word if text == "else" && !expr.needs_value() => {
                    if ifs == 0 {
                        break;
                    }
                    ifs -= 1;
                }
                _ => {}
            }
            expr.push(token.kind, text, token.span);
            self.bump();
        }
        if broken {
            return Err(Reported);
        }
        if let Some(open) = open.last().copied() {
            let text = self.slice(open.span);
            return self.error(open.span, format!("this `{text}` is never closed"));
        }
        if expr.is_empty() {
            return self.expected(what);
        }
        if let Err((span, message)) = expr.parse() {
            return self.error(span, message);
        }
        Ok(expr)
    }

    /// Whether an expression goes on with the token `ahead`, on a later line.
    fn continues(&self, ahead: usize, expr: &ExprText, ifs: usize) -> bool {
        let token = self.token(ahead);
        if expr.needs_value() {
            return !self.starts_statement(ahead, None);
        }
        match token.kind {
            Tok::Word => {
                let text = self.slice(token.span);
                match text {
                    "then" | "else" => ifs > 0,
                    // `in = 3` is the next statement.
                    "and" | "or" | "in" | "not" | "contains" => !self.is_sym(ahead + 1, "="),
                    _ => false,
                }
            }
            Tok::Sym(
                "&&" | "||" | "==" | "!=" | "<=" | ">=" | "<" | ">" | "+" | "-" | "*" | "/" | "%",
            ) => true,
            _ => false,
        }
    }

    /// Whether the token `ahead` starts a new statement or ends the block. An
    /// expression with an open `bracket` stops there instead of swallowing the
    /// rest of the file.
    fn starts_statement(&self, ahead: usize, bracket: Option<Tok>) -> bool {
        let token = self.token(ahead);
        match token.kind {
            Tok::Eof | Tok::Sym("->" | "|") => true,
            Tok::Sym("}") => bracket != Some(Tok::Sym("{")),
            Tok::Str => self.is_sym(ahead + 1, "="),
            Tok::Word => {
                self.is_sym(ahead + 1, "=")
                    || self.slice(token.span) == "when"
                    || (self.slice(token.span) == "else" && self.is_sym(ahead + 1, "->"))
            }
            _ => false,
        }
    }

    /// An expression made of literals.
    fn literal(&mut self, what: &str) -> Parsed<ExprText> {
        let expr = self.expr(Until::Literal, what)?;
        let is_constant = expr.parse().ok().as_ref().and_then(constant).is_some();
        if !is_constant {
            let message = format!("expected {what}, found the expression `{}`", expr.source());
            return self.error(expr.span(), message);
        }
        Ok(expr)
    }

    // ── Statements ──────────────────────────────────────────────────────────

    fn statement(&mut self, inside: In) -> Parsed<Node> {
        if self.kind() == Tok::Bad {
            return Err(Reported);
        }
        if self.at("/") && self.is_sym(1, "/") {
            return self.error(self.token(0).span, "a comment starts with `#`");
        }
        let assigns = self.is_sym(1, "=");
        if self.kind() == Tok::Word {
            let word = self.text(0);
            let setting = inside.settings().iter().find(|(key, _)| *key == word);
            if let (Some((key, kind)), true) = (setting, assigns) {
                return self.setting(key, *kind);
            }
            if let Some((key, content)) = inside.groups().iter().find(|(key, _)| *key == word) {
                let span = self.bump().span;
                if assigns {
                    let message = format!("`{key}` is a block: write `{key} {{ … }}` without `=`");
                    return self.error(span, message);
                }
                let block = self.block(*content, key)?;
                return Ok(Node::Group { key, block });
            }
        }
        match inside {
            In::SubRule if self.at_header() => self.header_block(),
            In::Step(StepWord::Decision) => self.decision_statement(),
            In::Step(StepWord::Action) => self.action_statement(),
            In::Step(StepWord::Table) if self.at("|") => self.row(),
            In::Step(StepWord::Table | StepWord::Run) if self.at("->") => self.next(),
            In::Schema => self.field().map(|f| Node::Field(Box::new(f))),
            In::Values | In::Variables | In::Labels => self.entry(inside),
            _ => self.unknown_statement(inside),
        }
    }

    fn unknown_statement(&mut self, inside: In) -> Parsed<Node> {
        if self.kind() == Tok::Word {
            let word = self.text(0);
            let statements: &[&str] = match inside {
                In::SubRule => &TOP_LEVEL[1..6],
                In::Step(StepWord::Decision) => &["when", "else"],
                In::Step(StepWord::Action) => &["call", "log"],
                _ => &[],
            };
            let mut known: Vec<&str> = statements.to_vec();
            known.extend(inside.settings().iter().map(|(key, _)| *key));
            known.extend(inside.groups().iter().map(|(key, _)| *key));
            if known.contains(&word) {
                // A setting without `=`
                self.bump();
                return self.expected(&format!("`=` after `{word}`"));
            }
            if let Some(known) = suggest(word, known) {
                let message = format!("unknown word `{word}`: did you mean `{known}`?");
                return self.error(self.token(0).span, message);
            }
        }
        self.expected(&inside.expected())
    }

    fn next(&mut self) -> Parsed<Node> {
        self.bump();
        Ok(Node::Next {
            target: self.name("the name of the next step")?,
        })
    }

    fn setting(&mut self, key: &'static str, kind: SettingKind) -> Parsed<Node> {
        self.bump();
        self.bump();
        let value = match kind {
            SettingKind::Text => SettingValue::Text(self.fixed_text(key)?),
            SettingKind::Name => SettingValue::Name(self.name(match key {
                "start" => "the name of the first step",
                "sub_rule" => "the name of a sub-rule",
                "hit" => "`first` or `collect`",
                "aggregate" => "`sum`, `count`, `min` or `max`",
                _ => "`continue` or `propagate_terminal`",
            })?),
            SettingKind::Bool => match self.text(0).parse() {
                Ok(value) => {
                    self.bump();
                    SettingValue::Bool(value)
                }
                Err(_) => return self.expected("`true` or `false`"),
            },
            SettingKind::Int => match self.text(0).parse() {
                Ok(value) => {
                    self.bump();
                    SettingValue::Int(value)
                }
                Err(_) => return self.expected("a whole number of milliseconds"),
            },
            SettingKind::Texts => {
                let what = "a list of texts such as `[\"a\", \"b\"]`";
                let list = self.literal(what)?;
                let texts = list.parse().ok().as_ref().and_then(constant).and_then(|v| {
                    v.as_array()?
                        .iter()
                        .map(|t| Some(t.as_str()?.to_string()))
                        .collect::<Option<Vec<String>>>()
                });
                match texts {
                    Some(texts) => SettingValue::Texts(texts),
                    None => return self.error(list.span(), format!("expected {what}")),
                }
            }
        };
        Ok(Node::Setting { key, value })
    }

    fn decision_statement(&mut self) -> Parsed<Node> {
        if self.at_word("when") {
            self.bump();
            let condition = self.expr(Until::Arrow, "a condition after `when`")?;
            let target = self.arrow_target("the condition")?;
            let label = (self.kind() == Tok::Str).then(|| self.string());
            return Ok(Node::When {
                condition,
                target,
                label,
            });
        }
        if self.at_word("else") {
            self.bump();
            let target = self.arrow_target("`else`")?;
            return Ok(Node::Else { target });
        }
        if self.at_word("default") || self.at("->") {
            return self.error(
                self.token(0).span,
                "write `else -> <step>` for the step to take when no condition holds",
            );
        }
        if self.at_word("if") {
            return self.error(
                self.token(0).span,
                "write `when <condition> -> <step>` instead of `if`",
            );
        }
        self.unknown_statement(In::Step(StepWord::Decision))
    }

    fn action_statement(&mut self) -> Parsed<Node> {
        if self.at("->") {
            return self.next();
        }
        // `call` may also be a field: `x = call and y`.
        let starts_call = |p: &Self| {
            p.at_word("call")
                && match p.token(1).kind {
                    Tok::Str => true,
                    Tok::Word => !is_infix_word(p.text(1)),
                    _ => false,
                }
        };
        if self.at_word("log") && !self.is_sym(1, "=") {
            self.bump();
            let level = LOG_LEVELS.into_iter().find(|level| self.at_word(level));
            if level.is_some() {
                self.bump();
            }
            let message = self.fixed_text("log")?;
            return Ok(Node::Log {
                level: level.map(str::to_string),
                message,
            });
        }
        if starts_call(self) {
            return self.call(None);
        }
        if !matches!(self.kind(), Tok::Word | Tok::Str) {
            return self.unknown_statement(In::Step(StepWord::Action));
        }
        let name = self.name("a variable name")?;
        if !self.at("=") {
            if let Some(word) = suggest(&name.text, ["call", "log", "description"]) {
                let message = format!("unknown word `{}`: did you mean `{word}`?", name.text);
                return self.error(name.span, message);
            }
        }
        self.expect("=", &format!("`=` after `{}`", name.text))?;
        if starts_call(self) {
            return self.call(Some(name));
        }
        let value = self.expr(Until::EndOfLine, "a value after `=`")?;
        Ok(Node::Assign { name, value })
    }

    fn call(&mut self, result: Option<Name>) -> Parsed<Node> {
        self.bump();
        let target = self.quoted("the service to call, such as \"network.http\",")?;
        let method = self.quoted("the operation after the service, such as \"GET\",")?;
        let block = match self.kind() {
            Tok::Sym("{") => Some(self.block(In::Call, "call")?),
            _ => None,
        };
        Ok(Node::Call {
            result,
            target,
            method,
            block,
        })
    }

    /// One line of a group: `name = …`.
    fn entry(&mut self, inside: In) -> Parsed<Node> {
        if !matches!(self.kind(), Tok::Word | Tok::Str) {
            return self.expected(&inside.expected());
        }
        let name = self.name("a name")?;
        self.expect("=", &format!("`=` after `{}`", name.text))?;
        match inside {
            In::Values => {
                let value = self.expr(Until::EndOfLine, "a value after `=`")?;
                Ok(Node::Entry { name, value })
            }
            In::Labels => {
                let text = self.quoted("a text")?;
                Ok(Node::Label { name, text })
            }
            _ => {
                let from = self.variable()?;
                Ok(Node::Copy { name, from })
            }
        }
    }

    /// `$score`, or a name in quotes for a variable whose name is not a word.
    fn variable(&mut self) -> Parsed<Name> {
        let what = "a variable of the sub-rule such as `$score`";
        let token = self.token(0);
        if token.kind == Tok::Str {
            return self.name(what);
        }
        if token.kind != Tok::Word || !self.text(0).starts_with('$') {
            return self.expected(what);
        }
        self.bump();
        let mut span = Span::new(token.span.start + 1, token.span.end);
        while self.token(0).span.start == span.end
            && matches!(self.kind(), Tok::Sym("-") | Tok::Word | Tok::Number)
        {
            span = span.to(self.bump().span);
        }
        let text = self.slice(span).to_string();
        if !Name::is_bare(&text) {
            return self.error(token.span, format!("expected {what}, found `${text}`"));
        }
        Ok(Name {
            text,
            span: token.span.to(span),
        })
    }

    // ── Schema fields ───────────────────────────────────────────────────────

    fn field(&mut self) -> Parsed<Field> {
        if !matches!(self.kind(), Tok::Word | Tok::Str) {
            return self.expected(&In::Schema.expected());
        }
        let name = self.name("a field name")?;
        let mut field = Field {
            name,
            ty: None,
            required: false,
            default: None,
            description: None,
            fields: None,
        };
        let what = field.name.text.clone();
        if !self.at(":") {
            // `applicant { … }`
            if self.kind() == Tok::Str {
                field.description = Some(self.string());
                if self.at(":") {
                    return self.error(
                        self.token(0).span,
                        "put the description after the type: `<field> : <type> \"<description>\"`",
                    );
                }
            }
            if !self.at("{") {
                let type_list = one_of(TYPES.iter().map(|t| t.to_string()).collect());
                return self.expected(&format!("`:` and a type ({type_list}) after `{what}`"));
            }
            field.fields = Some(self.block(In::Schema, &what)?);
            return Ok(field);
        }
        self.bump();
        let ty = self.type_expr(0)?;
        if self.at_word("required") {
            let span = self.bump().span;
            if ty.optional {
                return self.error(
                    span,
                    format!("`{what}` cannot be both `?` (may be missing) and `required`"),
                );
            }
            field.required = true;
        }
        if self.eat("=") {
            field.default = Some(self.literal("a fixed value as the default")?);
        }
        if self.kind() == Tok::Str {
            field.description = Some(self.string());
        }
        if self.at("{") {
            let mut innermost = &ty;
            while let Some(item) = &innermost.item {
                innermost = item;
            }
            if innermost.word != "object" {
                let message = format!(
                    "only an `object` has nested fields, `{what}` is a {}",
                    innermost.word
                );
                return self.error(self.token(0).span, message);
            }
            field.fields = Some(self.block(In::Schema, &what)?);
        }
        field.ty = Some(ty);
        Ok(field)
    }

    fn type_expr(&mut self, depth: usize) -> Parsed<TypeExpr> {
        let type_list = one_of(TYPES.iter().map(|t| format!("`{t}`")).collect());
        if self.kind() != Tok::Word {
            return self.expected(&format!("a type: {type_list}"));
        }
        let word = self.text(0);
        if !TYPES.contains(&word) {
            let same = match word {
                "int" | "integer" | "float" | "double" | "long" => Some("number"),
                "bool" => Some("boolean"),
                "str" | "text" => Some("string"),
                "money" => Some("decimal"),
                "list" => Some("array"),
                "map" | "dict" => Some("object"),
                other => suggest(other, TYPES),
            };
            let message = match same {
                Some(same) => format!("`{word}` is not a type: did you mean `{same}`?"),
                None => format!("`{word}` is not a type: expected {type_list}"),
            };
            return self.error(self.token(0).span, message);
        }
        self.bump();
        let optional = self.eat("?");
        let mut item = None;
        if word == "array" && self.at_word("of") {
            self.bump();
            if depth >= MAX_BLOCKS {
                return self.error(self.token(0).span, "arrays are nested too deeply");
            }
            item = Some(Box::new(self.type_expr(depth + 1)?));
        }
        Ok(TypeExpr {
            word: word.to_string(),
            optional,
            item,
        })
    }

    // ── Tables ──────────────────────────────────────────────────────────────

    /// A row. The first one of a table is its header.
    fn row(&mut self) -> Parsed<Node> {
        if let Some(span) = self.separator_line() {
            return self.error(
                span,
                "remove this line: a table has no separator under its header",
            );
        }
        let is_header = self.is_first_row();
        self.bump();
        if is_header {
            return self.header_row();
        }
        if self.at_word("else") && matches!(self.token(1).kind, Tok::Sym("=>" | "|")) {
            self.bump();
            if !self.at("=>") {
                return self.error(
                    self.token(0).span,
                    "`else` stands for all input columns: write `| else => …`",
                );
            }
            self.bump();
            return Ok(Node::Row {
                input: RowInput::Else,
                outputs: self.output_cells()?,
            });
        }
        let mut cells = Vec::new();
        if !self.eat("=>") {
            loop {
                cells.push(self.input_cell()?);
                if self.eat("=>") {
                    break;
                }
                self.expect("|", "`|` or `=>` after the cell")?;
            }
        }
        Ok(Node::Row {
            input: RowInput::Cells(cells),
            outputs: self.output_cells()?,
        })
    }

    /// Every row has one cell per column of the header.
    fn check_columns(&mut self, block: &Block) {
        let Some((inputs, outputs)) = block.items.iter().find_map(|item| match &item.node {
            Node::Header { inputs, outputs } => Some((inputs, outputs)),
            _ => None,
        }) else {
            return;
        };
        let inputs: Vec<String> = inputs.iter().map(ExprText::source).collect();
        let outputs: Vec<&str> = outputs.iter().map(|o| o.text.as_str()).collect();
        for item in &block.items {
            let Node::Row {
                input,
                outputs: row,
            } = &item.node
            else {
                continue;
            };
            if let RowInput::Cells(cells) = input {
                if cells.len() != inputs.len() {
                    let message = column_mismatch("before", cells.len(), &inputs);
                    self.errors.push((item.span, message));
                    continue;
                }
            }
            if row.len() != outputs.len() {
                let message = column_mismatch("after", row.len(), &outputs);
                self.errors.push((item.span, message));
            }
        }
    }

    fn is_first_row(&self) -> bool {
        let start = self.blocks.last().map_or(0, |(_, open)| open.start);
        !self.tokens[..self.pos]
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, t)| t.span.start > start)
            .any(|(i, t)| t.kind == Tok::Sym("|") && self.tokens[i - 1].kind == Tok::Newline)
    }

    /// `| --- | --- |`, as Markdown tables have it.
    fn separator_line(&self) -> Option<Span> {
        let end = (0..).find(|i| {
            matches!(
                self.token(*i).kind,
                Tok::Newline | Tok::Comment | Tok::Eof | Tok::Sym("}")
            )
        })?;
        let first = self.token(0).span;
        let line = first.to(self.token(end.saturating_sub(1)).span);
        let text = self.slice(line);
        let dashes = text.contains("--");
        let only = text
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | '=' | '>' | ' ' | '\t'));
        (dashes && only).then_some(line)
    }

    fn header_row(&mut self) -> Parsed<Node> {
        let mut inputs = Vec::new();
        if !self.eat("=>") {
            loop {
                inputs.push(self.expr(Until::Cell, "an input column")?);
                if self.eat("=>") {
                    break;
                }
                self.expect("|", "`|` or `=>` after the input column")?;
            }
        }
        let mut outputs = Vec::new();
        loop {
            outputs.push(self.name("the name of an output variable")?);
            self.expect("|", "`|` after the output column")?;
            if self.row_ends() {
                return Ok(Node::Header { inputs, outputs });
            }
        }
    }

    fn row_ends(&self) -> bool {
        matches!(
            self.kind(),
            Tok::Newline | Tok::Comment | Tok::Eof | Tok::Sym("}")
        )
    }

    fn output_cells(&mut self) -> Parsed<Vec<ExprText>> {
        let mut cells = Vec::new();
        loop {
            if self.at("=") {
                return self.error(
                    self.token(0).span,
                    "write the value or expression without `=`",
                );
            }
            cells.push(self.expr(Until::Cell, "a value")?);
            self.expect("|", "`|` after the cell")?;
            if self.row_ends() {
                return Ok(cells);
            }
        }
    }

    fn input_cell(&mut self) -> Parsed<Cell> {
        let token = self.token(0);
        let ends = |t: Tok| matches!(t, Tok::Sym("|" | "=>"));
        match token.kind {
            Tok::Sym("-" | "*") if ends(self.token(1).kind) => {
                self.bump();
                return Ok(Cell::Any);
            }
            Tok::Sym("|" | "=>" | "||") => {
                return self.error(
                    token.span,
                    "this cell is empty: write `-` where any value matches",
                );
            }
            Tok::Sym(op @ ("==" | "!=" | "<=" | ">=" | "<" | ">")) => {
                self.bump();
                let value = self.expr(Until::Cell, &format!("a value after `{op}`"))?;
                return Ok(Cell::Compare(op, value));
            }
            Tok::Sym("=") => {
                return self.error(
                    token.span,
                    "write the value itself, `== <expression>`, or `when <condition>`",
                );
            }
            Tok::Word if self.at_word("when") => {
                self.bump();
                let condition = self.expr(Until::Cell, "a condition after `when`")?;
                return Ok(Cell::When(condition));
            }
            Tok::Word if self.at_word("in") || (self.at_word("not") && self.text(1) == "in") => {
                let negated = self.at_word("not");
                self.pos += 1 + usize::from(negated);
                let list = self.expr(Until::Cell, "a list after `in`")?;
                return Ok(Cell::In { negated, list });
            }
            _ => {}
        }
        if let Some(range) = self.range() {
            return Ok(range);
        }
        let value = self.expr(Until::Cell, "a value")?;
        if value.parse().ok().as_ref().and_then(constant).is_none() {
            let text = value.source();
            let message = if token.kind == Tok::Word && Name::is_bare(&text) {
                format!(
                    "put a text in quotes: \"{text}\". To compare with a field, write `== {text}`"
                )
            } else {
                format!("write `== {text}` to compare with an expression, or `when <condition>` to test one")
            };
            return self.error(value.span(), message);
        }
        Ok(Cell::Value(value))
    }

    /// `18..65`, `-5..5`
    fn range(&mut self) -> Option<Cell> {
        let bound = |p: &Self, at: usize| -> Option<(String, usize)> {
            let minus = p.is_sym(at, "-");
            let at = at + usize::from(minus);
            (p.token(at).kind == Tok::Number).then(|| {
                let sign = if minus { "-" } else { "" };
                (format!("{sign}{}", p.text(at)), at + 1)
            })
        };
        let (low, next) = bound(self, 0)?;
        if !self.is_sym(next, "..") {
            return None;
        }
        let (high, end) = bound(self, next + 1)?;
        self.pos += end;
        Some(Cell::Range(low, high))
    }
}

fn column_mismatch<S: AsRef<str>>(side: &str, found: usize, columns: &[S]) -> String {
    let names: Vec<&str> = columns.iter().map(AsRef::as_ref).collect();
    let cells = if found == 1 { "cell" } else { "cells" };
    format!(
        "this row has {found} {cells} {side} the `=>`, expected {} ({})",
        columns.len(),
        names.join(" | ")
    )
}

/// The content of a quoted string, with the escapes of the expression parser.
fn unescape(literal: &str) -> String {
    let inner = &literal[1..literal.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(c @ ('\\' | '"' | '\'')) => out.push(c),
            Some(c) => out.extend(['\\', c]),
            None => {}
        }
    }
    out
}
