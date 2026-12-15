//! Inspect the same Formualizer AST for calculation and copy-edit protection.
use super::{
    engine::issue,
    formula_functions::{MAX_RANGE_CELLS, NAMES},
};
use formualizer_parse::{
    LiteralValue as V,
    parser::{
        self, ASTNodeType as Node, BinaryOperator as Bin, ReferenceType,
        UnaryOperator,
    },
};
use serde_json::{Value, json};

pub const EDGE_BUDGET: usize = 200_000;

pub struct Rectangle {
    pub sheet: String,
    pub rows: std::ops::RangeInclusive<u32>,
    pub columns: std::ops::RangeInclusive<u16>,
}

impl Rectangle {
    pub fn positions(&self) -> impl Iterator<Item = (u32, u16)> + '_ {
        self.rows
            .clone()
            .flat_map(|r| self.columns.clone().map(move |c| (r, c)))
    }
}

pub struct References {
    pub preserve: bool,
    pub areas: Vec<Rectangle>,
}

fn rectangle(reference: &ReferenceType, default: &str) -> Option<Rectangle> {
    let (sheet, top, left, bottom, right) = match reference {
        ReferenceType::Cell {
            sheet, row, col, ..
        } => (sheet, row, col, row, col),
        ReferenceType::Range {
            sheet,
            start_row: Some(a),
            start_col: Some(b),
            end_row: Some(c),
            end_col: Some(d),
            ..
        } => (sheet, a, b, c, d),
        _ => return None,
    };
    let sheet = sheet.as_deref().unwrap_or(default);
    if sheet.is_empty()
        || sheet.contains(['[', ']', ':'])
        || *top == 0
        || top > bottom
        || *bottom > 1_048_576
        || *left == 0
        || left > right
        || *right > 16_384
    {
        return None;
    }
    Some(Rectangle {
        sheet: sheet.to_ascii_lowercase(),
        rows: *top..=*bottom,
        columns: u16::try_from(left - 1).ok()?
            ..=u16::try_from(right - 1).ok()?,
    })
}

fn signed_literal(node: &parser::ASTNode) -> Option<f64> {
    match &node.node_type {
        Node::Literal(V::Number(n)) => Some(*n),
        Node::Literal(V::Int(n)) => Some(*n as f64),
        Node::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => signed_literal(expr).map(|n| -n),
        Node::UnaryOp {
            op: UnaryOperator::Plus,
            expr,
        } => signed_literal(expr),
        _ => None,
    }
}

pub fn references(
    sheet: &str,
    expr: &str,
    remaining: &mut usize,
) -> Option<References> {
    let (root, refs) = inspect(sheet, "", expr, remaining).ok()?;
    if refs.preserve {
        let Node::Function { name, args } = &root.node_type else {
            return None;
        };
        if !name.eq_ignore_ascii_case("MEDIAN")
            || args.len() != 1
            || !matches!(args[0].node_type, Node::Reference { .. })
        {
            return None;
        }
    }
    Some(refs)
}

pub(super) fn inspect(
    sheet: &str,
    cell: &str,
    expr: &str,
    remaining: &mut usize,
) -> Result<(parser::ASTNode, References), Value> {
    let bad = |msg: &str| issue("INVALID_FORMULA", sheet, cell, msg);
    let expr = expr.strip_prefix('=').unwrap_or(expr);
    if expr.len() > 2048
        || expr.contains(['[', ']', '#', '{', '}', '@', ';'])
        || expr.bytes().filter(|b| b"(+-*/^%&=<>:".contains(b)).count() > 48
    {
        return Err(bad("dynamic reference or expression over budget"));
    }
    if expr.as_bytes().windows(2).enumerate().any(|(i, w)| {
        w[0].is_ascii_digit()
            && matches!(w[1], b'e' | b'E')
            && expr[i + 2..]
                .trim_start_matches(['+', '-'])
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count()
                > 3
    }) {
        return Err(bad("exponent out of range"));
    }
    let normalized = expr
        .split('"')
        .enumerate()
        .map(|(i, p)| {
            if i % 2 == 0 {
                p.replace("_xlfn.XLOOKUP(", "XLOOKUP(")
            } else {
                p.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\"");
    let root = parser::parse(format!("={normalized}"))
        .map_err(|_| bad("invalid Excel expression"))?;
    let mut stack = vec![&root];
    let mut deps = vec![];
    let mut preserve = false;
    while let Some(node) = stack.pop() {
        match &node.node_type {
            Node::Literal(
                V::Int(_) | V::Number(_) | V::Boolean(_) | V::Text(_),
            ) => {}
            Node::Reference { reference, .. } => {
                let r = rectangle(reference, sheet)
                    .ok_or_else(|| bad("bounded cell range required"))?;
                let count =
                    r.rows.clone().count().saturating_mul(r.columns.len());
                if count > MAX_RANGE_CELLS || count > *remaining {
                    return Err(issue(
                        "EVALUATION_LIMIT",
                        sheet,
                        cell,
                        "reference budget exceeded",
                    ));
                }
                *remaining -= count;
                deps.push(r);
            }
            Node::BinaryOp {
                op:
                    Bin::Add
                    | Bin::Subtract
                    | Bin::Multiply
                    | Bin::Divide
                    | Bin::Equal
                    | Bin::NotEqual
                    | Bin::Less
                    | Bin::Greater
                    | Bin::LessEqual
                    | Bin::GreaterEqual,
                left,
                right,
            } => stack.extend([left.as_ref(), right.as_ref()]),
            Node::UnaryOp {
                op: UnaryOperator::Plus | UnaryOperator::Minus,
                expr,
            } => stack.push(expr),
            Node::Function { name, args } => {
                let name = name.to_ascii_uppercase();
                preserve |= name == "MEDIAN";
                if !NAMES.contains(&name.as_str()) {
                    let mut e = issue(
                        "UNSUPPORTED_FORMULA",
                        sheet,
                        cell,
                        "function outside supported set",
                    );
                    e["function"] = json!(name);
                    return Err(e);
                }
                if name == "SUBTOTAL"
                    && !matches!(
                        args.first().and_then(signed_literal),
                        Some(1.0 | 4.0 | 5.0 | 9.0)
                    )
                {
                    return Err(bad("unsupported subtotal code"));
                }
                if name == "ROUND"
                    && !args.get(1).and_then(signed_literal).is_some_and(|n| {
                        n.fract() == 0.0 && (-8.0..=4.0).contains(&n)
                    })
                {
                    return Err(bad(
                        "ROUND requires integer literal precision -8..4",
                    ));
                }
                let zero = |i: usize| {
                    matches!(
                        args.get(i).map(|n| &n.node_type),
                        Some(Node::Literal(
                            V::Int(0) | V::Number(0.0) | V::Boolean(false)
                        ))
                    )
                };
                if (name == "VLOOKUP" && !zero(3))
                    || (name == "MATCH" && !zero(2))
                    || (name == "XLOOKUP" && args.len() > 3)
                {
                    return Err(bad(
                        "require exact VLOOKUP(...,FALSE), MATCH(...,0) or XLOOKUP(key,keys,values)",
                    ));
                }
                stack.extend(args);
            }
            _ => return Err(bad("unsupported expression")),
        }
    }
    Ok((
        root,
        References {
            preserve,
            areas: deps,
        },
    ))
}
