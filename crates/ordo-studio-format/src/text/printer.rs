//! Writes a syntax tree as text. The output only depends on the tree, and
//! reading it back gives the same tree, so formatting twice changes nothing.

use super::expr_source::quote;
use super::expr_text::ExprText;
use super::syntax::*;
use super::width::{display_width, pad};

/// A block with one short statement stays on one line up to this width.
const INLINE_WIDTH: usize = 80;
/// Conditions longer than this do not push the arrows of their neighbours out.
const ARROW_WIDTH: usize = 80;

pub fn print(items: &[Item], end: &[Trivia]) -> String {
    let mut out = String::new();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let skip = item
            .before
            .iter()
            .take_while(|t| **t == Trivia::Blank)
            .count();
        trivia(&mut out, &item.before[skip..], 0);
        statement(&mut out, item, &node(&item.node, 0), 0);
    }
    let end = trim_blank(end);
    if !end.is_empty() && !items.is_empty() {
        out.push('\n');
    }
    trivia(&mut out, end, 0);
    out
}

fn trim_blank(mut trivia: &[Trivia]) -> &[Trivia] {
    while let [Trivia::Blank, rest @ ..] | [rest @ .., Trivia::Blank] = trivia {
        trivia = rest;
    }
    trivia
}

fn trivia(out: &mut String, trivia: &[Trivia], indent: usize) {
    for piece in trivia {
        if let Trivia::Comment(text) = piece {
            out.push_str(&" ".repeat(indent));
            out.push_str(text);
        }
        out.push('\n');
    }
}

fn statement(out: &mut String, item: &Item, text: &str, indent: usize) {
    out.push_str(&" ".repeat(indent));
    out.push_str(text);
    if let Some(comment) = &item.after {
        out.push_str("  ");
        out.push_str(comment);
    }
    out.push('\n');
}

pub fn name(name: &Name) -> String {
    if Name::is_bare(&name.text) {
        name.text.clone()
    } else {
        quote(&name.text)
    }
}

/// Statements whose columns are lined up with their neighbours'.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    No,
    Equals,
    Arrow,
    Field,
    Table,
}

fn alignment(node: &Node) -> Align {
    match node {
        Node::Setting { .. }
        | Node::Assign { .. }
        | Node::Entry { .. }
        | Node::Copy { .. }
        | Node::Label { .. } => Align::Equals,
        Node::When { .. } | Node::Else { .. } => Align::Arrow,
        Node::Field(field) if field.fields.is_none() => Align::Field,
        Node::Header { .. } | Node::Row { .. } => Align::Table,
        _ => Align::No,
    }
}

/// The `{ … }` part, starting at the `{`.
fn block(content: &Block, indent: usize, head_width: usize, may_inline: bool) -> String {
    if content.items.is_empty() && content.end.is_empty() && content.open_comment.is_none() {
        return "{}".to_string();
    }
    if may_inline {
        if let Some(text) = inline(content) {
            if indent + head_width + display_width(&text) <= INLINE_WIDTH {
                return text;
            }
        }
    }
    let inner = indent + 2;
    let mut out = String::from("{");
    if let Some(comment) = &content.open_comment {
        out.push_str("  ");
        out.push_str(comment);
    }
    out.push('\n');

    let items = &content.items;
    let table = table_rows(items);
    let mut start = 0;
    while start < items.len() {
        let kind = alignment(&items[start].node);
        // Neighbours are statements of one kind without a blank line between.
        let length = match kind {
            Align::No => 1,
            _ => items[start..]
                .iter()
                .enumerate()
                .take_while(|(i, item)| {
                    alignment(&item.node) == kind
                        && (*i == 0 || !item.before.contains(&Trivia::Blank))
                })
                .count(),
        };
        let run = &items[start..start + length];
        let lines = match kind {
            Align::Table => table[start..start + length].to_vec(),
            _ => lines(run, kind, inner),
        };
        for (i, (item, line)) in run.iter().zip(lines).enumerate() {
            let before = match &item.before[..] {
                [Trivia::Blank, rest @ ..] if start + i == 0 => rest,
                before => before,
            };
            trivia(&mut out, before, inner);
            statement(&mut out, item, &line, inner);
        }
        start += length;
    }
    let end = match &content.end[..] {
        [rest @ .., Trivia::Blank] => rest,
        end => end,
    };
    let end = if items.is_empty() {
        trim_blank(end)
    } else {
        end
    };
    trivia(&mut out, end, inner);
    out.push_str(&" ".repeat(indent));
    out.push('}');
    out
}

/// `{ reason = "age" }`
fn inline(content: &Block) -> Option<String> {
    let [item] = &content.items[..] else {
        return None;
    };
    let plain = content.open_comment.is_none()
        && item.after.is_none()
        && !content
            .end
            .iter()
            .chain(&item.before)
            .any(|t| matches!(t, Trivia::Comment(_)));
    let single = match &item.node {
        Node::Field(field) => field.fields.is_none(),
        Node::Entry { .. } | Node::Copy { .. } | Node::Label { .. } => true,
        _ => false,
    };
    if !plain || !single {
        return None;
    }
    let text = node(&item.node, 0);
    (!text.contains('\n')).then(|| format!("{{ {text} }}"))
}

