//! Fail-closed PowerShell sub-expression, hashtable, and `[math]::` validators
//! supporting [`super::readonly_shell_fence`].

use super::readonly_shell_fence::{
    MAX_READONLY_SHELL_DEPTH, is_verified_readonly_shell_command_inner,
};

/// Validates `[math]::Method(args)` / `[System.Math]::Method(args)` strictly
/// against an explicit read-only method allowlist and non-executing argument
/// tokens (blocking nested sub-commands such as `[math]::Round((Set-Content ...))`).
pub(super) fn is_safe_powershell_math_expr(expr: &str, depth: usize) -> bool {
    if depth > MAX_READONLY_SHELL_DEPTH {
        return false;
    }
    let trimmed = expr.trim();
    let Some(after_prefix) = strip_math_prefix(trimmed) else {
        return false;
    };
    let Some(open_paren) = after_prefix.find('(') else {
        return false;
    };
    let method = after_prefix[..open_paren].trim().to_ascii_lowercase();
    if !matches!(
        method.as_str(),
        "round" | "floor" | "ceiling" | "abs" | "max" | "min" | "truncate"
    ) {
        return false;
    }
    let Some(close_paren) =
        find_matching_delim(after_prefix, open_paren, b'(', b')')
    else {
        return false;
    };
    if !after_prefix[close_paren + 1..].trim().is_empty() {
        return false;
    }
    let args = after_prefix[open_paren + 1..close_paren].trim();
    !args.is_empty() && is_safe_math_arg_tokens(args, depth + 1)
}

fn strip_math_prefix(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("[math]::") {
        Some(&text["[math]::".len()..])
    } else if lower.starts_with("[system.math]::") {
        Some(&text["[system.math]::".len()..])
    } else {
        None
    }
}

fn is_safe_math_arg_tokens(args: &str, depth: usize) -> bool {
    if depth > MAX_READONLY_SHELL_DEPTH {
        return false;
    }
    let bytes = args.as_bytes();
    let mut i = 0;
    let mut saw_value = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace()
            || matches!(b, b',' | b'+' | b'-' | b'*' | b'/' | b'%')
        {
            i += 1;
            continue;
        }
        if b.is_ascii_digit() || b == b'.' {
            let start = i;
            let mut has_digit = false;
            while i < bytes.len()
                && (bytes[i].is_ascii_digit() || bytes[i] == b'.')
            {
                if bytes[i].is_ascii_digit() {
                    has_digit = true;
                }
                i += 1;
            }
            if !has_digit || i == start {
                return false;
            }
            saw_value = true;
            continue;
        }
        if b == b'$' {
            let Some(end) = scan_simple_ps_var_path(args, i) else {
                return false;
            };
            i = end;
            saw_value = true;
            continue;
        }
        if b == b'(' {
            let Some(close) = find_matching_delim(args, i, b'(', b')') else {
                return false;
            };
            let inner = args[i + 1..close].trim();
            if inner.is_empty() || !is_safe_math_arg_tokens(inner, depth + 1) {
                return false;
            }
            i = close + 1;
            saw_value = true;
            continue;
        }
        if b == b'[' {
            let Some(end) = scan_math_call_end(args, i, depth + 1) else {
                return false;
            };
            i = end;
            saw_value = true;
            continue;
        }
        return false;
    }
    saw_value
}

fn scan_math_call_end(text: &str, start: usize, depth: usize) -> Option<usize> {
    let slice = &text[start..];
    let after_prefix = strip_math_prefix(slice)?;
    let prefix_len = slice.len() - after_prefix.len();
    let rel_open = after_prefix.find('(')?;
    let close = find_matching_delim(slice, prefix_len + rel_open, b'(', b')')?;
    let call = &slice[..=close];
    is_safe_powershell_math_expr(call, depth).then_some(start + close + 1)
}

