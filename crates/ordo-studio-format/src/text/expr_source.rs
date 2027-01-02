//! Writes an engine expression as source text.

use std::collections::BTreeMap;

use ordo_core::{
    context::Value,
    expr::{BinaryOp, Expr, UnaryOp},
};
use serde_json::Value as Json;

use super::expr_text::ExprText;

/// The text of an expression, or why it cannot be written.
pub fn expr_to_text(expr: &Expr) -> Result<ExprText, String> {
    let source = write(expr, 0)?;
    // Names the expression parser would read differently (a field called `in`,
    // `items[0]`) are found by reading the text back.
    ExprText::from_source(&source)
        .filter(|text| {
            text.parse()
                .is_ok_and(|read| fold(read) == fold(expr.clone()))
        })
        .ok_or_else(|| format!("`{source}` cannot be written as an expression"))
}

/// Binding strength, as in `ordo_core`'s expression parser.
const IF: u8 = 0;
const UNARY: u8 = 7;
const PRIMARY: u8 = 8;

/// `min` is the binding strength the surrounding text needs.
fn write(expr: &Expr, min: u8) -> Result<String, String> {
    let list = |items: &[Expr]| -> Result<String, String> {
        let items: Result<Vec<_>, _> = items.iter().map(|e| write(e, 0)).collect();
        Ok(items?.join(", "))
    };
    let (text, strength) = match expr {
        Expr::Literal(value) => {
            let text = literal(value)?;
            let strength = if text.starts_with('-') {
                UNARY
            } else {
                PRIMARY
            };
            (text, strength)
        }
        Expr::Field(path) => (path.clone(), PRIMARY),
        Expr::Binary { op, left, right } => {
            let strength = op.precedence();
            // `in`, `not in` and `contains` do not chain.
            let chains = !matches!(op, BinaryOp::In | BinaryOp::NotIn | BinaryOp::Contains);
            let left_min = strength + u8::from(!chains);
            // Mixed `&&` and `||` are easier to read with parentheses.
            let side = |e: &Expr, min: u8| match e {
                Expr::Binary {
                    op: BinaryOp::And, ..
                } if *op == BinaryOp::Or => write(e, PRIMARY),
                _ => write(e, min),
            };
            let text = format!(
                "{} {} {}",
                side(left, left_min)?,
                symbol(*op),
                side(right, strength + 1)?
            );
            (text, strength)
        }
        Expr::Unary { op, operand } => {
            let sign = match op {
                UnaryOp::Not => "!",
                UnaryOp::Neg => "-",
            };
            (format!("{sign}{}", write(operand, UNARY)?), UNARY)
        }
        Expr::Call { name, args } => (format!("{name}({})", list(args)?), PRIMARY),
        Expr::Coalesce(args) => (format!("coalesce({})", list(args)?), PRIMARY),
        Expr::Exists(path) => {
            let plain = path
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
                && !path.starts_with(|c: char| c.is_numeric() || c == '.');
            let path = if plain { path.clone() } else { quote(path) };
            (format!("exists({path})"), PRIMARY)
        }
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => (
            format!(
                "if {} then {} else {}",
                write(condition, IF + 1)?,
                write(then_branch, IF + 1)?,
                write(else_branch, IF)?
            ),
            IF,
        ),
        Expr::Array(items) => (format!("[{}]", list(items)?), PRIMARY),
        Expr::Object(entries) => {
            let entries: Result<Vec<_>, String> = entries
                .iter()
                .map(|(key, value)| Ok(format!("{}: {}", quote(key), write(value, 0)?)))
                .collect();
            (format!("{{{}}}", entries?.join(", ")), PRIMARY)
        }
    };
    Ok(if strength < min {
        format!("({text})")
    } else {
        text
    })
}

fn symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
        BinaryOp::In => "in",
        BinaryOp::NotIn => "not in",
        BinaryOp::Contains => "contains",
    }
}

/// A string literal the expression parser reads back as `s`.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn literal(value: &Value) -> Result<String, String> {
    let json = serde_json::to_value(value).map_err(|e| e.to_string())?;
    json_literal(&json)
}

/// A JSON value as an expression.
pub fn json_literal(value: &Json) -> Result<String, String> {
    Ok(match value {
        Json::Null => "null".to_string(),
        Json::Bool(b) => b.to_string(),
        Json::String(s) => quote(s),
        Json::Number(n) => match (n.as_i64(), n.as_f64()) {
            // The parser reads the digits before it applies the minus.
            (Some(i64::MIN), _) => {
                return Err(format!("the number {n} is too large for an expression"))
            }
            (Some(i), _) => i.to_string(),
            (None, Some(f)) if n.is_f64() => {
                // Not in the form 1e300, which the expression parser lacks.
                let digits = f.to_string();
                if digits.contains('.') {
                    digits
                } else {
                    format!("{digits}.0")
                }
            }
            _ => return Err(format!("the number {n} is too large for an expression")),
        },
        Json::Array(items) => {
            let items: Result<Vec<_>, _> = items.iter().map(json_literal).collect();
            format!("[{}]", items?.join(", "))
        }
        Json::Object(map) => {
            let sorted: BTreeMap<_, _> = map.iter().collect();
            let entries: Result<Vec<_>, String> = sorted
                .into_iter()
                .map(|(k, v)| Ok(format!("{}: {}", quote(k), json_literal(v)?)))
                .collect();
            format!("{{{}}}", entries?.join(", "))
        }
    })
}