fn lines(run: &[Item], kind: Align, indent: usize) -> Vec<String> {
    match kind {
        Align::Equals => {
            let keys: Vec<String> = run.iter().map(|item| key(&item.node)).collect();
            let width = keys.iter().map(|k| display_width(k)).max().unwrap_or(0);
            keys.iter()
                .zip(run)
                .map(|(key, item)| format!("{} = {}", pad(key, width), value(&item.node, indent)))
                .collect()
        }
        Align::Arrow => columns(run.iter().map(|item| branch(&item.node, indent)).collect()),
        Align::Field => columns(
            run.iter()
                .map(|item| match &item.node {
                    Node::Field(field) => field_columns(field),
                    _ => Vec::new(),
                })
                .collect(),
        ),
        Align::No | Align::Table => run.iter().map(|item| node(&item.node, indent)).collect(),
    }
}

/// Pad each column to its widest cell. A cell only widens its column if
/// something follows it on the line.
fn columns(rows: Vec<Vec<String>>) -> Vec<String> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let follows = |row: &[String], i: usize| row[i + 1..].iter().any(|cell| !cell.is_empty());
    let widths: Vec<usize> = (0..count)
        .map(|i| {
            rows.iter()
                .filter(|row| i < row.len() && follows(row, i))
                .map(|row| match row[i].contains('\n') {
                    true => 0,
                    false => display_width(&row[i]),
                })
                .filter(|width| i > 0 || *width <= ARROW_WIDTH)
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|row| {
            let mut line = String::new();
            for (i, cell) in row.iter().enumerate() {
                if !follows(row, i) {
                    line.push_str(cell);
                    break;
                }
                if widths[i] == 0 && cell.is_empty() {
                    continue;
                }
                line.push_str(&pad(cell, if cell.contains('\n') { 0 } else { widths[i] }));
                line.push(' ');
            }
            line
        })
        .collect()
}

/// The left side of a `key = value` line.
fn key(node: &Node) -> String {
    match node {
        Node::Setting { key, .. } => key.to_string(),
        Node::Assign { name, .. } => variable(name),
        Node::Entry { name: n, .. } | Node::Copy { name: n, .. } | Node::Label { name: n, .. } => {
            name(n)
        }
        _ => String::new(),
    }
}

/// A variable an action sets. `description` without quotes is the step's own.
fn variable(n: &Name) -> String {
    match n.text.as_str() {
        "description" => quote(&n.text),
        _ => name(n),
    }
}

fn value(node: &Node, indent: usize) -> String {
    match node {
        Node::Setting { value, .. } => match value {
            SettingValue::Text(text) => quote(text),
            SettingValue::Name(n) => name(n),
            SettingValue::Bool(value) => value.to_string(),
            SettingValue::Int(value) => value.to_string(),
            SettingValue::Texts(texts) => {
                let texts: Vec<String> = texts.iter().map(|t| quote(t)).collect();
                format!("[{}]", texts.join(", "))
            }
        },
        Node::Assign { value, .. } | Node::Entry { value, .. } => value.print(indent),
        Node::Copy { from, .. } if Name::is_bare(&from.text) => format!("${}", from.text),
        Node::Copy { from, .. } => quote(&from.text),
        Node::Label { text, .. } => quote(text),
        _ => String::new(),
    }
}

fn branch(node: &Node, indent: usize) -> Vec<String> {
    match node {
        Node::When {
            condition,
            target,
            label,
        } => {
            let mut when = format!("when {}", condition.print(indent));
            if condition.ends_with_comment() {
                // `columns` adds the last space before the arrow.
                when.push('\n');
                when.push_str(&" ".repeat(indent + 1));
            }
            vec![
                when,
                format!("-> {}", name(target)),
                label.as_deref().map(quote).unwrap_or_default(),
            ]
        }
        Node::Else { target } => vec!["else".to_string(), format!("-> {}", name(target))],
        _ => Vec::new(),
    }
}

fn field_columns(field: &Field) -> Vec<String> {
    let ty = field.ty.as_ref().map(type_expr).unwrap_or_default();
    let required = if field.required { " required" } else { "" };
    let default = field.default.as_ref();
    vec![
        name(&field.name),
        format!(": {ty}{required}"),
        default
            .map(|d| format!("= {}", d.source()))
            .unwrap_or_default(),
        field.description.as_deref().map(quote).unwrap_or_default(),
    ]
}

fn type_expr(ty: &TypeExpr) -> String {
    let optional = if ty.optional { "?" } else { "" };
    match &ty.item {
        Some(item) => format!("{}{optional} of {}", ty.word, type_expr(item)),
        None => format!("{}{optional}", ty.word),
    }
}