fn scan_simple_ps_var_path(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'$') {
        return None;
    }
    let mut i = start + 1;
    let first = *bytes.get(i)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    i += 1;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
    {
        i += 1;
    }
    while i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let prop_first = *bytes.get(i)?;
        if !(prop_first.is_ascii_alphabetic() || prop_first == b'_') {
            return None;
        }
        i += 1;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
        {
            i += 1;
        }
    }
    // Reject method invocations like `$x.Delete(...)` and scoped `$env:...`.
    if matches!(bytes.get(i), Some(b'(' | b':')) {
        return None;
    }
    Some(i)
}

pub(super) fn strip_outer_paren_expression(expr: &str) -> Option<&str> {
    if !expr.starts_with('(') {
        return None;
    }
    let close = find_matching_delim(expr, 0, b'(', b')')?;
    let suffix = expr[close + 1..].trim();
    let suffix_ok = suffix.is_empty()
        || (suffix.starts_with('.')
            && suffix[1..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.')));
    suffix_ok.then_some(&expr[1..close])
}

/// Validates the interior of an unquoted PowerShell `(...)` or `@(...)`
/// sub-expression: accepts either a pure non-executing value/format/comparison
/// expression OR a recursively verified read-only command pipeline.
pub(super) fn is_verified_powershell_paren_expr(
    inner: &str,
    depth: usize,
) -> bool {
    if depth > MAX_READONLY_SHELL_DEPTH {
        return false;
    }
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return true;
    }
    is_safe_powershell_value_expr(trimmed, depth)
        || is_verified_readonly_shell_command_inner(trimmed, true, depth)
}

/// Pure non-executing PowerShell value expression: quoted strings (without
/// `$(...)`), numbers, `$var`/`$_.Prop`, allowlisted `[math]::...(...)`,
/// arithmetic/comparison/`-f` operators, commas, and nested safe `(...)`.
/// Rejects bare command words, method calls `.Foo(`, and arbitrary `[Type]::`.
pub(super) fn is_safe_powershell_value_expr(expr: &str, depth: usize) -> bool {
    if depth > MAX_READONLY_SHELL_DEPTH {
        return false;
    }
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut saw_atom = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace()
            || matches!(b, b',' | b'+' | b'*' | b'/' | b'%' | b'!')
        {
            i += 1;
            continue;
        }
        if b == b'\'' {
            let Some(end) = scan_ps_single_quoted(expr, i) else {
                return false;
            };
            i = end;
            saw_atom = true;
            continue;
        }
        if b == b'"' {
            let Some(end) = scan_ps_double_quoted_no_subexpr(expr, i) else {
                return false;
            };
            i = end;
            saw_atom = true;
            continue;
        }
        if b.is_ascii_digit() {
            while i < bytes.len()
                && (bytes[i].is_ascii_digit() || bytes[i] == b'.')
            {
                i += 1;
            }
            saw_atom = true;
            continue;
        }
        if b == b'$' {
            let Some(end) = scan_simple_ps_var_path(expr, i) else {
                return false;
            };
            i = end;
            saw_atom = true;
            continue;
        }
        if b == b'[' {
            let Some(end) = scan_math_call_end(expr, i, depth + 1) else {
                return false;
            };
            i = end;
            saw_atom = true;
            continue;
        }
        if b == b'(' {
            let Some(close) = find_matching_delim(expr, i, b'(', b')') else {
                return false;
            };
            if !is_safe_powershell_value_expr(&expr[i + 1..close], depth + 1) {
                return false;
            }
            i = close + 1;
            saw_atom = true;
            continue;
        }
        if b == b'-' {
            if bytes
                .get(i + 1)
                .is_none_or(|next| !next.is_ascii_alphabetic())
            {
                i += 1;
                continue;
            }
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let op = expr[start..i].to_ascii_lowercase();
            const SAFE_OPS: &[&str] = &[
                "-f",
                "-eq",
                "-ne",
                "-gt",
                "-ge",
                "-lt",
                "-le",
                "-ceq",
                "-cne",
                "-like",
                "-notlike",
                "-match",
                "-notmatch",
                "-contains",
                "-notcontains",
                "-in",
                "-notin",
                "-and",
                "-or",
                "-not",
                "-join",
                "-split",
            ];
            if !SAFE_OPS.contains(&op.as_str()) {
                return false;
            }
            continue;
        }
        return false;
    }
    saw_atom
}

