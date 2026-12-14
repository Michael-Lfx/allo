//! 电子表格递归下降公式解析器：支持四则运算、跨表引用与 SUM/AVERAGE/MIN/MAX/ABS/ROUND/SUBTOTAL。

use super::super::ooxml::column_letters;
use super::formula_cents_eval::{
    EvalOutcome, FormulaEvaluator, MAX_EVAL_DEPTH, parse_cell_coords,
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
    if trimmed.contains('[') {
        return EvalOutcome::Unsupported(
            "external workbook reference".to_owned(),
        );
    }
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
        let mut lhs = match arithmetic_value(self.parse_mul_div()) {
            Ok(value) => value,
            Err(outcome) => return outcome,
        };
        loop {
            self.skip_ws();
            let Some(op @ ('+' | '-')) = self.peek() else {
                break;
            };
            self.pos += 1;
            let rhs = match arithmetic_value(self.parse_mul_div()) {
                Ok(value) => value,
                Err(outcome) => return outcome,
            };
            let next = if op == '+' { lhs + rhs } else { lhs - rhs };
            if !next.is_finite() {
                return EvalOutcome::Unsupported(
                    "arithmetic overflow".to_owned(),
                );
            }
            lhs = next;
        }
        EvalOutcome::Value(lhs)
    }

    fn parse_mul_div(&mut self) -> EvalOutcome {
        let mut lhs = match arithmetic_value(self.parse_unary()) {
            Ok(value) => value,
            Err(outcome) => return outcome,
        };
        loop {
            self.skip_ws();
            let Some(op @ ('*' | '/')) = self.peek() else {
                break;
            };
            self.pos += 1;
            let rhs = match arithmetic_value(self.parse_unary()) {
                Ok(value) => value,
                Err(outcome) => return outcome,
            };
            if op == '/' && rhs == 0.0 {
                return EvalOutcome::ErrorCell("#DIV/0!".to_owned());
            }
            let next = if op == '*' { lhs * rhs } else { lhs / rhs };
            if !next.is_finite() {
                return EvalOutcome::Unsupported(
                    "arithmetic overflow".to_owned(),
                );
            }
            lhs = next;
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
                match arithmetic_value(self.with_depth(Self::parse_unary)) {
                    Ok(value) => {
                        let negated = -value;
                        if negated.is_finite() {
                            EvalOutcome::Value(negated)
                        } else {
                            EvalOutcome::Unsupported("overflow".to_owned())
                        }
                    }
                    Err(outcome) => outcome,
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
        if let Some((_, exponent)) = token.split_once(['e', 'E'])
            && exponent
                .trim_start_matches(['+', '-'])
                .parse::<i32>()
                .is_err()
        {
            return EvalOutcome::Unsupported(format!(
                "invalid number `{token}`"
            ));
        }
        match token.parse::<f64>() {
            Ok(value) if value.is_finite() => EvalOutcome::Value(value),
            _ => EvalOutcome::Unsupported(format!("invalid number `{token}`")),
        }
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
                match arithmetic_value(
                    self.eval.eval_expr(self.sheet_lower, &args[0]),
                ) {
                    Ok(value) => {
                        let absolute = value.abs();
                        if absolute.is_finite() {
                            EvalOutcome::Value(absolute)
                        } else {
                            EvalOutcome::Unsupported("overflow".to_owned())
                        }
                    }
                    Err(outcome) => outcome,
                }
            }
            "ROUND" if args.len() == 2 => {
                let val = match arithmetic_value(
                    self.eval.eval_expr(self.sheet_lower, &args[0]),
                ) {
                    Ok(value) => value,
                    Err(outcome) => return outcome,
                };
                let digits = match self
                    .eval
                    .eval_expr(self.sheet_lower, &args[1])
                {
                    EvalOutcome::Value(digits) if digits.is_finite() => digits,
                    EvalOutcome::Empty => {
                        return EvalOutcome::Unsupported(
                            "ROUND digits are missing".to_owned(),
                        );
                    }
                    other => return other,
                };
                let Some(digits) = nearest_i32(digits) else {
                    return EvalOutcome::Unsupported(format!(
                        "ROUND digits {digits} outside supported range (-8..=4)"
                    ));
                };
                if !(-8..=4).contains(&digits) {
                    return EvalOutcome::Unsupported(format!(
                        "ROUND digits {digits} outside supported range (-8..=4)"
                    ));
                }
                excel_round(val, digits).map_or_else(
                    || EvalOutcome::Unsupported("ROUND overflow".to_owned()),
                    EvalOutcome::Value,
                )
            }
            "SUBTOTAL" if args.len() >= 2 => {
                let code = match self.eval.eval_expr(self.sheet_lower, &args[0])
                {
                    EvalOutcome::Value(value) if value.is_finite() => value,
                    other => return other,
                };
                let Some(code) = nearest_i32(code) else {
                    return EvalOutcome::Unsupported(format!(
                        "unsupported SUBTOTAL code {code}"
                    ));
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
                let (end_sheet, end_ref) =
                    split_sheet_ref(&sheet, end_raw.trim());
                if end_sheet != sheet {
                    return EvalOutcome::Unsupported(format!(
                        "multi-sheet range `{arg}`"
                    ));
                }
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
                        match self.eval.aggregate_cell(
                            &sheet,
                            &cell_ref,
                            reject_nested_subtotal,
                        ) {
                            EvalOutcome::Value(value) => values.push(value),
                            EvalOutcome::Empty | EvalOutcome::Text => {}
                            other => return other,
                        }
                    }
                }
            } else {
                let (sheet, cell_ref) = split_sheet_ref(self.sheet_lower, arg);
                let value = if parse_cell_coords(cell_ref).is_some() {
                    self.eval.aggregate_cell(
                        &sheet,
                        &cell_ref.replace('$', ""),
                        reject_nested_subtotal,
                    )
                } else {
                    self.eval.eval_expr(self.sheet_lower, arg)
                };
                match value {
                    EvalOutcome::Value(value) => values.push(value),
                    EvalOutcome::Empty | EvalOutcome::Text => {}
                    other => return other,
                }
            }
        }
        match op {
            AggregateOp::Sum => finite_sum(&values).map_or_else(
                || EvalOutcome::Unsupported("SUM overflow".to_owned()),
                EvalOutcome::Value,
            ),
            AggregateOp::Average => {
                if values.is_empty() {
                    return EvalOutcome::ErrorCell("#DIV/0!".to_owned());
                }
                let Some(sum) = finite_sum(&values) else {
                    return EvalOutcome::Unsupported(
                        "AVERAGE overflow".to_owned(),
                    );
                };
                let average = sum / values.len() as f64;
                if average.is_finite() {
                    EvalOutcome::Value(average)
                } else {
                    EvalOutcome::Unsupported("AVERAGE overflow".to_owned())
                }
            }
            AggregateOp::Min => EvalOutcome::Value(
                values.into_iter().reduce(f64::min).unwrap_or(0.0),
            ),
            AggregateOp::Max => EvalOutcome::Value(
                values.into_iter().reduce(f64::max).unwrap_or(0.0),
            ),
        }
    }
}