/// A node on its own, without lining it up with its neighbours.
fn node(item: &Node, indent: usize) -> String {
    let with_block = |head: String, content: &Block, may_inline: bool| {
        let width = display_width(&head) + 1;
        format!("{head} {}", block(content, indent, width, may_inline))
    };
    match item {
        // Callers use the name of a ruleset, so it reads as a text.
        Node::Ruleset { name: n, block } => {
            with_block(format!("ruleset {}", quote(&n.text)), block, false)
        }
        Node::SubRule { name: n, block } => {
            with_block(format!("sub_rule {}", name(n)), block, false)
        }
        Node::Step {
            word,
            id,
            title,
            block,
        } => {
            let title = title.as_deref().map(|t| format!(" {}", quote(t)));
            let head = format!(
                "{} {}{}",
                word.as_str(),
                name(id),
                title.unwrap_or_default()
            );
            with_block(head, block, false)
        }
        Node::Group { key, block } => with_block(key.to_string(), block, true),
        Node::Setting { .. }
        | Node::Assign { .. }
        | Node::Entry { .. }
        | Node::Copy { .. }
        | Node::Label { .. } => format!("{} = {}", key(item), value(item, indent)),
        Node::When { .. } | Node::Else { .. } => columns(vec![branch(item, indent)]).remove(0),
        Node::Next { target } => format!("-> {}", name(target)),
        Node::Call {
            result,
            target,
            method,
            block,
        } => {
            let result = result.as_ref().map(|r| format!("{} = ", variable(r)));
            let head = format!(
                "{}call {} {}",
                result.unwrap_or_default(),
                quote(target),
                quote(method)
            );
            match block {
                Some(block) => with_block(head, block, false),
                None => head,
            }
        }
        Node::Log { level, message } => {
            let level = level.as_deref().map(|l| format!("{l} "));
            format!("log {}{}", level.unwrap_or_default(), quote(message))
        }
        Node::Field(field) => {
            let mut head = columns(vec![match field.ty {
                Some(_) => field_columns(field),
                None => vec![
                    name(&field.name),
                    field.description.as_deref().map(quote).unwrap_or_default(),
                ],
            }])
            .remove(0);
            if let Some(fields) = &field.fields {
                head = with_block(head, fields, true);
            }
            head
        }
        Node::Header { .. } | Node::Row { .. } => table_rows(&[Item::new(item.clone())]).remove(0),
    }
}

fn cell(cell: &Cell) -> String {
    match cell {
        Cell::Any => "-".to_string(),
        Cell::Value(value) => value.source(),
        Cell::Compare(op, value) => format!("{op} {}", value.source()),
        Cell::Range(low, high) => format!("{low}..{high}"),
        Cell::In { negated, list } => {
            let not = if *negated { "not " } else { "" };
            format!("{not}in {}", list.source())
        }
        Cell::When(condition) => format!("when {}", condition.source()),
    }
}

/// The cells of a header or a row, before they are lined up.
struct RowText {
    /// `None` for `else`, which stands in for all input columns
    input: Option<Vec<String>>,
    output: Vec<String>,
}

fn row_text(node: &Node) -> Option<RowText> {
    let sources = |cells: &[ExprText]| cells.iter().map(ExprText::source).collect();
    match node {
        Node::Header { inputs, outputs } => Some(RowText {
            input: Some(sources(inputs)),
            output: outputs.iter().map(name).collect(),
        }),
        Node::Row { input, outputs } => Some(RowText {
            input: match input {
                RowInput::Cells(cells) => Some(cells.iter().map(cell).collect()),
                RowInput::Else => None,
            },
            output: sources(outputs),
        }),
        _ => None,
    }
}

/// The width of each column.
fn widths<'a>(rows: impl Iterator<Item = &'a Vec<String>>) -> Vec<usize> {
    let mut widths = Vec::new();
    for row in rows {
        widths.resize(widths.len().max(row.len()), 0);
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = display_width(cell).max(*width);
        }
    }
    widths
}

fn join(cells: &[String], widths: &[usize]) -> String {
    let cells: Vec<String> = cells.iter().zip(widths).map(|(c, w)| pad(c, *w)).collect();
    cells.join(" | ")
}

/// The lines of a table, by position in `items`; other statements are empty.
fn table_rows(items: &[Item]) -> Vec<String> {
    let rows: Vec<Option<RowText>> = items.iter().map(|item| row_text(&item.node)).collect();
    let input_widths = widths(rows.iter().flatten().filter_map(|row| row.input.as_ref()));
    let output_widths = widths(rows.iter().flatten().map(|row| &row.output));
    let inputs: Vec<String> = rows
        .iter()
        .map(|row| match row {
            Some(RowText { input: None, .. }) => "else".to_string(),
            Some(RowText { input: Some(c), .. }) => join(c, &input_widths),
            None => String::new(),
        })
        .collect();
    let input_width = inputs.iter().map(|i| display_width(i)).max().unwrap_or(0);
    rows.iter()
        .zip(&inputs)
        .map(|(row, input)| match row {
            Some(row) => {
                let gap = if input_width == 0 { "" } else { " " };
                let input = pad(input, input_width);
                format!("| {input}{gap}=> {} |", join(&row.output, &output_widths))
            }
            None => String::new(),
        })
        .collect()
}
