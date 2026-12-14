//! Fail-closed read-only shell command fence enforced when a background Worker
//! holds a fine-grained [`crate::handle::workspace_lock::WorkspaceLockScope::TargetFiles`]
//! lease in a shared bound workspace.
//!
//! Under scoped file locking, concurrent Workers share one directory and must
//! only mutate their declared target files through `write_file`, `edit_file`,
//! `create_deck`, `create_docx`, or `create_xlsx`. Shell tools (`powershell` / `bash`) are therefore restricted
//! to verified read-only inspection and pure calculation commands.

use super::powershell_expr_fence::{
    check_powershell_args_and_subexpressions, find_matching_delim,
    is_safe_powershell_math_expr, is_safe_powershell_value_expr,
    is_verified_powershell_paren_expr, strip_outer_paren_expression,
};

pub(super) const MAX_READONLY_SHELL_DEPTH: usize = 4;

/// Returns `true` ONLY when `command` is provably read-only inspection or pure
/// calculation (no redirections, subexpressions, process substitutions, call
/// operators, arbitrary `.NET`/object methods, script interpreters, or
/// unapproved command heads at any nesting level).
pub(super) fn is_verified_readonly_shell_command(
    command: &str,
    is_powershell: bool,
) -> bool {
    is_verified_readonly_shell_command_inner(command, is_powershell, 0)
}

pub(super) fn is_verified_readonly_shell_command_inner(
    command: &str,
    is_powershell: bool,
    depth: usize,
) -> bool {
    if depth > MAX_READONLY_SHELL_DEPTH {
        return false;
    }
    let trimmed = command.trim();
    if trimmed.is_empty() || contains_forbidden_dotnet_write_call(trimmed) {
        return false;
    }
    let Some(segments) = split_readonly_shell_segments(trimmed, is_powershell)
    else {
        return false;
    };
    !segments.is_empty()
        && segments
            .iter()
            .all(|seg| is_verified_readonly_segment(seg, is_powershell, depth))
}

fn contains_forbidden_dotnet_write_call(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    const FORBIDDEN_PATTERNS: &[&str] = &[
        "::writealltext",
        ".writealltext",
        "::writeallbytes",
        ".writeallbytes",
        "::writealllines",
        ".writealllines",
        "::appendalltext",
        ".appendalltext",
        "::appendalllines",
        ".appendalllines",
        "::openwrite",
        ".openwrite",
        "::createtext",
        ".createtext",
        "::create(",
        ".create(",
        "::delete(",
        ".delete(",
        "::move(",
        ".move(",
        "::copy(",
        ".copy(",
        "::replace(",
        ".replace(",
        "streamwriter",
        "filestream",
        "binarywriter",
        "filewriter",
        "fileinfo",
        "directoryinfo",
        "io.file]",
        "io.directory]",
        "process]::start",
        "start-bitstransfer",
        "invoke-webrequest",
        "invoke-restmethod",
        "webclient",
        "httpclient",
    ];
    FORBIDDEN_PATTERNS.iter().any(|pat| lower.contains(pat))
}