/// Walks PowerShell command arguments validating EVERY unquoted `{ ... }`
/// scriptblock, `@{ ... }` hashtable, `(...)` / `@(...)` sub-expression, and
/// `[Type]::` / `.Method(` call fail-closed.
pub(super) fn check_powershell_args_and_subexpressions(
    rest: &str,
    depth: usize,
) -> bool {
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => return false,
            b'\'' => {
                let Some(end) = scan_ps_single_quoted(rest, i) else {
                    return false;
                };
                i = end;
            }
            b'"' => {
                let Some(end) = scan_ps_double_quoted_no_subexpr(rest, i)
                else {
                    return false;
                };
                i = end;
            }
            b'{' => {
                let is_hashtable = i > 0 && bytes[i - 1] == b'@';
                let Some(close) = find_matching_delim(rest, i, b'{', b'}')
                else {
                    return false;
                };
                let inner = &rest[i + 1..close];
                let ok = if is_hashtable {
                    is_safe_powershell_hashtable(inner, depth + 1)
                } else {
                    is_verified_readonly_shell_command_inner(
                        inner,
                        true,
                        depth + 1,
                    )
                };
                if !ok {
                    return false;
                }
                i = close + 1;
            }
            b'[' => {
                if let Some(end) = scan_math_call_end(rest, i, depth + 1) {
                    i = end;
                } else {
                    let Some(close) = find_matching_delim(rest, i, b'[', b']')
                    else {
                        return false;
                    };
                    if rest[close + 1..].trim_start().starts_with("::") {
                        return false;
                    }
                    i += 1;
                }
            }
            b'.' => {
                if rest[i + 1..].trim_start().bytes().next().is_some_and(
                    |next| matches!(next, b'\'' | b'"' | b'$' | b'('),
                ) {
                    return false;
                }
                i += 1;
            }
            b'(' => {
                if is_preceded_by_member_dot(rest, i)
                    || (i > 0
                        && !matches!(
                            bytes[i - 1],
                            b' ' | b'\t'
                                | b'\n'
                                | b'\r'
                                | b'('
                                | b'@'
                                | b','
                                | b'+'
                                | b'-'
                                | b'*'
                                | b'/'
                                | b'%'
                        ))
                {
                    return false;
                }
                let Some(close) = find_matching_delim(rest, i, b'(', b')')
                else {
                    return false;
                };
                if !is_verified_powershell_paren_expr(
                    &rest[i + 1..close],
                    depth + 1,
                ) {
                    return false;
                }
                i = close + 1;
            }
            _ => i += 1,
        }
    }
    true
}

fn is_preceded_by_member_dot(text: &str, open_paren: usize) -> bool {
    let prefix = text[..open_paren].trim_end();
    let ident_len = prefix
        .bytes()
        .rev()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    if ident_len == 0 {
        return false;
    }
    let before_ident = prefix.len() - ident_len;
    prefix.as_bytes().get(before_ident.wrapping_sub(1)) == Some(&b'.')
}

/// Strictly parses `@{ key = value; ... }` entries separated by `;`, `\n`, or
/// `\r`. Each value may ONLY be a safe literal, `$var`/`$_.Prop`, allowlisted
/// `[math]::...`, or a `{ ... }` scriptblock recursively verified read-only.
fn is_safe_powershell_hashtable(inner: &str, depth: usize) -> bool {
    if depth > MAX_READONLY_SHELL_DEPTH {
        return false;
    }
    let Some(entries) = split_hashtable_entries(inner) else {
        return false;
    };
    entries.iter().all(|entry| {
        let Some((raw_key, raw_val)) = split_first_unquoted_eq(entry) else {
            return false;
        };
        is_safe_hashtable_key(raw_key.trim())
            && is_safe_hashtable_value(raw_val.trim(), depth)
    })
}

