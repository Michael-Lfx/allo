//! Shell command tokenization, directory-change tracking, and expansion predicates.

use std::path::{Path, PathBuf};

use super::has_reserved_device_component;
use super::skill_path_resolver::{
    lexical_join, normalize_local_path, same_local_path, strip_file_uri_prefix,
};

pub(super) struct ShellWord {
    pub(super) text: String,
    pub(super) unclosed_quote: bool,
    pub(super) has_expansion: bool,
    /// Set when this word was separated from the previous one by whitespace
    /// rather than by `;`, `|`, `&`, or another command boundary. A directory
    /// change and its path argument arrive as two words in that case.
    pub(super) continues_command: bool,
}

/// Appends the directory a `cd` / `pushd` / `Set-Location` argument names.
///
/// The new base is the lexical join of the path onto the directory that is
/// current when the command runs. Canonicalization happens later, per
/// candidate, so a directory the command itself creates (`mkdir scripts &&
/// cd scripts`) is still tracked. A target that cannot be one directory is
/// ignored and the previous base stays current.
pub(super) fn apply_directory_target(
    word: &ShellWord,
    bases: &mut Vec<PathBuf>,
) {
    if word.has_expansion || word.unclosed_quote {
        return;
    }
    apply_directory_target_text(&word.text, bases);
}

pub(super) fn apply_directory_target_text(
    target: &str,
    bases: &mut Vec<PathBuf>,
) {
    let current = bases.last().cloned().unwrap_or_default();
    let raw = strip_file_uri_prefix(target.trim());
    if raw.is_empty()
        || raw.contains('\0')
        || crate::local_path::has_unc_or_device_prefix(raw)
        || has_reserved_device_component(Path::new(raw))
        || is_drive_relative_path(raw)
        || raw.contains(char::is_whitespace)
    {
        return;
    }
    // Normalize so a rooted target (`/work/...`, `\work\...`) picks up the same
    // drive prefix as the skill roots. A purely lexical join leaves the root
    // without that prefix, and later relative paths then compare unequal.
    let joined = normalize_local_path(&lexical_join(&current, Path::new(raw)));
    if let Some(previous) = bases.last()
        && same_local_path(previous, &joined)
    {
        return;
    }
    bases.push(joined);
}

/// Returns the path argument of a directory-changing command word.
///
/// Only a command and one path inside the same word are recognized. Options
/// and extra arguments make the target ambiguous, so those words are skipped;
/// a bare command is handled by [`is_directory_change_command`] and consumes
/// the next word instead.
pub(super) fn directory_change_target(
    text: &str,
    is_powershell: bool,
) -> Option<&str> {
    let (command, rest) = text.split_once(char::is_whitespace)?;
    let rest = rest.trim();
    if rest.is_empty() || rest.contains(char::is_whitespace) {
        return None;
    }
    is_directory_change_command(command, is_powershell).then_some(rest)
}

fn command_name(text: &str) -> &str {
    let name = text
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(text)
        .trim_matches('"')
        .trim_matches('\'');
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name)
}

pub(super) fn is_directory_change_command(
    text: &str,
    is_powershell: bool,
) -> bool {
    if text.contains(char::is_whitespace) {
        return false;
    }
    let name = command_name(text);
    if is_powershell {
        name.eq_ignore_ascii_case("cd")
            || name.eq_ignore_ascii_case("chdir")
            || name.eq_ignore_ascii_case("pushd")
            || name.eq_ignore_ascii_case("set-location")
            || name.eq_ignore_ascii_case("sl")
    } else {
        name == "cd" || name == "pushd"
    }
}

pub(super) fn is_directory_pop_command(
    text: &str,
    is_powershell: bool,
) -> bool {
    if text.contains(char::is_whitespace) {
        return false;
    }
    let name = command_name(text);
    if is_powershell {
        name.eq_ignore_ascii_case("popd")
            || name.eq_ignore_ascii_case("pop-location")
    } else {
        name == "popd"
    }
}

/// Options whose following argument is the directory, not another flag.
pub(super) fn is_directory_option(text: &str, is_powershell: bool) -> bool {
    if is_powershell {
        text.eq_ignore_ascii_case("-path")
            || text.eq_ignore_ascii_case("-literalpath")
    } else {
        text == "-P" || text == "-L" || text == "--"
    }
}

pub(super) fn env_percent_expansion_start(raw: &str) -> Option<usize> {
    let first = raw.find('%')?;
    let rest = &raw[first + 1..];
    let second = rest.find('%')?;
    (second > 0).then_some(first)
}

pub(super) fn has_shell_expansion(raw: &str) -> bool {
    raw.contains(['$', '*', '?', '`', '{', '}', '[', ']'])
        || raw.contains('~')
        || env_percent_expansion_start(raw).is_some()
}

