//! Proactive briefs reference this occurrence's exact, still visible sources.
//! The desktop presents the canonical task links separately from plain text.
use super::{Draft, Source};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    items: Vec<Item>,
    #[serde(default)]
    text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    fingerprint: String,
}

fn fingerprint(operation: &str, source: &Source) -> Result<String, String> {
    let body = serde_json::to_vec(&(operation, source))
        .map_err(|_| "invalid source")?;
    Ok(format!("{:x}", Sha256::digest(body)))
}
pub fn candidates(
    operation: &str,
    sources: &[Source],
) -> Result<String, String> {
    let mut items = Vec::new();
    for (i, source) in sources.iter().enumerate() {
        items.push(json!({"id":source.task_id,"fingerprint":fingerprint(operation,source)?,
            "ref":format!("item:{}",i+1),"question":source.prompt}));
    }
    serde_json::to_string(&items).map_err(|_| "invalid sources".into())
}
pub fn schema() -> Value {
    json!({"type":"object","required":["items"],"additionalProperties":false,"properties":{
        "text":{"type":"string","maxLength":6000},
        "items":{"type":"array","items":{"type":"object","required":["id","fingerprint"],"additionalProperties":false,
            "properties":{"id":{"type":"string"},"fingerprint":{"type":"string"}}}}
    }})
}

static ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[([^\[\]\n]*)\]\((item:[0-9]+(?:, ?item:[0-9]+)*)\)").unwrap()
});
static EXTERNAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)[\[\]]|<[^\s>]|[a-z][a-z0-9+.-]*://|www\.|[^\s@]+@[^\s@]+\.[a-z]",
    )
    .unwrap()
});
static VISIBLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[^\s\p{Default_Ignorable_Code_Point}]").unwrap()
});

pub(super) fn render_proposal(
    operation: &str,
    sources: &[Source],
    raw: &str,
) -> Result<Option<Draft>, String> {
    let Proposal { items, text } =
        serde_json::from_str(raw).map_err(|_| "invalid proposal")?;
    if items.is_empty() && text.trim().is_empty() {
        return Ok(None);
    }
    if items.is_empty()
        || text.trim().is_empty()
        || text.encode_utf16().count() > 6000
        || text.contains('\0')
        || text.contains("![")
    {
        return Err("invalid brief text".into());
    }
    let mut allowed: HashMap<_, _> = sources
        .iter()
        .enumerate()
        .map(|(i, s)| (s.task_id.as_str(), (i, s)))
        .collect();
    let mut selected = vec![];
    let mut refs = HashSet::new();
    for entry in items {
        let (index, source) = allowed
            .remove(entry.id.as_str())
            .ok_or("unknown or repeated item")?;
        if entry.fingerprint != fingerprint(operation, source)? {
            return Err("brief fact changed".into());
        }
        selected.push(source.clone());
        refs.insert(format!("item:{}", index + 1));
    }
    let mut marked = HashSet::new();
    for cap in ITEM.captures_iter(&text) {
        if !VISIBLE.is_match(&cap[1]) {
            return Err("empty label".into());
        }
        for target in cap[2].split(',') {
            marked.insert(target.trim().to_owned());
        }
    }
    let plain = ITEM.replace_all(text.trim(), "$1");
    if refs != marked || EXTERNAL.is_match(&plain) {
        return Err("invalid source marks or foreign link".into());
    }
    Ok(Some(Draft {
        text: plain.into_owned(),
        sources: selected,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_words_and_sources_must_match_the_same_occurrence() {
        let rows = ["a", "b"].map(|key| Source {
            task_id: key.into(),
            revision: 1,
            wait_id: key.into(),
            prompt: "Confirm?".into(),
        });
        let op = "daily/one/2030-01-01";
        let item = |i: usize| json!({"id":rows[i].task_id,"fingerprint":fingerprint(op,&rows[i]).unwrap()});
        let make =
            |text: &str| json!({"text":text,"items":[item(1)]}).to_string();
        let raw = make("[请答复](item:2)");
        let ok = render_proposal(op, &rows, &raw).unwrap().unwrap();
        assert_eq!(ok.sources, vec![rows[1].clone()]);
        assert_eq!(ok.text, "请答复");
        assert!(render_proposal("daily/two/2030-01-01", &rows, &raw).is_err());
        let mut changed = rows.clone();
        changed[1].revision = 2;
        assert!(render_proposal(op, &changed, &raw).is_err());
        for text in [
            "unlinked",
            "[link](item:1)",
            "[link](item:2,item:1)",
            "![img](item:2)",
            "[\u{200b}](item:2)",
            "[link](item:2) www.example.org",
            "[x](item:2)<b>",
            "[x](item:2) ab@ex.org",
        ] {
            assert!(render_proposal(op, &rows, &make(text)).is_err(), "{text}");
        }
        let dup = json!({"text":"[q](item:1)","items":[item(0),item(0)]});
        assert!(render_proposal(op, &rows, &dup.to_string()).is_err());
        let both = json!({"text":"[questions](item:1, item:2)","items":[item(0),item(1)]});
        assert_eq!(
            render_proposal(op, &rows, &both.to_string())
                .unwrap()
                .unwrap()
                .text,
            "questions"
        );
        assert_eq!(
            render_proposal(op, &rows, r#"{"items":[]}"#).unwrap(),
            None
        );
    }
}