fn arithmetic_value(outcome: EvalOutcome) -> Result<f64, EvalOutcome> {
    match outcome {
        EvalOutcome::Value(value) if value.is_finite() => Ok(value),
        EvalOutcome::Value(_) => {
            Err(EvalOutcome::Unsupported("overflow".to_owned()))
        }
        EvalOutcome::Empty => Ok(0.0),
        EvalOutcome::Text => Err(EvalOutcome::Unsupported(
            "text value cannot be used in arithmetic".to_owned(),
        )),
        other => Err(other),
    }
}

fn nearest_i32(value: f64) -> Option<i32> {
    if !value.is_finite() {
        return None;
    }
    let rounded = value.round();
    if (value - rounded).abs() > 1e-9
        || !(-1_000_000.0..=1_000_000.0).contains(&rounded)
    {
        return None;
    }
    Some(rounded as i32)
}

/// Excel `ROUND`: half away from zero at the requested decimal place.
pub(super) fn excel_round(value: f64, digits: i32) -> Option<f64> {
    // Shift the shortest decimal representation before rounding. Multiplying
    // binary 1.005 by 100 would produce 100.49999999999999 instead of 100.5.
    let scaled = format!("{value}e{digits}").parse::<f64>().ok()?;
    if !scaled.is_finite() || scaled.abs() >= (1_u64 << 52) as f64 {
        return Some(value);
    }
    let result = scaled.round() / 10_f64.powi(digits);
    result.is_finite().then_some(result)
}

fn finite_sum(values: &[f64]) -> Option<f64> {
    let total = values.iter().sum::<f64>();
    total.is_finite().then_some(total)
}