/// A path the shell expands from a home directory before this guard can see it.
///
/// `~` and `~/...` do that in both bash and PowerShell. `$HOME`, `${HOME}`,
/// `$env:USERPROFILE`, and `%USERPROFILE%` do it through the environment.
/// Installed skills live under that profile, and the expanded text has no
/// static prefix, so the marker check never sees it. A tilde later in a name
/// (`file~1`) is a literal character and is not matched here.
pub(super) fn starts_with_home_expansion(raw: &str) -> bool {
    if let Some(rest) = raw.strip_prefix('~') {
        // `~+` and `~-` are bash's current and previous directories.
        if rest.starts_with(['+', '-']) {
            return false;
        }
        return true;
    }
    const HOME_PREFIXES: &[&str] = &[
        "$home",
        "${home}",
        "$env:userprofile",
        "$env:home",
        "%userprofile%",
        "%home%",
    ];
    let lower = raw.to_ascii_lowercase();
    HOME_PREFIXES.iter().any(|prefix| {
        let Some(rest) = lower.strip_prefix(prefix) else {
            return false;
        };
        rest.is_empty() || rest.starts_with(['/', '\\'])
    })
}

/// PowerShell drive-qualified relative path (`C:foo`, `C:..\skills`).
///
/// The shell resolves it from the process's current directory on that drive,
/// which is not the workspace directory this guard tracked.
pub(super) fn is_drive_relative_path(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !matches!(bytes.get(2), Some(b'\\' | b'/'))
}

/// Returns `true` when `raw` contains a colon outside an ordinary Windows
/// absolute drive prefix (`C:\...` / `C:/...`).
pub(super) fn has_colon_outside_drive_root(raw: &str) -> bool {
    if !raw.contains(':') {
        return false;
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return raw[2..].contains(':');
    }
    true
}

/// Returns `true` strictly for non-path PowerShell syntax fragments containing
/// colons (`[math]::Round`, `"{0}\t{3:P2}"`, `yyyy-MM-dd HH:mm:ss`,
/// `-ErrorAction:SilentlyContinue`, `$env:PATH`) so they are not falsely
/// rejected as NTFS Alternate Data Streams while real ADS (`secret.txt:ads`,
/// `secret.txt::$DATA`, `foo/bar:baz`), drive-relative paths (`C:..\skills`),
/// UNC/device prefixes, and reserved device names stay 100% fail-closed.
pub(super) fn is_non_path_powershell_expression(raw: &str) -> bool {
    if !raw.contains(':')
        || raw.contains('\0')
        || raw.contains("..")
        || crate::local_path::has_unc_or_device_prefix(raw)
        || is_drive_relative_path(raw)
    {
        return false;
    }
    is_powershell_static_member(raw)
        || is_dotnet_composite_format(raw)
        || is_datetime_format_or_iso(raw)
        || is_powershell_switch_colon(raw)
        || is_powershell_scoped_variable(raw)
}

fn is_powershell_static_member(raw: &str) -> bool {
    if raw.contains(['/', '\\']) || !raw.starts_with('[') {
        return false;
    }
    let Some((type_part, member)) = raw.split_once("]::") else {
        return false;
    };
    let inner_type = &type_part[1..];
    if inner_type.is_empty()
        || inner_type.contains(':')
        || !inner_type.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '.' | '_' | ',' | '+' | '[' | ']')
        })
    {
        return false;
    }
    !member.is_empty()
        && !member.contains(':')
        && member
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && member
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
}