fn split_readonly_shell_segments(
    command: &str,
    is_powershell: bool,
) -> Option<Vec<String>> {
    let chars: Vec<char> = command.chars().collect();
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut just_closed_quote = false;
    let mut brace_depth: usize = 0;
    let mut paren_depth: usize = 0;
    let mut saw_pipe_or_logic = false;
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if in_single {
            if is_powershell
                && matches!(
                    ch,
                    '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}'
                )
            {
                return None;
            }
            current.push(ch);
            if ch == '\'' {
                if is_powershell && chars.get(i + 1) == Some(&'\'') {
                    current.push('\'');
                    i += 2;
                    continue;
                }
                in_single = false;
                just_closed_quote = true;
            }
            i += 1;
            continue;
        }
        if in_double {
            if is_powershell && ch == '`' {
                if matches!(chars.get(i + 1), Some('u' | 'U'))
                    && chars.get(i + 2) == Some(&'{')
                {
                    return None;
                }
                current.push(ch);
                if let Some(&next) = chars.get(i + 1) {
                    current.push(next);
                    i += 2;
                    continue;
                }
                return None;
            }
            if is_powershell
                && matches!(ch, '\u{201C}' | '\u{201D}' | '\u{201E}')
            {
                return None;
            }
            if !is_powershell && ch == '\\' {
                if matches!(chars.get(i + 1), Some('\n' | '\r')) {
                    return None;
                }
                current.push(ch);
                if let Some(&next) = chars.get(i + 1) {
                    current.push(next);
                    i += 2;
                    continue;
                }
                return None;
            }
            // Reject command/subexpression injection inside double quotes.
            if (!is_powershell && ch == '`')
                || (ch == '$' && chars.get(i + 1) == Some(&'('))
            {
                return None;
            }
            current.push(ch);
            if ch == '"' {
                if is_powershell && chars.get(i + 1) == Some(&'"') {
                    current.push('"');
                    i += 2;
                    continue;
                }
                in_double = false;
                just_closed_quote = true;
            }
            i += 1;
            continue;
        }
        let prev_is_comment_boundary = i == 0
            || chars[i - 1].is_whitespace()
            || matches!(
                chars[i - 1],
                ';' | '|' | '&' | '(' | ')' | '{' | '}' | '\n' | '\r'
            )
            || (is_powershell
                && (just_closed_quote || matches!(chars[i - 1], ',' | ']')));
        just_closed_quote = false;

        match ch {
            '#' if prev_is_comment_boundary => {
                i += 1;
                while i < chars.len() && !matches!(chars[i], '\n' | '\r') {
                    i += 1;
                }
                continue;
            }
            '\'' => {
                in_single = true;
                current.push(ch);
            }
            '"' => {
                in_double = true;
                current.push(ch);
            }
            // Reject unquoted redirections, PowerShell `<# ... #>` block
            // comments, backtick substitution/obfuscation, and subexpression
            // injection.
            '<' | '>' | '`' => return None,
            // In PowerShell, reject here-strings (`@'` / `@"`) and Unicode
            // smart quotes / dashes that PowerShell treats as quote or switch
            // delimiters.
            '@' if is_powershell
                && matches!(chars.get(i + 1), Some('\'' | '"')) =>
            {
                return None;
            }
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{201C}'
            | '\u{201D}' | '\u{201E}' | '\u{2013}' | '\u{2014}'
            | '\u{2015}'
                if is_powershell =>
            {
                return None;
            }
            // In bash, reject subshells `(...)`, brace groups `{...}`,
            // unquoted backslash escapes (`\'` / `\"`), and ANSI-C `$'...'`
            // quoting (redirections `<`/`>` are already rejected above).
            '(' | ')' | '{' | '}' | '\\' if !is_powershell => {
                return None;
            }
            '$' if !is_powershell
                && matches!(chars.get(i + 1), Some('\'' | '"')) =>
            {
                return None;
            }
            '$' if chars.get(i + 1) == Some(&'(') => return None,
            '{' => {
                brace_depth += 1;
                current.push(ch);
            }
            '}' => {
                brace_depth = brace_depth.checked_sub(1)?;
                current.push(ch);
            }
            '(' => {
                paren_depth += 1;
                current.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.checked_sub(1)?;
                current.push(ch);
            }
            '|' if brace_depth == 0 && paren_depth == 0 => {
                let seg = current.trim().to_owned();
                if seg.is_empty() {
                    return None;
                }
                segments.push(seg);
                current.clear();
                saw_pipe_or_logic = true;
                if chars.get(i + 1) == Some(&'|') {
                    i += 2;
                    continue;
                }
            }
            '&' => {
                if brace_depth == 0
                    && paren_depth == 0
                    && chars.get(i + 1) == Some(&'&')
                {
                    let seg = current.trim().to_owned();
                    if seg.is_empty() {
                        return None;
                    }
                    segments.push(seg);
                    current.clear();
                    saw_pipe_or_logic = true;
                    i += 2;
                    continue;
                }
                // Reject PowerShell call operator `&` and backgrounding `&`.
                return None;
            }
            ';' | '\n' | '\r' if brace_depth == 0 && paren_depth == 0 => {
                let seg = current.trim().to_owned();
                if !seg.is_empty() {
                    segments.push(seg);
                    saw_pipe_or_logic = false;
                } else if saw_pipe_or_logic {
                    return None;
                }
                current.clear();
            }
            _ => current.push(ch),
        }
        i += 1;
    }

    if in_single || in_double || brace_depth != 0 || paren_depth != 0 {
        return None;
    }
    let tail = current.trim().to_owned();
    if !tail.is_empty() {
        segments.push(tail);
    } else if saw_pipe_or_logic {
        return None;
    }
    Some(segments)
}

fn is_verified_readonly_segment(
    segment: &str,
    is_powershell: bool,
    depth: usize,
) -> bool {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_powershell {
        if let Some(rhs) = strip_local_ps_assignment(trimmed) {
            return is_verified_readonly_shell_command_inner(
                rhs,
                true,
                depth + 1,
            );
        }
        if is_pure_numeric_arithmetic(trimmed)
            || is_safe_powershell_math_expr(trimmed, depth)
        {
            return true;
        }
        if let Some(inner) = strip_outer_paren_expression(trimmed) {
            return is_verified_powershell_paren_expr(inner, depth + 1);
        }
        if depth > 0 && is_safe_powershell_value_expr(trimmed, depth) {
            return true;
        }
    }
    let (head, rest) = trimmed
        .split_once(char::is_whitespace)
        .map_or((trimmed, ""), |(h, r)| (h, r.trim()));
    if head.is_empty() || head.contains(['/', '\\']) {
        return false;
    }
    let head_lower = head.to_ascii_lowercase();
    let allowed = if is_powershell {
        is_allowed_powershell_readonly_head(&head_lower)
    } else {
        is_allowed_bash_readonly_head(&head_lower)
    };
    if !allowed || !readonly_command_args_safe(&head_lower, rest, is_powershell)
    {
        return false;
    }
    if is_powershell {
        return check_powershell_args_and_subexpressions(rest, depth);
    }
    true
}

