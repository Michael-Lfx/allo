//! 电子表格递归下降公式解析器：支持四则运算、跨表引用与 SUM/AVERAGE/MIN/MAX/ABS/ROUND/SUBTOTAL。

use super::super::ooxml::column_letters;
use super::formula_cents_eval::{
    EvalOutcome, FIXED_SCALE, FixedDivError, FormulaEvaluator, MAX_EVAL_DEPTH,
    fixed_div, fixed_mul, parse_cell_coords, parse_fixed_scaled,
    split_sheet_ref,
};

const MAX_RANGE_CELLS: usize = 50_000;

#[derive(Clone, Copy)]
enum AggregateOp {
    Sum,
    Average,
    Min,
    Max,
}

pub(super) fn eval_formula_expr(
    eval: &mut FormulaEvaluator<'_>,
    sheet_lower: &str,
    expr: &str,
) -> EvalOutcome {
    let trimmed = expr.trim().trim_start_matches('=').trim();
    let mut parser = ExprParser {
        input: trimmed,
        pos: 0,
        sheet_lower,
        eval,
    };
    let result = parser.parse_add_sub();
    parser.skip_ws();
    if matches!(result, EvalOutcome::Value(_))
        && parser.pos < parser.input.len()
    {
        return EvalOutcome::Unsupported(format!(
            "unexpected trailing token near `{}`",
            &parser.input[parser.pos..]
        ));
    }
    result
}

struct ExprParser<'src, 'model, 'eval> {
    input: &'src str,
    pos: usize,
    sheet_lower: &'src str,
    eval: &'eval mut FormulaEvaluator<'model>,
}