fn is_dotnet_composite_format(raw: &str) -> bool {
    if !raw.contains('{') || !raw.contains('}') || raw.contains('/') {
        return false;
    }
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let valid_escape =
                matches!(bytes.get(i + 1), Some(b't' | b'n' | b'r'))
                    && bytes.get(i + 2).is_none_or(|next| {
                        !(next.is_ascii_alphanumeric()
                            || matches!(
                                next,
                                b'_' | b'.' | b'-' | b'/' | b'\\'
                            ))
                    });
            if !valid_escape {
                return false;
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    let mut idx = 0;
    let mut matched_placeholder = false;
    while idx < bytes.len() {
        if bytes[idx] == b'{' {
            // Reject filename-glued single tokens where identifier/path chars
            // directly precede `{` (e.g. `foo{0}:ads`, `foo{0:N2}`, `secret{0::$DATA}`).
            if idx > 0 {
                let preceded_by_escape = idx >= 2
                    && bytes[idx - 2] == b'\\'
                    && matches!(bytes[idx - 1], b't' | b'n' | b'r');
                if !preceded_by_escape
                    && (bytes[idx - 1].is_ascii_alphanumeric()
                        || matches!(bytes[idx - 1], b'.' | b'_' | b'-'))
                {
                    return false;
                }
            }
            let start = idx + 1;
            let Some(rel_close) = raw[start..].find('}') else {
                return false;
            };
            let inside = &raw[start..start + rel_close];
            let digit_end = inside
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(inside.len());
            if digit_end == 0 {
                return false;
            }
            let tail = &inside[digit_end..];
            if !is_valid_dotnet_placeholder_tail(tail) {
                return false;
            }
            matched_placeholder = true;
            idx = start + rel_close + 1;
            // Allow a single trailing literal label `:` ONLY when followed by
            // whitespace or end-of-string (e.g. `"{0}: {1:N2}"`), never when
            // followed by NTFS stream characters (`{0}:ads`).
            if bytes.get(idx) == Some(&b':')
                && bytes.get(idx + 1).is_none_or(u8::is_ascii_whitespace)
            {
                idx += 1;
            }
            continue;
        }
        if bytes[idx] == b':' {
            return false;
        }
        idx += 1;
    }
    matched_placeholder
}

fn is_valid_dotnet_placeholder_tail(tail: &str) -> bool {
    if tail.is_empty() {
        return true;
    }
    let fmt_opt = if let Some(after_comma) = tail.strip_prefix(',') {
        let (align_part, fmt) = after_comma
            .split_once(':')
            .map_or((after_comma, None), |(a, f)| (a, Some(f)));
        let digits = align_part.strip_prefix('-').unwrap_or(align_part);
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        fmt
    } else if let Some(fmt) = tail.strip_prefix(':') {
        Some(fmt)
    } else {
        return false;
    };
    let Some(fmt) = fmt_opt else {
        return true;
    };
    !fmt.is_empty()
        && !fmt.contains([':', '$', '/', '\\'])
        && fmt.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '.' | ',' | '#' | '%' | '+' | '-' | ' ')
        })
}

fn is_datetime_format_or_iso(raw: &str) -> bool {
    if raw.contains(['/', '\\']) {
        return false;
    }
    let mut saw_colon_token = false;
    for token in raw.split_whitespace() {
        if !token.contains(':') {
            continue;
        }
        if !is_time_or_iso_token(token) {
            return false;
        }
        saw_colon_token = true;
    }
    saw_colon_token
}

fn is_time_or_iso_token(token: &str) -> bool {
    let time_part = if let Some((date, rest)) = token.split_once('T') {
        if date.is_empty()
            || !date.chars().all(|c| {
                c.is_ascii_digit() || matches!(c, 'y' | 'M' | 'd' | '-')
            })
        {
            return false;
        }
        rest
    } else {
        token
    };
    let time_core = time_part.strip_suffix('Z').unwrap_or(time_part);
    let time_core = if let Some(pos) = time_core.rfind(['+', '-']) {
        let tz = &time_core[pos + 1..];
        if !is_simple_time_parts(tz, 2) {
            return false;
        }
        &time_core[..pos]
    } else {
        time_core
    };
    is_simple_time_parts(time_core, 3)
}

fn is_simple_time_parts(part: &str, max_segments: usize) -> bool {
    let segs: Vec<&str> = part.split(':').collect();
    if segs.len() < 2 || segs.len() > max_segments {
        return false;
    }
    segs.iter().all(|seg| {
        if seg.is_empty() {
            return false;
        }
        let (head, frac) = seg
            .split_once('.')
            .map_or((*seg, None), |(h, f)| (h, Some(f)));
        let frac_ok = frac.is_none_or(|f| {
            !f.is_empty()
                && (f.chars().all(|c| c.is_ascii_digit())
                    || f.chars().all(|c| matches!(c, 'f' | 'F')))
        });
        if !frac_ok {
            return false;
        }
        (head.len() <= 2 && head.chars().all(|c| c.is_ascii_digit()))
            || matches!(
                head,
                "H" | "HH"
                    | "h"
                    | "hh"
                    | "m"
                    | "mm"
                    | "s"
                    | "ss"
                    | "f"
                    | "ff"
                    | "fff"
                    | "t"
                    | "tt"
                    | "z"
                    | "zz"
                    | "zzz"
                    | "K"
            )
    })
}

fn is_powershell_switch_colon(raw: &str) -> bool {
    if raw.contains(['/', '\\']) || !raw.starts_with('-') {
        return false;
    }
    let Some((flag, value)) = raw[1..].split_once(':') else {
        return false;
    };
    let flag_lower = flag.to_ascii_lowercase();
    let value_lower = value.to_ascii_lowercase();
    match flag_lower.as_str() {
        "erroraction" | "warningaction" | "informationaction"
        | "progressaction" => matches!(
            value_lower.as_str(),
            "silentlycontinue"
                | "stop"
                | "continue"
                | "inquire"
                | "ignore"
                | "suspend"
        ),
        "confirm" | "whatif" | "force" | "recurse" | "verbose" | "debug"
        | "nonewline" | "notypeinformation" | "passthru" | "raw" => {
            matches!(value_lower.as_str(), "$true" | "$false" | "0" | "1")
        }
        _ => false,
    }
}

