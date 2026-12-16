//! YAML subset used by opus front matter.
//!
//! Scalars, string lists, and one level of nested scalar maps are accepted.
//! Anchors, tags, merge keys, multi-document streams, and flow maps are
//! rejected. A flow list of scalars is accepted because character aliases in
//! the format example are written that way; block lists remain the form this
//! crate inserts itself.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontValue {
    Scalar(String),
    List(Vec<String>),
    Map(Vec<(String, String)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontMatter {
    entries: Vec<(String, FrontValue)>,
}

impl FrontMatter {
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&FrontValue> {
        self.entries
            .iter()
            .rev()
            .find(|(entry_key, _)| entry_key == key)
            .map(|(_, value)| value)
    }

    #[must_use]
    pub fn scalar(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(FrontValue::Scalar(text)) => Some(text.as_str()),
            _ => None,
        }
    }

    #[must_use]
    pub fn list(&self, key: &str) -> Option<&[String]> {
        match self.get(key) {
            Some(FrontValue::List(items)) => Some(items.as_slice()),
            _ => None,
        }
    }

    #[must_use]
    pub fn schema_version(&self) -> Option<u32> {
        self.scalar("schema_version")?.parse().ok()
    }

    #[must_use]
    pub fn id(&self) -> Option<&str> {
        let id = self.scalar("id")?;
        if id.is_empty() { None } else { Some(id) }
    }
}

pub fn parse_front_matter(lines: &[String]) -> Result<FrontMatter, String> {
    let mut entries = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let raw = &lines[index];
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            index += 1;
            continue;
        }
        if is_forbidden_line(trimmed) {
            return Err(format!("unsupported front matter syntax: {trimmed}"));
        }
        if is_indented(raw) {
            return Err(format!(
                "indented line without a parent key: {trimmed}"
            ));
        }
        let Some((key, value)) = split_key(trimmed) else {
            return Err(format!("expected a key: {trimmed}"));
        };
        if value.starts_with('{') || is_forbidden_value(value) {
            return Err(format!("unsupported front matter value for {key}"));
        }
        if value.starts_with('[') {
            let list = parse_flow_list(value)?;
            entries.push((key.to_string(), FrontValue::List(list)));
            index += 1;
            continue;
        }
        if !value.is_empty() {
            entries.push((key.to_string(), FrontValue::Scalar(unquote(value))));
            index += 1;
            continue;
        }
        let Some(next) = next_significant(lines, index + 1) else {
            entries.push((key.to_string(), FrontValue::Scalar(String::new())));
            index += 1;
            continue;
        };
        let next_line = &lines[next];
        if is_indented(next_line) && next_line.trim_start().starts_with("- ") {
            let (list, consumed) = take_list(lines, index + 1)?;
            entries.push((key.to_string(), FrontValue::List(list)));
            index = consumed;
            continue;
        }
        if is_indented(next_line) && split_key(next_line.trim()).is_some() {
            let (pairs, consumed) = take_map(lines, index + 1)?;
            entries.push((key.to_string(), FrontValue::Map(pairs)));
            index = consumed;
            continue;
        }
        entries.push((key.to_string(), FrontValue::Scalar(String::new())));
        index += 1;
    }
    Ok(FrontMatter { entries })
}

pub fn split_key(trimmed: &str) -> Option<(&str, &str)> {
    let ascii = trimmed.find(':');
    let wide = trimmed.find('：');
    let index = match (ascii, wide) {
        (Some(ascii_at), Some(wide_at)) => Some(ascii_at.min(wide_at)),
        (Some(ascii_at), None) => Some(ascii_at),
        (None, Some(wide_at)) => Some(wide_at),
        (None, None) => None,
    }?;
    let key = trimmed[..index].trim();
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        return None;
    }
    let colon_width = trimmed[index..].chars().next()?.len_utf8();
    Some((key, trimmed[index + colon_width..].trim()))
}

pub fn unquote(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix('"')
        .and_then(|body| body.strip_suffix('"'))
    {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|body| body.strip_suffix('\''))
    {
        return inner.replace("''", "'");
    }
    trimmed.to_string()
}

fn is_indented(line: &str) -> bool {
    line.starts_with(' ') || line.starts_with('\t')
}

fn is_forbidden_line(trimmed: &str) -> bool {
    trimmed.starts_with('&')
        || trimmed.starts_with('*')
        || trimmed.starts_with("<<")
        || trimmed.starts_with("!!")
}

fn is_forbidden_value(value: &str) -> bool {
    value.starts_with('&')
        || value.starts_with('*')
        || value.starts_with("!!")
        || value.starts_with("<<")
}

fn next_significant(lines: &[String], start: usize) -> Option<usize> {
    lines
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, line)| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !trimmed.starts_with('#')
        })
        .map(|(index, _)| index)
}

fn take_list(
    lines: &[String],
    start: usize,
) -> Result<(Vec<String>, usize), String> {
    let mut items = Vec::new();
    let mut index = start;
    while index < lines.len() {
        let raw = &lines[index];
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            index += 1;
            continue;
        }
        if !is_indented(raw) {
            break;
        }
        let Some(item) = trimmed.strip_prefix("- ") else {
            return Err(format!("expected a list item: {trimmed}"));
        };
        if item.starts_with('[')
            || item.starts_with('{')
            || is_forbidden_value(item)
        {
            return Err(
                "nested front matter collections are not supported".to_string()
            );
        }
        items.push(unquote(item));
        index += 1;
    }
    Ok((items, index))
}

fn take_map(
    lines: &[String],
    start: usize,
) -> Result<(Vec<(String, String)>, usize), String> {
    let mut pairs = Vec::new();
    let mut index = start;
    while index < lines.len() {
        let raw = &lines[index];
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            index += 1;
            continue;
        }
        if !is_indented(raw) {
            break;
        }
        if trimmed.starts_with("- ") {
            return Err(
                "nested front matter collections are not supported".to_string()
            );
        }
        let Some((key, value)) = split_key(trimmed) else {
            return Err(format!("expected a nested key: {trimmed}"));
        };
        if value.is_empty()
            || value.starts_with('[')
            || value.starts_with('{')
            || is_forbidden_value(value)
        {
            return Err(format!("nested value for {key} must be a scalar"));
        }
        pairs.push((key.to_string(), unquote(value)));
        index += 1;
    }
    Ok((pairs, index))
}

fn parse_flow_list(raw: &str) -> Result<Vec<String>, String> {
    let Some(inner) = raw
        .trim()
        .strip_prefix('[')
        .and_then(|body| body.strip_suffix(']'))
    else {
        return Err("malformed flow list".to_string());
    };
    if inner.contains('[') || inner.contains('{') {
        return Err(
            "nested front matter collections are not supported".to_string()
        );
    }
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quoted: Option<char> = None;
    for ch in inner.chars() {
        match quoted {
            Some(quote) if ch == quote => {
                quoted = None;
                current.push(ch);
            }
            None if ch == '"' || ch == '\'' => {
                quoted = Some(ch);
                current.push(ch);
            }
            None if ch == ',' => {
                items.push(unquote(&current));
                current.clear();
            }
            Some(_) | None => current.push(ch),
        }
    }
    if quoted.is_some() {
        return Err("unclosed quote in flow list".to_string());
    }
    if !current.trim().is_empty() {
        items.push(unquote(&current));
    }
    Ok(items)
}