impl ExprParser<'_, '_, '_> {
    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn parse_add_sub(&mut self) -> EvalOutcome {
        let mut lhs = match self.parse_mul_div() {
            EvalOutcome::Value(v) => v,
            EvalOutcome::Empty => 0,
            other => return other,
        };
        loop {
            self.skip_ws();
            let Some(op @ ('+' | '-')) = self.peek() else {
                break;
            };
            self.pos += 1;
            let rhs = match self.parse_mul_div() {
                EvalOutcome::Value(v) => v,
                EvalOutcome::Empty => 0,
                other => return other,
            };
            let next = if op == '+' {
                lhs.checked_add(rhs)
            } else {
                lhs.checked_sub(rhs)
            };
            let Some(val) = next else {
                return EvalOutcome::Unsupported(
                    "arithmetic overflow".to_owned(),
                );
            };
            lhs = val;
        }
        EvalOutcome::Value(lhs)
    }

    fn parse_mul_div(&mut self) -> EvalOutcome {
        let mut lhs = match self.parse_unary() {
            EvalOutcome::Value(v) => v,
            EvalOutcome::Empty => 0,
            other => return other,
        };
        loop {
            self.skip_ws();
            let Some(op @ ('*' | '/')) = self.peek() else {
                break;
            };
            self.pos += 1;
            let rhs = match self.parse_unary() {
                EvalOutcome::Value(v) => v,
                EvalOutcome::Empty => 0,
                other => return other,
            };
            lhs = if op == '*' {
                let Some(v) = fixed_mul(lhs, rhs) else {
                    return EvalOutcome::Unsupported(
                        "multiplication overflow".to_owned(),
                    );
                };
                v
            } else {
                match fixed_div(lhs, rhs) {
                    Ok(v) => v,
                    Err(FixedDivError::DivByZero) => {
                        return EvalOutcome::ErrorCell("#DIV/0!".to_owned());
                    }
                    Err(FixedDivError::Overflow) => {
                        return EvalOutcome::Unsupported(
                            "division overflow".to_owned(),
                        );
                    }
                }
            };
        }
        EvalOutcome::Value(lhs)
    }

    fn with_depth<F>(&mut self, f: F) -> EvalOutcome
    where
        F: FnOnce(&mut Self) -> EvalOutcome,
    {
        if self.eval.depth >= MAX_EVAL_DEPTH {
            return EvalOutcome::Unsupported(format!(
                "formula nesting depth exceeds limit ({MAX_EVAL_DEPTH})"
            ));
        }
        self.eval.depth += 1;
        let out = f(self);
        self.eval.depth -= 1;
        out
    }

    fn parse_unary(&mut self) -> EvalOutcome {
        self.skip_ws();
        match self.peek() {
            Some('+') => {
                self.pos += 1;
                self.with_depth(Self::parse_unary)
            }
            Some('-') => {
                self.pos += 1;
                match self.with_depth(Self::parse_unary) {
                    EvalOutcome::Value(v) => v.checked_neg().map_or_else(
                        || EvalOutcome::Unsupported("overflow".to_owned()),
                        EvalOutcome::Value,
                    ),
                    EvalOutcome::Empty => EvalOutcome::Value(0),
                    other => other,
                }
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> EvalOutcome {
        self.skip_ws();
        if self.peek() == Some('(') {
            self.pos += 1;
            let inner = self.with_depth(Self::parse_add_sub);
            if !matches!(inner, EvalOutcome::Value(_) | EvalOutcome::Empty) {
                return inner;
            }
            self.skip_ws();
            if self.peek() != Some(')') {
                return EvalOutcome::Unsupported(
                    "unclosed parenthesis".to_owned(),
                );
            }
            self.pos += 1;
            return inner;
        }
        if self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
            return self.parse_number();
        }
        self.parse_ident_or_ref()
    }

    fn parse_number(&mut self) -> EvalOutcome {
        let start = self.pos;
        let bytes = self.input.as_bytes();
        while self.pos < bytes.len()
            && (bytes[self.pos].is_ascii_digit() || bytes[self.pos] == b'.')
        {
            self.pos += 1;
        }
        if self.pos < bytes.len() && matches!(bytes[self.pos], b'e' | b'E') {
            self.pos += 1;
            if self.pos < bytes.len() && matches!(bytes[self.pos], b'+' | b'-')
            {
                self.pos += 1;
            }
            while self.pos < bytes.len() && bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        let token = &self.input[start..self.pos];
        parse_fixed_scaled(token).map_or_else(
            || EvalOutcome::Unsupported(format!("invalid number `{token}`")),
            EvalOutcome::Value,
        )
    }

    fn parse_ident_or_ref(&mut self) -> EvalOutcome {
        let mut token = String::new();
        if self.peek() == Some('\'') {
            self.pos += 1;
            while let Some(ch) = self.peek() {
                self.pos += ch.len_utf8();
                if ch == '\'' {
                    if self.peek() == Some('\'') {
                        self.pos += 1;
                        token.push('\'');
                    } else {
                        break;
                    }
                } else {
                    token.push(ch);
                }
            }
        }
        while let Some(ch) = self.peek() {
            if ch.is_alphanumeric() || matches!(ch, '_' | '$' | '!' | ':' | '.')
            {
                token.push(ch);
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if token.is_empty() {
            return EvalOutcome::Unsupported(format!(
                "unexpected token near `{}`",
                &self.input[self.pos..]
            ));
        }
        self.skip_ws();
        if self.peek() == Some('(') {
            self.pos += 1;
            let fn_name = token.to_ascii_uppercase();
            return self.with_depth(|p| p.parse_function_call(&fn_name));
        }
        let (target_sheet, cell_ref) =
            split_sheet_ref(self.sheet_lower, &token);
        if parse_cell_coords(cell_ref).is_none() {
            return EvalOutcome::Unsupported(format!(
                "unsupported identifier `{token}`"
            ));
        }
        self.eval
            .eval_cell(&target_sheet, &cell_ref.replace('$', ""))
    }

    fn parse_function_call(&mut self, name: &str) -> EvalOutcome {
        let mut args = Vec::new();
        let (mut depth, mut start, mut closed) = (0_usize, self.pos, false);
        while let Some(ch) = self.peek() {
            match ch {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    let s = self.input[start..self.pos].trim();
                    if !s.is_empty() {
                        args.push(s.to_owned());
                    }
                    self.pos += 1;
                    closed = true;
                    break;
                }
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    args.push(self.input[start..self.pos].trim().to_owned());
                    start = self.pos + 1;
                }
                _ => {}
            }
            self.pos += ch.len_utf8();
        }
        if !closed {
            return EvalOutcome::Unsupported(format!("unclosed {name}(...)"));
        }
        match name {
            "SUM" => self.eval_aggregate(&args, AggregateOp::Sum, false),
            "AVERAGE" => {
                self.eval_aggregate(&args, AggregateOp::Average, false)
            }
            "MIN" => self.eval_aggregate(&args, AggregateOp::Min, false),
            "MAX" => self.eval_aggregate(&args, AggregateOp::Max, false),
            "ABS" if args.len() == 1 => {
                match self.eval.eval_expr(self.sheet_lower, &args[0]) {
                    EvalOutcome::Value(v) => v.checked_abs().map_or_else(
                        || EvalOutcome::Unsupported("overflow".to_owned()),
                        EvalOutcome::Value,
                    ),
                    EvalOutcome::Empty => EvalOutcome::Value(0),
                    other => other,
                }
            }
            "ROUND" if args.len() == 2 => {
                let val = match self.eval.eval_expr(self.sheet_lower, &args[0])
                {
                    EvalOutcome::Value(v) => v,
                    EvalOutcome::Empty => 0,
                    other => return other,
                };
                let digits_scaled =
                    match self.eval.eval_expr(self.sheet_lower, &args[1]) {
                        EvalOutcome::Value(d) => d,
                        other => return other,
                    };
                let digits_i128 = digits_scaled / FIXED_SCALE;
                let Ok(digits) = i32::try_from(digits_i128) else {
                    return EvalOutcome::Unsupported(format!(
                        "unsupported ROUND digits {digits_i128}"
                    ));
                };
                if !(-8..=4).contains(&digits) {
                    return EvalOutcome::Unsupported(format!(
                        "ROUND digits {digits} outside supported range (-8..=4)"
                    ));
                }
                let shift = (4 - digits) as u32;
                let unit = 10_i128.pow(shift);
                let half = unit / 2;
                let adj = if val >= 0 {
                    val.checked_add(half)
                } else {
                    val.checked_sub(half)
                };
                adj.and_then(|v| (v / unit).checked_mul(unit)).map_or_else(
                    || EvalOutcome::Unsupported("ROUND overflow".to_owned()),
                    EvalOutcome::Value,
                )
            }
            "SUBTOTAL" if args.len() >= 2 => {
                let code = match self.eval.eval_expr(self.sheet_lower, &args[0])
                {
                    EvalOutcome::Value(v) => v / FIXED_SCALE,
                    other => return other,
                };
                let op = match code {
                    1 => AggregateOp::Average,
                    4 => AggregateOp::Max,
                    5 => AggregateOp::Min,
                    9 => AggregateOp::Sum,
                    101 | 104 | 105 | 109 => {
                        return EvalOutcome::Unsupported(format!(
                            "SUBTOTAL code {code} depends on hidden-row visibility"
                        ));
                    }
                    _ => {
                        return EvalOutcome::Unsupported(format!(
                            "unsupported SUBTOTAL code {code}"
                        ));
                    }
                };
                self.eval_aggregate(&args[1..], op, true)
            }
            _ => EvalOutcome::Unsupported(format!(
                "unsupported Excel function {name}"
            )),
        }
    }

    fn eval_aggregate(
        &mut self,
        args: &[String],
        op: AggregateOp,
        reject_nested_subtotal: bool,
    ) -> EvalOutcome {
        let mut values = Vec::new();
        for arg in args {
            if reject_nested_subtotal
                && arg.to_ascii_uppercase().contains("SUBTOTAL")
            {
                return EvalOutcome::Unsupported(
                    "nested SUBTOTAL is not deterministically evaluated"
                        .to_owned(),
                );
            }
            if let Some((start_raw, end_raw)) = arg.split_once(':') {
                let (sheet, start_ref) =
                    split_sheet_ref(self.sheet_lower, start_raw.trim());
                let (_, end_ref) = split_sheet_ref(&sheet, end_raw.trim());
                let (Some((c1, r1)), Some((c2, r2))) =
                    (parse_cell_coords(start_ref), parse_cell_coords(end_ref))
                else {
                    return EvalOutcome::Unsupported(format!(
                        "invalid range `{arg}`"
                    ));
                };
                let (min_c, max_c) = (c1.min(c2), c1.max(c2));
                let (min_r, max_r) = (r1.min(r2), r1.max(r2));
                let count = (max_c - min_c + 1)
                    .saturating_mul((max_r - min_r + 1) as usize);
                if count > MAX_RANGE_CELLS {
                    return EvalOutcome::Unsupported(format!(
                        "range `{arg}` exceeds {MAX_RANGE_CELLS}-cell budget"
                    ));
                }
                for row in min_r..=max_r {
                    for col in min_c..=max_c {
                        let cell_ref = format!("{}{row}", column_letters(col));
                        if reject_nested_subtotal
                            && self
                                .eval
                                .cell_has_subtotal_formula(&sheet, &cell_ref)
                        {
                            return EvalOutcome::Unsupported(format!(
                                "nested SUBTOTAL reference at {sheet}!{cell_ref}"
                            ));
                        }
                        match self.eval.eval_cell(&sheet, &cell_ref) {
                            EvalOutcome::Value(v) => values.push(v),
                            EvalOutcome::Empty => {}
                            other => return other,
                        }
                    }
                }
            } else {
                if reject_nested_subtotal {
                    let (sheet, cell_ref) =
                        split_sheet_ref(self.sheet_lower, arg.trim());
                    if parse_cell_coords(cell_ref).is_some()
                        && self.eval.cell_has_subtotal_formula(
                            &sheet,
                            &cell_ref.replace('$', ""),
                        )
                    {
                        return EvalOutcome::Unsupported(format!(
                            "nested SUBTOTAL reference at {sheet}!{cell_ref}"
                        ));
                    }
                }
                match self.eval.eval_expr(self.sheet_lower, arg) {
                    EvalOutcome::Value(v) => values.push(v),
                    EvalOutcome::Empty => {}
                    other => return other,
                }
            }
        }
        match op {
            AggregateOp::Sum => values
                .into_iter()
                .try_fold(0_i128, i128::checked_add)
                .map_or_else(
                    || EvalOutcome::Unsupported("SUM overflow".to_owned()),
                    EvalOutcome::Value,
                ),
            AggregateOp::Average => {
                if values.is_empty() {
                    return EvalOutcome::ErrorCell("#DIV/0!".to_owned());
                }
                let count = i128::try_from(values.len()).unwrap_or(1);
                let Some(sum) =
                    values.into_iter().try_fold(0_i128, i128::checked_add)
                else {
                    return EvalOutcome::Unsupported(
                        "AVERAGE overflow".to_owned(),
                    );
                };
                let half = count / 2;
                let Some(adj) = (if sum >= 0 {
                    sum.checked_add(half)
                } else {
                    sum.checked_sub(half)
                }) else {
                    return EvalOutcome::Unsupported(
                        "AVERAGE overflow".to_owned(),
                    );
                };
                EvalOutcome::Value(adj / count)
            }
            AggregateOp::Min => {
                EvalOutcome::Value(values.into_iter().min().unwrap_or(0))
            }
            AggregateOp::Max => {
                EvalOutcome::Value(values.into_iter().max().unwrap_or(0))
            }
        }
    }
}