fn is_powershell_scoped_variable(raw: &str) -> bool {
    if raw.contains(['/', '\\']) || !raw.starts_with('$') {
        return false;
    }
    let Some((scope, ident)) = raw[1..].split_once(':') else {
        return false;
    };
    let known_scope = [
        "env", "script", "global", "local", "private", "using", "variable",
    ]
    .iter()
    .any(|candidate| scope.eq_ignore_ascii_case(candidate));
    known_scope
        && !ident.is_empty()
        && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(super) fn contains_nested_shell_boundary(raw: &str) -> bool {
    raw.chars().any(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                '\'' | '"' | ';' | '|' | '&' | '(' | ')' | '<' | '>' | ','
            )
    })
}

pub(super) fn strip_matching_quotes(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &raw[1..raw.len() - 1]
    } else {
        raw
    }
}

pub(super) fn extract_shell_words(
    command: &str,
    is_powershell: bool,
) -> Vec<ShellWord> {
    let mut words = Vec::new();
    let mut chars = command.chars().peekable();
    let mut current = String::new();
    let mut quoted = false;
    let mut unclosed_quote = false;
    let mut has_expansion = false;
    let mut continues_command = false;

    let flush = |words: &mut Vec<ShellWord>,
                 current: &mut String,
                 quoted: &mut bool,
                 unclosed_quote: &mut bool,
                 has_expansion: &mut bool,
                 continues_command: &mut bool| {
        if !current.is_empty() || *quoted {
            let text = std::mem::take(current);
            let expansion =
                *has_expansion || env_percent_expansion_start(&text).is_some();
            words.push(ShellWord {
                text,
                unclosed_quote: *unclosed_quote,
                has_expansion: expansion,
                continues_command: *continues_command,
            });
            *quoted = false;
            *unclosed_quote = false;
            *has_expansion = false;
            *continues_command = false;
        }
    };

    while let Some(ch) = chars.next() {
        if ch.is_whitespace()
            || matches!(ch, ';' | '|' | '&' | '(' | ')' | '<' | '>' | ',')
        {
            // Whitespace keeps the next word in the same simple command, so
            // `cd scripts` can be told apart from `cd; scripts`.
            let continues_next =
                ch.is_whitespace() && (!current.is_empty() || quoted);
            flush(
                &mut words,
                &mut current,
                &mut quoted,
                &mut unclosed_quote,
                &mut has_expansion,
                &mut continues_command,
            );
            continues_command = continues_next;
            continue;
        }
        match ch {
            '\'' => {
                quoted = true;
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '\'' {
                        if is_powershell && chars.peek() == Some(&'\'') {
                            chars.next();
                            current.push('\'');
                        } else {
                            closed = true;
                            break;
                        }
                    } else {
                        if matches!(inner, '*' | '?') {
                            has_expansion = true;
                        }
                        current.push(inner);
                    }
                }
                if !closed {
                    unclosed_quote = true;
                }
            }
            '"' => {
                quoted = true;
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '"' {
                        closed = true;
                        break;
                    }
                    if is_powershell && inner == '`' {
                        if let Some(escaped) = chars.next() {
                            current.push(escaped);
                        }
                        continue;
                    }
                    if !is_powershell && inner == '\\' {
                        if let Some(&next) = chars.peek()
                            && matches!(next, '"' | '\\' | '$' | '`')
                        {
                            chars.next();
                            current.push(next);
                            continue;
                        }
                        current.push('\\');
                        continue;
                    }
                    if matches!(inner, '$' | '`' | '*' | '?') {
                        has_expansion = true;
                    }
                    current.push(inner);
                }
                if !closed {
                    unclosed_quote = true;
                }
            }
            '`' if is_powershell => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                } else {
                    has_expansion = true;
                }
            }
            '\\' if !is_powershell => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                } else {
                    current.push('\\');
                }
            }
            other => {
                if matches!(
                    other,
                    '$' | '*' | '?' | '`' | '{' | '}' | '[' | ']'
                ) {
                    has_expansion = true;
                }
                current.push(other);
            }
        }
    }

    flush(
        &mut words,
        &mut current,
        &mut quoted,
        &mut unclosed_quote,
        &mut has_expansion,
        &mut continues_command,
    );
    words
}