/// The value of an expression made of literals only, as JSON.
pub fn constant(expr: &Expr) -> Option<Json> {
    match fold(expr.clone()) {
        Expr::Literal(value) => serde_json::to_value(value).ok(),
        _ => None,
    }
}

/// Write literals one way: text has no literal for a negative number, an array
/// or an object, only expressions that make one.
pub fn fold(expr: Expr) -> Expr {
    let all = |items: Vec<Expr>| -> Vec<Expr> { items.into_iter().map(fold).collect() };
    let boxed = |e: Box<Expr>| Box::new(fold(*e));
    match expr {
        Expr::Unary {
            op: UnaryOp::Neg,
            operand,
        } => match fold(*operand) {
            Expr::Literal(Value::Int(i)) if i != i64::MIN => Expr::literal(-i),
            Expr::Literal(Value::Float(f)) => Expr::literal(-f),
            operand => Expr::unary(UnaryOp::Neg, operand),
        },
        Expr::Array(items) => {
            let items = all(items);
            let values: Option<Vec<Value>> = items.iter().map(literal_value).collect();
            values.map_or(Expr::Array(items), |v| Expr::Literal(Value::Array(v)))
        }
        Expr::Object(entries) => {
            let entries: Vec<(String, Expr)> =
                entries.into_iter().map(|(k, v)| (k, fold(v))).collect();
            let values: Option<std::collections::HashMap<String, Value>> = entries
                .iter()
                .map(|(k, v)| Some((k.clone(), literal_value(v)?)))
                .collect();
            match values {
                Some(values) if values.len() == entries.len() => {
                    Expr::Literal(Value::object(values))
                }
                _ => Expr::Object(entries),
            }
        }
        Expr::Unary { op, operand } => Expr::unary(op, fold(*operand)),
        Expr::Binary { op, left, right } => Expr::Binary {
            op,
            left: boxed(left),
            right: boxed(right),
        },
        Expr::Call { name, args } => Expr::Call {
            name,
            args: all(args),
        },
        Expr::Coalesce(args) => Expr::Coalesce(all(args)),
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => Expr::Conditional {
            condition: boxed(condition),
            then_branch: boxed(then_branch),
            else_branch: boxed(else_branch),
        },
        other => other,
    }
}

fn literal_value(expr: &Expr) -> Option<Value> {
    match expr {
        Expr::Literal(v) => Some(v.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ordo_core::expr::ExprParser;

    #[test]
    fn writes_the_parentheses_that_are_needed() {
        for source in [
            "(a + b) * c",
            "a - (b - c)",
            "a - b - c",
            "a * b + c",
            "!(a == 1)",
            "(a && b) || c",
            "a && (b || c)",
            "(a == b) == c",
            "a == b == c",
            "(x in list) == true",
            "x in [1, 2] && y not in [-1]",
            "round((a + $b) / c, 4)",
            "if a then 1 else if b then 2 else 3",
            "(if a then 1 else 2) + 3",
            "if (if a then b else c) then 1 else 2",
            "-(a + b)",
            "- -a",
            "exists(user.name) && coalesce(a, b, \"\") != null",
            "{\"a\": 1, \"b\": [x, \"y\"]}",
            "0.25 * 2.0",
            "\"a\\\"b\\\\d\\n\"",
            "tags contains \"vip\"",
        ] {
            let expr = ExprParser::parse(source).unwrap();
            let text = expr_to_text(&expr).unwrap().source();
            assert_eq!(
                fold(ExprParser::parse(&text).unwrap()),
                fold(expr),
                "{source}"
            );
            assert!(
                text.len() <= source.len() + 2,
                "{source} became longer: {text}"
            );
        }
    }

    #[test]
    fn says_what_cannot_be_written() {
        assert!(expr_to_text(&Expr::field("items[0]")).is_err());
        assert!(expr_to_text(&Expr::field("if")).is_err());
        assert!(expr_to_text(&Expr::field("")).is_err());
        assert!(expr_to_text(&Expr::call("no such", vec![])).is_err());
        assert!(expr_to_text(&Expr::literal(i64::MIN)).is_err());
        assert!(expr_to_text(&Expr::literal(1e300)).is_ok());
    }
}
