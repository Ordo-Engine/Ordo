//! The syntax tree of a `.ordo` file.
//!
//! It keeps what the formatter needs and the Studio model does not have:
//! comments, blank lines and the line breaks inside expressions.

use super::diagnostic::Span;
use super::expr_text::ExprText;

/// What stands on the lines before a statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trivia {
    Blank,
    /// With its `#`
    Comment(String),
}

/// A statement or block together with its comments.
#[derive(Debug, Clone)]
pub struct Item {
    pub before: Vec<Trivia>,
    pub node: Node,
    /// Comment at the end of the last line
    pub after: Option<String>,
    pub span: Span,
}

impl Item {
    pub fn new(node: Node) -> Self {
        Self {
            before: Vec::new(),
            node,
            after: None,
            span: Span::default(),
        }
    }

    /// The same statement with a blank line above it.
    pub fn apart(mut self) -> Self {
        self.before.insert(0, Trivia::Blank);
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct Block {
    /// Comment after the `{`
    pub open_comment: Option<String>,
    pub items: Vec<Item>,
    /// Comments before the `}`
    pub end: Vec<Trivia>,
}

impl Block {
    pub fn of(nodes: impl IntoIterator<Item = Node>) -> Self {
        Self {
            items: nodes.into_iter().map(Item::new).collect(),
            ..Self::default()
        }
    }
}

/// A name, written as a word or in quotes.
#[derive(Debug, Clone, Default)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

impl Name {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            span: Span::default(),
        }
    }

    /// Whether `s` can be written without quotes: a letter or `_`, then
    /// letters, digits, `_`, and `-` between two of them.
    pub fn is_bare(s: &str) -> bool {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        !s.starts_with(|c: char| !c.is_alphabetic() && c != '_')
            && !s.is_empty()
            && s.split('-')
                .all(|part| !part.is_empty() && part.chars().all(word))
    }
}

/// Words that open a block describing a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepWord {
    Decision,
    Action,
    Table,
    Run,
    Result,
}

impl StepWord {
    pub const ALL: [StepWord; 5] = [
        Self::Decision,
        Self::Action,
        Self::Table,
        Self::Run,
        Self::Result,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Action => "action",
            Self::Table => "table",
            Self::Run => "run",
            Self::Result => "result",
        }
    }
}

/// A `key = value` line with a fixed meaning.
#[derive(Debug, Clone)]
pub enum SettingValue {
    Text(String),
    Name(Name),
    Bool(bool),
    Int(u64),
    Texts(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct TypeExpr {
    pub word: String,
    pub optional: bool,
    /// `array of <item>`
    pub item: Option<Box<TypeExpr>>,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: Name,
    /// `None` for the short form `name { … }`
    pub ty: Option<TypeExpr>,
    /// The word `required`, only needed next to a default
    pub required: bool,
    pub default: Option<ExprText>,
    pub description: Option<String>,
    pub fields: Option<Block>,
}

/// An input cell of a table.
#[derive(Debug, Clone)]
pub enum Cell {
    /// `-`
    Any,
    /// `"gold"`, `18`, `["a", "b"]`
    Value(ExprText),
    /// `>= 18`
    Compare(&'static str, ExprText),
    /// `18..65`
    Range(String, String),
    /// `in [...]`, `not in [...]`
    In { negated: bool, list: ExprText },
    /// `when <condition>`
    When(ExprText),
}

#[derive(Debug, Clone)]
pub enum RowInput {
    Cells(Vec<Cell>),
    Else,
}

#[derive(Debug, Clone)]
pub enum Node {
    Ruleset {
        name: Name,
        block: Block,
    },
    Step {
        word: StepWord,
        id: Name,
        title: Option<String>,
        block: Block,
    },
    SubRule {
        name: Name,
        block: Block,
    },
    /// `input { … }`, `output { … }`, `params { … }`, `metadata { … }`
    Group {
        key: &'static str,
        block: Block,
    },
    Setting {
        key: &'static str,
        value: SettingValue,
    },
    /// Sets a variable in an action
    Assign {
        name: Name,
        value: ExprText,
    },
    /// The same line in `output`, `input` or `params`
    Entry {
        name: Name,
        value: ExprText,
    },
    /// `risk = $score`: copies a variable of a sub-rule
    Copy {
        name: Name,
        from: Name,
    },
    /// `owner = "risk team"`
    Label {
        name: Name,
        text: String,
    },
    When {
        condition: ExprText,
        target: Name,
        label: Option<String>,
    },
    Else {
        target: Name,
    },
    Next {
        target: Name,
    },
    Call {
        result: Option<Name>,
        target: String,
        method: String,
        block: Option<Block>,
    },
    Log {
        level: Option<String>,
        message: String,
    },
    Header {
        inputs: Vec<ExprText>,
        outputs: Vec<Name>,
    },
    Row {
        input: RowInput,
        outputs: Vec<ExprText>,
    },
    Field(Box<Field>),
}