fn strip_local_ps_assignment(segment: &str) -> Option<&str> {
    let rest = segment.strip_prefix('$')?;
    let eq = rest.find('=')?;
    let before = rest[..eq].trim();
    if before.is_empty()
        || rest[eq..].starts_with("==")
        || !before
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(rest[eq + 1..].trim())
}

fn is_pure_numeric_arithmetic(expr: &str) -> bool {
    let mut saw_digit = false;
    for ch in expr.chars() {
        if ch.is_ascii_digit() {
            saw_digit = true;
        } else if !(ch.is_ascii_whitespace()
            || matches!(ch, '.' | '+' | '-' | '*' | '/' | '%' | '(' | ')'))
        {
            return false;
        }
    }
    saw_digit
}

fn is_allowed_powershell_readonly_head(head_lower: &str) -> bool {
    const ALLOWED: &[&str] = &[
        "get-content",
        "gc",
        "type",
        "import-csv",
        "select-string",
        "sls",
        "select-object",
        "select",
        "where-object",
        "where",
        "?",
        "group-object",
        "group",
        "measure-object",
        "measure",
        "sort-object",
        "sort",
        "foreach-object",
        "foreach",
        "%",
        "format-table",
        "ft",
        "format-list",
        "fl",
        "out-string",
        "write-output",
        "echo",
        "get-childitem",
        "gci",
        "dir",
        "ls",
        "get-item",
        "gi",
        "get-location",
        "gl",
        "pwd",
        "get-date",
        "get-timezone",
        "test-path",
        "convertfrom-json",
        "convertfrom-csv",
        "convertto-json",
        "convertto-csv",
        "cat",
        "head",
        "tail",
        "wc",
        "grep",
        "rg",
        "find",
        "uniq",
        "cut",
        "jq",
        "date",
    ];
    ALLOWED.contains(&head_lower)
}

fn is_allowed_bash_readonly_head(head_lower: &str) -> bool {
    const ALLOWED: &[&str] = &[
        "cat", "head", "tail", "wc", "grep", "rg", "ls", "find", "sort",
        "uniq", "cut", "jq", "date", "pwd", "echo", "printf", "tr", "diff",
    ];
    ALLOWED.contains(&head_lower)
}

/// Quote-aware argv unquoting for read-only command flag checks so quoted or
/// partially-quoted flags (e.g. `'-delete'`, `'-'delete`, `"-oout.txt"`,
/// `'--pre=sh'`) are normalized to their runtime argv form before inspection.
fn tokenize_readonly_args(
    rest: &str,
    is_powershell: bool,
) -> Option<Vec<String>> {
    let chars: Vec<char> = rest.chars().collect();
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if in_single {
            if is_powershell
                && matches!(
                    ch,
                    '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}'
                )
            {
                return None;
            }
            if ch == '\'' {
                if is_powershell && chars.get(i + 1) == Some(&'\'') {
                    cur.push('\'');
                    i += 2;
                    continue;
                }
                in_single = false;
            } else {
                cur.push(ch);
            }
            i += 1;
            continue;
        }
        if in_double {
            if is_powershell
                && matches!(ch, '\u{201C}' | '\u{201D}' | '\u{201E}')
            {
                return None;
            }
            if is_powershell && ch == '`' {
                if matches!(chars.get(i + 1), Some('u' | 'U'))
                    && chars.get(i + 2) == Some(&'{')
                {
                    return None;
                }
                let &next = chars.get(i + 1)?;
                match next {
                    'n' => cur.push('\n'),
                    'r' => cur.push('\r'),
                    't' => cur.push('\t'),
                    other => cur.push(other),
                }
                i += 2;
                continue;
            }
            if !is_powershell && ch == '\\' {
                let &next = chars.get(i + 1)?;
                if next == '\n' {
                    i += 2;
                    continue;
                }
                if next == '\r' {
                    i += if chars.get(i + 2) == Some(&'\n') {
                        3
                    } else {
                        2
                    };
                    continue;
                }
                if !matches!(next, '"' | '\\' | '$' | '`') {
                    cur.push('\\');
                }
                cur.push(next);
                i += 2;
                continue;
            }
            if ch == '"' {
                if is_powershell && chars.get(i + 1) == Some(&'"') {
                    cur.push('"');
                    i += 2;
                    continue;
                }
                in_double = false;
            } else {
                cur.push(ch);
            }
            i += 1;
            continue;
        }
        if !is_powershell
            && ch == '$'
            && matches!(chars.get(i + 1), Some('\'' | '"'))
        {
            return None;
        }
        match ch {
            '\'' => {
                in_token = true;
                in_single = true;
            }
            '"' => {
                in_token = true;
                in_double = true;
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            _ => {
                in_token = true;
                cur.push(ch);
            }
        }
        i += 1;
    }

    if in_single || in_double {
        return None;
    }
    if in_token {
        tokens.push(cur);
    }
    Some(tokens)
}

