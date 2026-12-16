//! Save normalization.
//!
//! Missing file ids and scene anchors are inserted. A duplicated id keeps the
//! first occurrence and reissues the later one. Body text, indentation, and
//! the file's newline style stay as they were. A schema newer than v1 is left
//! untouched.

use std::collections::HashSet;
use std::path::Path;

use crate::front_matter::{FrontMatter, split_key, unquote};
use crate::id::{IdFault, IdPrefix, is_stable_id, new_id};
use crate::opus_path::is_forbidden_opus_sidecar;
use crate::text_shape::OwnedText;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizeOutcome {
    pub text: String,
    pub changed: bool,
    pub issued: Vec<IssuedId>,
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedId {
    pub id: String,
    pub previous: Option<String>,
    pub role: IssuedRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssuedRole {
    File,
    Scene,
}

#[derive(Debug, thiserror::Error)]
pub enum NormalizeFault {
    #[error(transparent)]
    Entropy(#[from] IdFault),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("refusing to write a .flowy sidecar inside an opus folder")]
    ForbiddenSidecar,
}

pub fn normalize_on_save(
    source: &str,
    file_prefix: IdPrefix,
) -> Result<NormalizeOutcome, IdFault> {
    let text = OwnedText::parse(source);
    if let Some(message) = text.front_error() {
        return Ok(unchanged(
            source,
            vec![format!("front matter 无法解析，文件未改写：{message}")],
        ));
    }
    if let Some(version) =
        text.front_matter().and_then(FrontMatter::schema_version)
        && version > 1
    {
        return Ok(unchanged(
            source,
            vec![format!(
                "schema_version {version} 高于当前解析器，文件未改写"
            )],
        ));
    }

    let mut lines = text.lines().to_vec();
    let mut issued = Vec::new();
    let mut notices = Vec::new();
    ensure_front_matter(&mut lines, file_prefix, &mut issued)?;
    let mut seen = HashSet::new();
    reissue_file_ids(
        &mut lines,
        file_prefix,
        &mut seen,
        &mut issued,
        &mut notices,
    )?;
    reissue_scene_anchors(&mut lines, &mut seen, &mut issued, &mut notices)?;
    let rendered = text.render(&lines);
    Ok(NormalizeOutcome {
        changed: rendered != source,
        text: rendered,
        issued,
        notices,
    })
}

pub fn normalize_file(
    path: &Path,
    file_prefix: IdPrefix,
) -> Result<NormalizeOutcome, NormalizeFault> {
    if is_forbidden_opus_sidecar(path) {
        return Err(NormalizeFault::ForbiddenSidecar);
    }
    let source = flowy_core::fs::read_to_string(path)?;
    let outcome = normalize_on_save(&source, file_prefix)?;
    if outcome.changed {
        flowy_core::persistence::atomic_write_durable(
            path,
            outcome.text.as_bytes(),
        )?;
    }
    Ok(outcome)
}

#[must_use]
pub fn normalization_observation(outcome: &NormalizeOutcome) -> String {
    let mut lines = Vec::new();
    for issued in &outcome.issued {
        if issued.previous.is_some() {
            continue;
        }
        match issued.role {
            IssuedRole::File => lines.push(format!("补发 {}", issued.id)),
            IssuedRole::Scene => lines.push(format!("补发场次 {}", issued.id)),
        }
    }
    lines.extend(outcome.notices.iter().cloned());
    lines.join("\n")
}

fn unchanged(source: &str, notices: Vec<String>) -> NormalizeOutcome {
    NormalizeOutcome {
        text: source.to_string(),
        changed: false,
        issued: Vec::new(),
        notices,
    }
}

fn ensure_front_matter(
    lines: &mut Vec<String>,
    file_prefix: IdPrefix,
    issued: &mut Vec<IssuedId>,
) -> Result<(), IdFault> {
    if lines.first().is_none_or(|line| line != "---")
        || fence_close(lines).is_none()
    {
        let id = new_id(file_prefix)?;
        lines.insert(0, "---".to_string());
        lines.insert(1, "schema_version: 1".to_string());
        lines.insert(2, format!("id: {id}"));
        lines.insert(3, "---".to_string());
        issued.push(IssuedId {
            id,
            previous: None,
            role: IssuedRole::File,
        });
        return Ok(());
    }
    let close = fence_close(lines).unwrap_or(lines.len());
    if find_top_key(lines, close, "schema_version").is_none() {
        lines.insert(1, "schema_version: 1".to_string());
    }
    let close = fence_close(lines).unwrap_or(lines.len());
    if find_top_key(lines, close, "id").is_none() {
        let id = new_id(file_prefix)?;
        let insert_at = find_top_key(lines, close, "schema_version")
            .map_or(1, |index| index + 1);
        lines.insert(insert_at, format!("id: {id}"));
        issued.push(IssuedId {
            id,
            previous: None,
            role: IssuedRole::File,
        });
    }
    Ok(())
}

fn reissue_file_ids(
    lines: &mut [String],
    file_prefix: IdPrefix,
    seen: &mut HashSet<String>,
    issued: &mut Vec<IssuedId>,
    notices: &mut Vec<String>,
) -> Result<(), IdFault> {
    let Some(close) = fence_close(lines) else {
        return Ok(());
    };
    for line in lines.iter_mut().take(close).skip(1) {
        if top_key(line) != Some("id") {
            continue;
        }
        let current = id_on_line(line).unwrap_or_default();
        if is_stable_id(&current) && seen.insert(current.clone()) {
            continue;
        }
        let replacement = new_id(file_prefix)?;
        let previous = if current.is_empty() {
            None
        } else {
            Some(current)
        };
        if let Some(previous_id) = previous.as_deref() {
            if seen.contains(previous_id) {
                notices.push(format!(
                    "重复标识 {previous_id} 已改为 {replacement}"
                ));
            } else {
                notices.push(format!(
                    "标识 {previous_id} 不符合格式，已改为 {replacement}"
                ));
            }
        }
        *line = format!("id: {replacement}");
        seen.insert(replacement.clone());
        issued.push(IssuedId {
            id: replacement,
            previous,
            role: IssuedRole::File,
        });
    }
    Ok(())
}

fn reissue_scene_anchors(
    lines: &mut [String],
    seen: &mut HashSet<String>,
    issued: &mut Vec<IssuedId>,
    notices: &mut Vec<String>,
) -> Result<(), IdFault> {
    let start = fence_close(lines).map_or(0, |close| close + 1);
    for line in lines.iter_mut().skip(start) {
        if line.starts_with("###") || !line.starts_with("## ") {
            continue;
        }
        let existing = line.strip_prefix("## ").and_then(split_scene_anchor);
        if let Some((title, anchor)) = existing {
            if seen.insert(anchor.clone()) {
                continue;
            }
            let replacement = new_id(IdPrefix::Scene)?;
            notices.push(format!("重复标识 {anchor} 已改为 {replacement}"));
            *line = scene_line(&title, &replacement);
            seen.insert(replacement.clone());
            issued.push(IssuedId {
                id: replacement,
                previous: Some(anchor),
                role: IssuedRole::Scene,
            });
            continue;
        }
        let replacement = new_id(IdPrefix::Scene)?;
        let base = line.trim_end().to_string();
        *line = append_anchor(&base, &replacement);
        seen.insert(replacement.clone());
        issued.push(IssuedId {
            id: replacement,
            previous: None,
            role: IssuedRole::Scene,
        });
    }
    Ok(())
}

fn scene_line(title: &str, id: &str) -> String {
    let mut line = String::from("## ");
    line.push_str(title);
    append_anchor_into(&mut line, id);
    line
}

fn append_anchor(base: &str, id: &str) -> String {
    let mut line = base.to_string();
    append_anchor_into(&mut line, id);
    line
}

fn append_anchor_into(line: &mut String, id: &str) {
    line.push_str(" {#");
    line.push_str(id);
    line.push('}');
}

fn split_scene_anchor(rest: &str) -> Option<(String, String)> {
    let start = rest.rfind(" {#")?;
    let token = rest.get(start + 1..)?;
    let id = token.strip_prefix("{#")?.strip_suffix('}')?;
    if !crate::id::is_scene_id(id) {
        return None;
    }
    Some((rest[..start].trim_end().to_string(), id.to_string()))
}

fn fence_close(lines: &[String]) -> Option<usize> {
    if lines.first().is_some_and(|line| line == "---") {
        return lines
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, line)| line.as_str() == "---")
            .map(|(index, _)| index);
    }
    None
}

fn find_top_key(lines: &[String], end: usize, key: &str) -> Option<usize> {
    lines
        .iter()
        .enumerate()
        .take(end)
        .skip(1)
        .find(|(_, line)| top_key(line) == Some(key))
        .map(|(index, _)| index)
}

fn top_key(line: &str) -> Option<&str> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    split_key(line).map(|(key, _)| key)
}

fn id_on_line(line: &str) -> Option<String> {
    split_key(line).map(|(_, value)| unquote(value))
}