fn split_hashtable_entries(inner: &str) -> Option<Vec<String>> {
    let bytes = inner.as_bytes();
    let mut entries = Vec::new();
    let mut start = 0;
    let mut brace_depth: usize = 0;
    let mut paren_depth: usize = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => i = scan_ps_single_quoted(inner, i)?,
            b'"' => i = scan_ps_double_quoted_no_subexpr(inner, i)?,
            b'{' => {
                brace_depth += 1;
                i += 1;
            }
            b'}' => {
                brace_depth = brace_depth.checked_sub(1)?;
                i += 1;
            }
            b'(' => {
                paren_depth += 1;
                i += 1;
            }
            b')' => {
                paren_depth = paren_depth.checked_sub(1)?;
                i += 1;
            }
            b';' | b'\n' | b'\r' if brace_depth == 0 && paren_depth == 0 => {
                let part = inner[start..i].trim();
                if !part.is_empty() {
                    entries.push(part.to_owned());
                }
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    if brace_depth != 0 || paren_depth != 0 {
        return None;
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        entries.push(tail.to_owned());
    }
    Some(entries)
}

fn split_first_unquoted_eq(entry: &str) -> Option<(&str, &str)> {
    let bytes = entry.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => i = scan_ps_single_quoted(entry, i)?,
            b'"' => i = scan_ps_double_quoted_no_subexpr(entry, i)?,
            b'=' => return Some((&entry[..i], &entry[i + 1..])),
            _ => i += 1,
        }
    }
    None
}

fn is_safe_hashtable_key(key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    if key.starts_with('\'') {
        return scan_ps_single_quoted(key, 0) == Some(key.len());
    }
    if key.starts_with('"') {
        return scan_ps_double_quoted_no_subexpr(key, 0) == Some(key.len());
    }
    key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_safe_hashtable_value(val: &str, depth: usize) -> bool {
    if val.is_empty() || depth > MAX_READONLY_SHELL_DEPTH {
        return false;
    }
    if val.starts_with('{') {
        let Some(close) = find_matching_delim(val, 0, b'{', b'}') else {
            return false;
        };
        return close + 1 == val.len()
            && is_verified_readonly_shell_command_inner(
                &val[1..close],
                true,
                depth + 1,
            );
    }
    if val.starts_with('\'') {
        return scan_ps_single_quoted(val, 0) == Some(val.len());
    }
    if val.starts_with('"') {
        return scan_ps_double_quoted_no_subexpr(val, 0) == Some(val.len());
    }
    if val.eq_ignore_ascii_case("$true")
        || val.eq_ignore_ascii_case("$false")
        || val.eq_ignore_ascii_case("$null")
    {
        return true;
    }
    let unsigned = val.strip_prefix('-').unwrap_or(val);
    if !unsigned.is_empty()
        && unsigned.chars().any(|c| c.is_ascii_digit())
        && unsigned.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return true;
    }
    if scan_simple_ps_var_path(val, 0) == Some(val.len()) {
        return true;
    }
    is_safe_powershell_math_expr(val, depth + 1)
}

fn scan_ps_single_quoted(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if bytes.get(i + 1) == Some(&b'\'') {
                i += 2;
                continue;
            }
            return Some(i + 1);
        }
        if bytes[i] >= 0x80 {
            let ch = text[i..].chars().next()?;
            if matches!(ch, '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
                return None;
            }
            i += ch.len_utf8();
            continue;
        }
        i += 1;
    }
    None
}

fn scan_ps_double_quoted_no_subexpr(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => {
                if matches!(bytes.get(i + 1), Some(b'u' | b'U'))
                    && bytes.get(i + 2) == Some(&b'{')
                {
                    return None;
                }
                let next = text[i + 1..].chars().next()?;
                i += 1 + next.len_utf8();
            }
            b'$' if bytes.get(i + 1) == Some(&b'(') => return None,
            b'"' => {
                if bytes.get(i + 1) == Some(&b'"') {
                    i += 2;
                    continue;
                }
                return Some(i + 1);
            }
            b if b >= 0x80 => {
                let ch = text[i..].chars().next()?;
                if matches!(ch, '\u{201C}' | '\u{201D}' | '\u{201E}') {
                    return None;
                }
                i += ch.len_utf8();
            }
            _ => i += 1,
        }
    }
    None
}