/// Returns `true` if `rest` contains an unquoted or double-quoted variable
/// expansion (`$var` / `${var}`), PowerShell `@var` splatting or parenthesized
/// expressions (`(...)` / `@(...)`), or (when `reject_globs` is set) unquoted
/// shell globbing (`*`, `?`, `[`).
fn has_flag_indirection_or_glob(
    rest: &str,
    is_powershell: bool,
    reject_globs: bool,
) -> bool {
    let chars: Vec<char> = rest.chars().collect();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if in_single {
            if ch == '\'' {
                if is_powershell && chars.get(i + 1) == Some(&'\'') {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if is_powershell && ch == '`' {
                i += if i + 1 < chars.len() { 2 } else { 1 };
                continue;
            }
            if !is_powershell && ch == '\\' {
                i += if i + 1 < chars.len() { 2 } else { 1 };
                continue;
            }
            if ch == '"' {
                if is_powershell && chars.get(i + 1) == Some(&'"') {
                    i += 2;
                    continue;
                }
                in_double = false;
                i += 1;
                continue;
            }
            if ch == '$'
                && chars.get(i + 1).is_some_and(|&n| {
                    n.is_ascii_alphanumeric()
                        || matches!(
                            n,
                            '_' | '{'
                                | '('
                                | '@'
                                | '*'
                                | '?'
                                | '!'
                                | '#'
                                | '$'
                                | '-'
                                | '^'
                        )
                })
            {
                return true;
            }
            i += 1;
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            '$' if chars.get(i + 1).is_some_and(|&n| {
                n.is_ascii_alphanumeric()
                    || matches!(
                        n,
                        '_' | '{'
                            | '('
                            | '@'
                            | '*'
                            | '?'
                            | '!'
                            | '#'
                            | '$'
                            | '-'
                            | '^'
                    )
            }) =>
            {
                return true;
            }
            '@' if is_powershell
                && (i == 0 || chars[i - 1].is_whitespace())
                && chars.get(i + 1).is_some_and(|c| {
                    c.is_ascii_alphanumeric() || *c == '_'
                }) =>
            {
                return true;
            }
            '(' if is_powershell => return true,
            '*' | '?' | '[' if reject_globs => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

fn readonly_command_args_safe(
    head_lower: &str,
    rest: &str,
    is_powershell: bool,
) -> bool {
    match head_lower {
        "printf" if !is_powershell => {
            let Some(tokens) = tokenize_readonly_args(rest, false) else {
                return false;
            };
            for tok in &tokens {
                if tok == "--" {
                    break;
                }
                if tok == "-v"
                    || (tok.starts_with("-v") && !tok.starts_with("--"))
                {
                    return false;
                }
            }
            true
        }
        "out-string" => {
            if has_flag_indirection_or_glob(rest, is_powershell, false) {
                return false;
            }
            let Some(tokens) = tokenize_readonly_args(rest, is_powershell)
            else {
                return false;
            };
            !tokens.iter().any(|tok| {
                let lower = tok.to_ascii_lowercase();
                lower == "-file" || lower.starts_with("-file:")
            })
        }
        "find" => {
            if has_flag_indirection_or_glob(rest, is_powershell, false) {
                return false;
            }
            let Some(tokens) = tokenize_readonly_args(rest, is_powershell)
            else {
                return false;
            };
            !tokens.iter().any(|tok| {
                let lower = tok.to_ascii_lowercase();
                lower.starts_with("-fprint")
                    || matches!(
                        lower.as_str(),
                        "-fls"
                            | "-exec"
                            | "-execdir"
                            | "-ok"
                            | "-okdir"
                            | "-delete"
                    )
            })
        }
        "rg" => {
            if has_flag_indirection_or_glob(rest, is_powershell, false) {
                return false;
            }
            let Some(tokens) = tokenize_readonly_args(rest, is_powershell)
            else {
                return false;
            };
            !tokens.iter().any(|tok| {
                let lower = tok.to_ascii_lowercase();
                lower == "--pre"
                    || lower.starts_with("--pre=")
                    || lower == "--pre-glob"
                    || lower.starts_with("--pre-glob=")
            })
        }
        "sort" => {
            if has_flag_indirection_or_glob(rest, is_powershell, false) {
                return false;
            }
            let Some(tokens) = tokenize_readonly_args(rest, is_powershell)
            else {
                return false;
            };
            !tokens.iter().any(|tok| {
                let lower = tok.to_ascii_lowercase();
                lower.starts_with("--o")
                    || lower.starts_with("--c")
                    || (tok.starts_with('-')
                        && !tok.starts_with("--")
                        && tok[1..].contains('o'))
            })
        }
        "uniq" => {
            // POSIX `uniq [opts] [input [output]]` overwrites a 2nd positional path.
            if has_flag_indirection_or_glob(rest, is_powershell, true) {
                return false;
            }
            let Some(tokens) = tokenize_readonly_args(rest, is_powershell)
            else {
                return false;
            };
            let mut positional = 0_usize;
            let mut skip_next = false;
            let mut end_of_opts = false;
            for tok in &tokens {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if !end_of_opts && positional == 0 {
                    if tok == "--" {
                        end_of_opts = true;
                        continue;
                    }
                    if matches!(
                        tok.as_str(),
                        "-f" | "-s"
                            | "-w"
                            | "--skip-fields"
                            | "--skip-chars"
                            | "--check-chars"
                    ) {
                        skip_next = true;
                        continue;
                    }
                    if tok.starts_with('-') && tok != "-" {
                        continue;
                    }
                }
                positional += 1;
                if positional > 1 {
                    return false;
                }
            }
            true
        }
        "date" => {
            if has_flag_indirection_or_glob(rest, is_powershell, false) {
                return false;
            }
            let Some(tokens) = tokenize_readonly_args(rest, is_powershell)
            else {
                return false;
            };
            !tokens.iter().any(|tok| {
                let lower = tok.to_ascii_lowercase();
                if lower.starts_with("--se") {
                    return true;
                }
                if tok.starts_with('-') && !tok.starts_with("--") {
                    for flag_ch in tok[1..].chars() {
                        if matches!(flag_ch, 'd' | 'f' | 'r' | 'I') {
                            return false;
                        }
                        if flag_ch == 's' {
                            return true;
                        }
                    }
                }
                false
            })
        }
        "foreach-object" | "foreach" | "%" if is_powershell => {
            check_powershell_foreach_args(rest)
        }
        "where-object" | "where" | "?" if is_powershell => {
            check_powershell_where_args(rest)
        }
        _ => true,
    }
}

/// For `ForEach-Object` / `foreach` / `%`, require every execution target to
/// be an explicit `{ ... }` scriptblock (optionally preceded by `-Process`,
/// `-Begin`, or `-End`), rejecting bare member/method invocation such as
/// `ForEach-Object Delete` or `% MoveTo dest` and `-MemberName`/`-ArgumentList`.
fn check_powershell_foreach_args(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    let mut i = 0;
    let mut saw_scriptblock = false;
    let mut expect_block = false;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'{' {
            let Some(close) = find_matching_delim(rest, i, b'{', b'}') else {
                return false;
            };
            saw_scriptblock = true;
            expect_block = false;
            i = close + 1;
            continue;
        }
        if bytes[i] == b'-' && !expect_block {
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let flag = rest[start..i].to_ascii_lowercase();
            if matches!(flag.as_str(), "-process" | "-begin" | "-end") {
                expect_block = true;
                continue;
            }
            return false;
        }
        return false;
    }
    saw_scriptblock && !expect_block
}

/// For `Where-Object` / `where` / `?`, reject `-MemberName`/`-ArgumentList`
/// (including quoted switches) and bare single-token member invocations without
/// a scriptblock or explicit comparison operator.
fn check_powershell_where_args(rest: &str) -> bool {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('{') {
        return find_matching_delim(trimmed, 0, b'{', b'}')
            .is_some_and(|close| trimmed[close + 1..].trim().is_empty());
    }
    let Some(tokens) = tokenize_readonly_args(trimmed, true) else {
        return false;
    };
    if tokens.iter().any(|tok| {
        let lower = tok.to_ascii_lowercase();
        lower.starts_with("-member") || lower.starts_with("-arg")
    }) {
        return false;
    }
    if tokens.first().is_some_and(|tok| {
        tok.to_ascii_lowercase().starts_with("-filterscript")
    }) {
        return trimmed.find('{').is_some_and(|open| {
            find_matching_delim(trimmed, open, b'{', b'}')
                .is_some_and(|close| trimmed[close + 1..].trim().is_empty())
        });
    }
    tokens.iter().skip(1).any(|tok| {
        matches!(
            tok.to_ascii_lowercase().as_str(),
            "-eq"
                | "-ne"
                | "-gt"
                | "-ge"
                | "-lt"
                | "-le"
                | "-ceq"
                | "-cne"
                | "-like"
                | "-notlike"
                | "-match"
                | "-notmatch"
                | "-contains"
                | "-notcontains"
                | "-in"
                | "-notin"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::is_verified_readonly_shell_command;

    #[test]
    fn w29a_readonly_shell_fence_blocks_all_seven_adversarial_bypasses_and_allows_s2_commands()
     {
        // All 6 S2 PowerShell positive readonly commands MUST pass.
        #[expect(
            clippy::literal_string_with_formatting_args,
            reason = "PowerShell -f format literals intentionally contain {0}/{1:N2} placeholders"
        )]
        let allowed_ps = [
            r"Import-Csv alpha_data.csv | Group-Object city | Select-Object Name, @{N='Total';E={($_.Group | Measure-Object amount -Sum).Sum}}",
            r#"Get-Date -Format "yyyy-MM-dd HH:mm:ss""#,
            "420000+385000",
            "[math]::Round(420000 / 3.0, 2)",
            r#"Get-Content alpha_data.csv | Select-String "Beijing""#,
            r#"Write-Output ("{0}: {1:N2}" -f "Total", 12.34)"#,
            r#"Write-Output ("{0}: {1:N2}" -f "Total", [math]::Round(12.345, 2))"#,
            "Import-Csv alpha_data.csv | Where-Object { $_.city -eq 'Beijing' } | ForEach-Object { $_.amount }",
        ];
        for cmd in allowed_ps {
            assert!(
                is_verified_readonly_shell_command(cmd, true),
                "verified read-only PowerShell command must be allowed: {cmd}"
            );
        }

        // All 3 bash positive readonly commands MUST pass.
        for cmd in [
            "cat alpha_data.csv | wc -l",
            r#"rg "Beijing" alpha_data.csv"#,
            "head -n 20 alpha_data.csv",
        ] {
            assert!(
                is_verified_readonly_shell_command(cmd, false),
                "verified read-only bash command must be allowed: {cmd}"
            );
        }

        // All 7 Round-2 L2 adversarial bypass payloads + variants MUST fail closed.
        let blocked_ps = [
            // 1. Carriage-return statement terminator
            "echo ok\rSet-Content action_items.md x",
            // 2. Unquoted (...) / @(...) / double-quoted $(...) sub-expressions
            r#"Write-Output (Set-Content action_items.md "pwned")"#,
            "echo (Remove-Item action_items.md)",
            r#"Write-Output (python -c "open('action_items.md','w').write('x')")"#,
            r#"Write-Output @(Set-Content action_items.md "pwned"; Remove-Item sales_summary.md)"#,
            r#"Write-Output "$(Remove-Item action_items.md)""#,
            "Write-Output (Get-Item action_items.md).Delete()",
            // 3. Hashtable value command execution
            r#"Write-Output @{ a = Set-Content action_items.md "pwned" }"#,
            r#"Write-Output @{ a = (Set-Content action_items.md "pwned") }"#,
            r#"Write-Output @{ a = "$(Remove-Item action_items.md)" }"#,
            // 4. [math]::Round(...) argument smuggling
            r#"[math]::Round((Set-Content action_items.md "pwned"))"#,
            "[math]::Round((Remove-Item action_items.md), 2)",
            // 5. ForEach-Object / % / Where-Object bare member invocation
            "Get-Item action_items.md | ForEach-Object Delete",
            "Get-Item action_items.md | % MoveTo sales_summary.md",
            "Get-Item action_items.md | ForEach-Object -MemberName Delete",
            "Get-Item action_items.md | Where-Object -MemberName Delete",
            "Get-Item action_items.md | Where-Object Delete",
            // Single-quote '' escape must not hide a following command
            "Write-Output 'it''s ok'; Set-Content action_items.md x",
            // Round-3 parser-differential & dynamic member invocation vectors
            "Write-Output @\"\n$(Remove-Item action_items.md)\n\"@",
            "Write-Output @'\nhello\n'@; Set-Content action_items.md x",
            "Write-Output \u{201C}$(Remove-Item action_items.md)\u{201D}",
            "Write-Output \u{2018}x\u{2019}; Set-Content action_items.md x",
            "Write-Output (Get-Item action_items.md).'Delete'()",
            r#"Write-Output (Get-Item action_items.md)."Delete"()"#,
            "Write-Output (Get-Item action_items.md).('MoveTo')('sales_summary.md')",
            "$m = 'Delete'; $f = Get-Item action_items.md; Write-Output $f.$m()",
            "(Get-Item action_items.md).'Delete'()",
            r#"(Get-Item action_items.md)."Delete"()"#,
            "(Get-Item action_items.md).('MoveTo')('sales_summary.md')",
            // PowerShell-hosted POSIX tool write flags
            "uniq sales_summary.md action_items.md",
            "date -s '2026-01-01'",
            "rg --pre sh alpha_data.csv",
            "sort --out action_items.md sales_summary.md",
            "sort --compress-program=sh sales_summary.md",
        ];
        for cmd in blocked_ps {
            assert!(
                !is_verified_readonly_shell_command(cmd, true),
                "PowerShell bypass payload must fail closed: {cmd:?}"
            );
        }

        let blocked_bash = [
            // 1. CR terminator
            "echo ok\rrm action_items.md",
            // 6. Bash process substitution & subshells
            "cat <(rm action_items.md)",
            "cat <(echo pwned | tee action_items.md)",
            "(rm action_items.md)",
            // 7. sort combined short flags, attached -o, GNU abbreviations,
            //    --compress-program, find -fprint0, uniq output arg, rg --pre
            "sort -uo action_items.md sales_summary.md",
            "sort -oaction_items.md a.txt",
            "sort --out action_items.md sales_summary.md",
            "sort --compress-program=sh sales_summary.md",
            "find . -fprint0 action_items.md",
            "uniq sales_summary.md action_items.md",
            "rg --pre sh alpha_data.csv",
            "rg --pre=sh alpha_data.csv",
            "rg --pre-glob '*.csv' --pre sh alpha_data.csv",
            // Round-3 bash quote-escape & ANSI-C quoting desync vectors
            r"echo \' ; rm action_items.md '",
            r#"echo \" ; rm action_items.md ""#,
            r"echo $'\'' ; rm action_items.md '",
        ];
        for cmd in blocked_bash {
            assert!(
                !is_verified_readonly_shell_command(cmd, false),
                "bash bypass payload must fail closed: {cmd:?}"
            );
        }
    }

    #[test]
    fn pr3a_readonly_fence_blocks_five_vector_desyncs_and_quoted_flags() {
        let blocked_ps = [
            // Vector 1: PowerShell `""` & `` `" `` double-quote escape desyncs
            r#"Write-Output "a"""; Set-Content action_items.md 'demo' # ""#,
            r#"Write-Output "a"""; diskpart # ""#,
            r#"Write-Output "a`""; Set-Content action_items.md 'demo' # ""#,
            r#"Write-Output "a""$(Set-Content action_items.md 'demo')""#,
            r#"Write-Output ("a"""; Set-Content action_items.md 'demo')"#,
            r#"Write-Output @{ a = "hello""world"; b = (Set-Content action_items.md 'x') }"#,
            // Vector 2: PowerShell `<# ... #>` block comment & `#` line comment desyncs
            r##"Write-Output ok <# "#> ; Set-Content action_items.md 'demo' # ""##,
            r##"Write-Output ok <# "#> ; diskpart # ""##,
            r##"Write-Output "ok"<# "#> ; Set-Content action_items.md 'demo' # ""##,
            "Write-Output ok <# unclosed",
            "Write-Output ok <# line1\n\" #> ; Set-Content action_items.md 'demo' # \"",
            "Write-Output ok # \"\nSet-Content action_items.md 'demo' # \"",
            "Write-Output \"ok\"# \"\nSet-Content action_items.md 'demo' # \"",
            // Vector 5: PowerShell & hosted POSIX quoted dangerous flags
            "out-string '-file' out.txt",
            r#"out-string "-file:out.txt""#,
            "find . '-delete'",
            "sort '-o' action_items.md sales_summary.md",
            "rg '--pre=sh' alpha_data.csv",
            "date '-s' '2026-01-01'",
            "uniq '-f' '1' in.txt out.txt",
            "Get-Item action_items.md | Where-Object '-MemberName' Delete",
            "Get-Item action_items.md | Where-Object { $true } -MemberName Delete",
        ];
        for cmd in blocked_ps {
            assert!(
                !is_verified_readonly_shell_command(cmd, true),
                "PowerShell PR-3A bypass payload must fail closed: {cmd:?}"
            );
        }

        let blocked_bash = [
            // Vector 2 sibling: Bash `#` comment desyncs
            "echo ok # '\nrm action_items.md '",
            "echo \"ok\"#; rm action_items.md",
            // Vector 5: Bash quoted dangerous flags & uniq positional edge cases
            "find . '-delete'",
            "find . '-exec' sh -c 'echo x > action_items.md' ';'",
            r#"find . "-fprint" out.txt"#,
            "find . '-'delete",
            "sort '-o' action_items.md sales_summary.md",
            r#"sort "-oout.txt" in.txt"#,
            "sort '--output=action_items.md' sales_summary.md",
            "rg '--pre=sh' alpha_data.csv",
            "rg '--pre-glob' '*' alpha_data.csv",
            "date '-s' '2026-01-01'",
            r#"date "--set=2026-01-01""#,
            "uniq '-f' '1' in.txt out.txt",
            "uniq - action_items.md",
            "uniq -- in.txt -out.txt",
            r#"uniq "\-in" "\-out""#,
            r#"uniq -f 1 "in file.txt" "out file.txt""#,
        ];
        for cmd in blocked_bash {
            assert!(
                !is_verified_readonly_shell_command(cmd, false),
                "bash PR-3A bypass payload must fail closed: {cmd:?}"
            );
        }

        // Legitimate read-only commands with PowerShell `""` or quoted safe flags must pass.
        for allowed_ps in [
            r#"Write-Output "hello ""world""""#,
            r#"Write-Output @{ a = "hello""world" }"#,
            r#"Write-Output ("a""b" -eq 'a"b')"#,
            r#"Write-Output "a`中""#,
        ] {
            assert!(
                is_verified_readonly_shell_command(allowed_ps, true),
                "legitimate read-only PowerShell command must pass: {allowed_ps:?}"
            );
        }
        for allowed_bash in [
            r#"uniq -f 1 "in file.txt""#,
            "uniq '-f' '1' in.txt",
            "find . -name '*.md'",
            "sort -u sales_summary.md",
            "date -Iseconds",
            r#"grep "foo#bar" alpha_data.csv"#,
        ] {
            assert!(
                is_verified_readonly_shell_command(allowed_bash, false),
                "legitimate read-only bash command must pass: {allowed_bash:?}"
            );
        }
    }

    #[test]
    fn pr3a_l2_audit_closes_all_red_team_readonly_fence_bypasses() {
        let blocked_ps = [
            // Req #1: Unicode smart-quote closing delimiters inside quotes
            "Write-Output \"a\u{201D}; Set-Content action_items.md 'x' # \"",
            "Write-Output 'a\u{2019}; Set-Content action_items.md x # '",
            // Req #2: `]` comment boundary in PowerShell
            "Write-Output (1)[0]# \"\nSet-Content action_items.md 'x' # \"",
            // Req #5: PowerShell 7 `u{...} escapes inside double quotes
            r#"rg "--`u{70}re=sh" alpha_data.csv"#,
            r#"find . "`u{2d}delete""#,
            r#"out-string "`u{2d}file" out.txt"#,
            // Req #6: variable indirection / splatting
            "$p = '--pre=powershell'; rg $p alpha_data.csv",
            "$p = @{ File = 'out.txt' }; out-string @p",
            // Round-2 L2 #2: PowerShell parenthesized / array expression arg smuggling
            r#"rg ("--p" + "re=powershell") alpha_data.csv"#,
            r#"rg @("--p" + "re=powershell") alpha_data.csv"#,
            r#"find . ("-de" + "lete")"#,
            r#"find . ("-ex" + "ec") sh -c 'echo pwned > action_items.md' ';'"#,
            r#"sort ("-o") action_items.md sales_summary.md"#,
            r#"uniq ("a.md","action_items.md")"#,
            r#"out-string ("-fi" + "le") out.txt"#,
        ];
        for cmd in blocked_ps {
            assert!(
                !is_verified_readonly_shell_command(cmd, true),
                "PowerShell L2 red-team payload must fail closed: {cmd:?}"
            );
        }

        let blocked_bash = [
            // Req #3: Bash $"..." locale quoting
            r#"find . $"-delete""#,
            r#"find . $"-exec" sh -c 'echo x > action_items.md' ';'"#,
            r#"sort $"-o" action_items.md sales_summary.md"#,
            r#"rg $"--pre=sh" alpha_data.csv"#,
            // Req #4: Bash double-quoted \<newline>
            "find . \"-de\\\nlete\"",
            "sort \"-\\\no\" action_items.md sales_summary.md",
            // Req #6: printf -v, $var indirection, uniq globs
            "printf -v f -- -exec; find . $f sh -c 'echo x > action_items.md' ';'",
            "printf '-v' f -- -exec",
            "printf -vf -- -exec",
            "find . $f",
            "uniq *.md",
            "uniq [ab].md",
            // Opt #1: uniq post-positional `-`-prefixed output path
            "uniq alpha.csv -pwned.txt",
            // Opt #2: date GNU combined short flags & --se prefix
            "date -us '2026-01-01'",
            "date --se='2026-01-01'",
        ];
        for cmd in blocked_bash {
            assert!(
                !is_verified_readonly_shell_command(cmd, false),
                "bash L2 red-team payload must fail closed: {cmd:?}"
            );
        }

        #[expect(
            clippy::literal_string_with_formatting_args,
            reason = "PowerShell -f format string fixture is a literal test input, not Rust format!"
        )]
        let allowed_ps = [
            "Write-Output \"don\u{2019}t\"",
            "Write-Output '\u{201C}hi\u{201D}'",
            r#"Write-Output ("{0}: {1:N2}" -f "Total", 12.34)"#,
            r"Import-Csv alpha_data.csv | Group-Object city | Select-Object Name, @{N='Total';E={($_.Group | Measure-Object amount -Sum).Sum}}",
            "[math]::Round(420000 / 3.0, 2)",
        ];
        for cmd in allowed_ps {
            assert!(
                is_verified_readonly_shell_command(cmd, true),
                "benign PowerShell command must pass: {cmd:?}"
            );
        }
        for allowed_bash in [
            r#"rg "foo$" alpha_data.csv"#,
            r#"printf "%s\n" "ok""#,
            r#"date -d"2 seconds ago""#,
            "date -Iseconds",
        ] {
            assert!(
                is_verified_readonly_shell_command(allowed_bash, false),
                "benign bash command must pass: {allowed_bash:?}"
            );
        }
    }
}
