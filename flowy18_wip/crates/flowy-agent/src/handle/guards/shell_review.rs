//! Eligibility for independent review only. Never grants execution.
use std::path::Path;

/// Keep opaque programs, arbitrary invocations and credentials out of review.
/// The reviewer needs the whole script, including any final pipeline stages.
pub(super) fn inspection(
    tool: &str,
    command: &str,
    cwd: &Path,
) -> Option<String> {
    let cwd = cwd.to_str()?;
    // A Windows extended drive path is local. Keep its original spelling in
    // the evidence, but distinguish the prefix from a network share.
    let local = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
    if local != cwd && local.as_bytes().get(1) != Some(&b':') {
        return None;
    }
    if command.len() > 8192
        || cwd.len() > 2048
        || [command, local].into_iter().any(|text| {
            let lower = text.to_ascii_lowercase();
            crate::title::redact_search_text(text) != text
                || [
                    "password", "secret", "token", "bearer", "api_key",
                    "api-key", "apikey", "sk-", "://", "//", r"\\",
                ]
                .iter()
                .any(|s| lower.contains(s))
        })
    {
        return None;
    }
    let eligible = match tool {
        "powershell" => powershell_inspection(command),
        "bash" => bash_inspection(command),
        _ => false,
    };
    eligible.then(|| {
        serde_json::json!({
            "shell":tool, "cwd":cwd, "command":command
        })
        .to_string()
    })
}

// Admit local variables, literal arrays and control flow around inspection
// cmdlets. Reject unknown words even inside branches and nested expressions.
fn powershell_inspection(command: &str) -> bool {
    let mut inspection = false;
    let mut rest = command;
    while let Some(ch) = rest.chars().next() {
        let token = rest;
        rest = &rest[ch.len_utf8()..];
        match ch {
            ' ' | '\t' | '\r' | '\n' | '(' | ')' | '{' | '}' | ',' | ';'
            | '|' | '=' => {}
            '@' if rest.starts_with('(') => {}
            '"' | '\'' => {
                let Some((literal, tail)) = rest.split_once(ch) else {
                    return false;
                };
                if literal.contains([
                    '$', '`', '‘', '’', '‚', '‛', '“', '”', '„', '‟', '\n',
                    '\r',
                ]) {
                    return false;
                }
                rest = tail;
            }
            '$' if rest
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') =>
            {
                rest = rest.trim_start_matches(|c: char| {
                    c.is_ascii_alphanumeric() || c == '_'
                });
            }
            '0'..='9' => {}
            '-' | 'a'..='z' | 'A'..='Z' => {
                rest = rest.trim_start_matches(|c: char| {
                    c.is_ascii_alphabetic() || c == '-'
                });
                match token[..token.len() - rest.len()]
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "get-childitem" | "gci" | "get-item" | "get-content"
                    | "test-path" | "select-string" | "import-csv" => {
                        inspection = true
                    }
                    "foreach" | "in" | "if" | "else" | "elseif"
                    | "write-output" | "select-object" | "sort-object"
                    | "measure-object" | "format-table" | "fullname"
                    | "name" | "length" | "lastwritetime" | "extension"
                    | "directoryname" | "silentlycontinue" | "stop"
                    | "ignore" | "-path" | "-literalpath" | "-filter"
                    | "-include" | "-exclude" | "-file" | "-directory"
                    | "-recurse" | "-depth" | "-erroraction" | "-first"
                    | "-last" | "-property" | "-expandproperty" | "-force"
                    | "-descending" | "-pattern" | "-totalcount" | "-raw" => {}
                    _ => return false,
                }
            }
            _ => return false,
        }
    }
    inspection
}

// For simple Bash loops, require a literal command head for every statement.
fn bash_inspection(command: &str) -> bool {
    if command.contains([
        '\\', '`', '&', '<', '>', '(', ')', '{', '}', '#', '\'', '"', '=',
    ]) {
        return false;
    }
    let mut inspection = false;
    for segment in command.split([';', '\n', '|']) {
        let segment = segment.trim();
        let mut words = segment.split_whitespace();
        match words.next() {
            None => {}
            Some("done" | "do") if words.next().is_none() => {}
            Some("for")
                if words.next().is_some() && words.next() == Some("in") => {}
            Some(_) => {
                let leaf =
                    segment.strip_prefix("do ").unwrap_or(segment).trim();
                if !matches!(leaf.split_whitespace().next(), Some("ls" | "cat" | "wc" | "head" | "tail" | "grep" | "echo"))
                    || !super::readonly_shell_fence::is_verified_readonly_shell_command(leaf, false) {
                    return false;
                }
                inspection = true;
            }
        }
    }
    inspection
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guardian_receives_complete_search_only_after_readonly_fence_misses() {
        let command = r#"$paths = @("C:\Downloads", "C:\Desktop")
foreach ($p in $paths) { if (Test-Path $p) { Get-ChildItem -Path $p -Recurse -Filter "*销售*" -File -ErrorAction SilentlyContinue | Select-Object -First 20 FullName, Length, LastWriteTime } }
Write-Output "---xlsx search---"
Get-ChildItem -Path "C:\Users" -Recurse -Include "*.xlsx" -File -ErrorAction SilentlyContinue -Depth 4 | Select-Object -First 20 FullName"#;
        let cwd = Path::new(".");
        assert_eq!(
            flowy_agent_core::tools::evaluate_shell_command(command, cwd),
            flowy_agent_core::tools::ShellPolicyDecision::Allow
        );
        assert!(!super::super::readonly_shell_fence::is_verified_readonly_shell_command(command, true));
        let payload = inspection("powershell", command, cwd).unwrap();
        let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["command"], command);
        assert_eq!(value["cwd"], ".");
        assert!(
            inspection("bash", "for f in *.csv; do wc -l $f; done", cwd)
                .is_some()
        );
    }

    #[test]
    fn guardian_never_gets_mixed_writes_secrets_or_truncated_scripts() {
        for suffix in [
            "Remove-Item x",
            "git clean -f",
            "Set-Content x y",
            "Invoke-WebRequest x",
            "Write-Output \"$(del x)\"",
            "& $cmd",
            "Write-Output 'API_KEY=private'",
            "Get-Item $env:PATH",
            "gci > out",
        ] {
            assert!(
                inspection(
                    "powershell",
                    &format!("Get-ChildItem; {suffix}"),
                    Path::new(".")
                )
                .is_none(),
                "{suffix}"
            );
        }
        assert!(
            inspection("powershell", &"gci;".repeat(2100), Path::new("."))
                .is_none()
        );
        assert!(
            inspection("bash", "for f in *; do rm $f; done", Path::new("."))
                .is_none()
        );
    }
}