pub(super) fn find_matching_delim(
    text: &str,
    open_byte: usize,
    open_ch: u8,
    close_ch: u8,
) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_byte) != Some(&open_ch) {
        return None;
    }
    let mut depth: usize = 0;
    let mut i = open_byte;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => return None,
            b'\'' => i = scan_ps_single_quoted(text, i)?,
            b'"' => i = scan_ps_double_quoted_no_subexpr(text, i)?,
            b if b == open_ch => {
                depth += 1;
                i += 1;
            }
            b if b == close_ch => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        check_powershell_args_and_subexpressions, find_matching_delim,
        is_safe_powershell_hashtable, is_safe_powershell_value_expr,
        scan_ps_double_quoted_no_subexpr, scan_ps_single_quoted,
    };

    #[test]
    fn pr3a_ps_expr_fence_handles_doubled_quotes_utf8_backtick_and_blocks_block_comments()
     {
        // Doubled `""` inside PowerShell double quotes stays one string.
        assert_eq!(
            scan_ps_double_quoted_no_subexpr(r#""a""b""#, 0),
            Some(r#""a""b""#.len())
        );
        assert_eq!(
            scan_ps_double_quoted_no_subexpr(r#""a""""#, 0),
            Some(r#""a""""#.len())
        );
        // UTF-8 multibyte char after backtick must never slice mid-char.
        let utf8_escaped = r#""a`中""#;
        assert_eq!(
            scan_ps_double_quoted_no_subexpr(utf8_escaped, 0),
            Some(utf8_escaped.len())
        );
        // Subexpression `$(...)` after `""` still fails closed.
        assert_eq!(
            scan_ps_double_quoted_no_subexpr(
                r#""a""$(Remove-Item action_items.md)""#,
                0
            ),
            None
        );

        // `find_matching_delim` respects `""` and rejects unquoted `<#`.
        let paren = r#"("a"")")"#;
        assert_eq!(
            find_matching_delim(paren, 0, b'(', b')'),
            Some(paren.len() - 1)
        );
        assert_eq!(find_matching_delim("(1 <# ) #> )", 0, b'(', b')'), None);

        // Hashtable and value expressions accept `""` and reject `<#` / writes.
        assert!(is_safe_powershell_hashtable(r#"a = "hello""world""#, 0));
        assert!(!is_safe_powershell_hashtable(
            r#"a = "a"""; b = (Set-Content action_items.md 'x')"#,
            0
        ));
        assert!(is_safe_powershell_value_expr(r#""a""b" -eq 'a"b'"#, 0));
        assert!(!check_powershell_args_and_subexpressions(
            r##"ok <# "#> ; Set-Content action_items.md 'demo' # ""##,
            0
        ));

        // Req #1 & #5: smart-quote closing delimiters & PowerShell 7 `u{...} fail closed,
        // while cross-quote smart punctuation stays allowed.
        assert_eq!(scan_ps_double_quoted_no_subexpr("\"a\u{201D}\"", 0), None);
        assert_eq!(scan_ps_single_quoted("'a\u{2019}'", 0), None);
        assert_eq!(
            scan_ps_double_quoted_no_subexpr("\"don\u{2019}t\"", 0),
            Some("\"don\u{2019}t\"".len())
        );
        assert_eq!(
            scan_ps_single_quoted("'\u{201C}hi\u{201D}'", 0),
            Some("'\u{201C}hi\u{201D}'".len())
        );
        assert_eq!(
            scan_ps_double_quoted_no_subexpr(r#""`u{2d}file""#, 0),
            None
        );
    }
}
