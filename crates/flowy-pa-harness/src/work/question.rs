use super::Outcome;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const MAX_PROMPT_CHARS: usize = 1000;

const ALLOWED_FIELDS: [&str; 9] = [
    "id",
    "question",
    "type",
    "options",
    "freeText",
    "optional",
    "defaults",
    "defaultText",
    "optionDescriptions",
];

pub(super) const DESCRIPTION: &str = "Ask the guardian for essential missing information in this task using structured questions (single, multi, or text). Suspends work until the user answers. Information questions only; it cannot request or grant approval. Keep the full rendered prompt within 1000 characters.";

pub(super) fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "questions": {
                "type": "array",
                "minItems": 1,
                "description": "One or more concise information questions for the guardian. Keep the rendered prompt within 1000 characters.",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Unique non-empty identifier for this question."
                        },
                        "question": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Clear question text in the guardian's language."
                        },
                        "type": {
                            "type": "string",
                            "enum": ["single", "multi", "text"],
                            "description": "Question kind: single choice, multiple choice, or free text."
                        },
                        "options": {
                            "type": "array",
                            "minItems": 1,
                            "uniqueItems": true,
                            "items": { "type": "string", "minLength": 1 },
                            "description": "Required non-empty list of option labels for single or multi questions. Omit for text questions."
                        },
                        "freeText": {
                            "type": "boolean",
                            "description": "When true on a single or multi question, allows replying with a custom answer beyond the listed options."
                        },
                        "optional": {
                            "type": "boolean",
                            "description": "When true, marks the question as optional."
                        },
                        "defaults": {
                            "type": "array",
                            "uniqueItems": true,
                            "items": { "type": "string", "minLength": 1 },
                            "description": "Recommended option labels from options (choice questions only; at most one for single)."
                        },
                        "defaultText": {
                            "type": "string",
                            "description": "Suggested default text for text questions only (may be empty). Omit for choice questions."
                        },
                        "optionDescriptions": {
                            "type": "object",
                            "additionalProperties": { "type": "string" },
                            "description": "Optional descriptions keyed by exact labels in options (choice questions only)."
                        }
                    },
                    "required": ["id", "question", "type"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["questions"],
        "additionalProperties": false
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Single,
    Multi,
    Text,
}

struct Question<'a> {
    question: &'a str,
    kind: Kind,
    options: Vec<&'a str>,
    defaults: HashSet<&'a str>,
    descriptions: HashMap<&'a str, &'a str>,
    default_text: Option<&'a str>,
    free_text: bool,
    optional: bool,
}

fn non_empty_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
) -> Outcome<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing or invalid {key}"))
}

fn optional_bool(obj: &Map<String, Value>, key: &str) -> Outcome<bool> {
    match obj.get(key) {
        None => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("{key} must be a boolean")),
    }
}

fn parse_questions(args: &Value) -> Outcome<Vec<Question<'_>>> {
    let Some(root) = args.as_object() else {
        return Err("invalid question".into());
    };
    if root.len() != 1 {
        return Err("unexpected fields in ask_question".into());
    }
    let Some(items) = root.get("questions").and_then(Value::as_array) else {
        return Err("questions must be a non-empty array".into());
    };
    if items.is_empty() {
        return Err("questions must be a non-empty array".into());
    }
    let mut seen_ids = HashSet::with_capacity(items.len());
    items
        .iter()
        .map(|item| parse_question(item, &mut seen_ids))
        .collect()
}

fn parse_question<'a>(
    value: &'a Value,
    seen_ids: &mut HashSet<&'a str>,
) -> Outcome<Question<'a>> {
    let Some(obj) = value.as_object() else {
        return Err("each question must be an object".into());
    };
    if obj
        .keys()
        .any(|key| !ALLOWED_FIELDS.contains(&key.as_str()))
    {
        return Err("unexpected field in question".into());
    }
    let id = non_empty_str(obj, "id")?;
    if !seen_ids.insert(id) {
        return Err("duplicate question id".into());
    }
    let question = non_empty_str(obj, "question")?;
    let kind = match obj.get("type").and_then(Value::as_str) {
        Some("single") => Kind::Single,
        Some("multi") => Kind::Multi,
        Some("text") => Kind::Text,
        _ => return Err("type must be single, multi, or text".into()),
    };
    let optional = optional_bool(obj, "optional")?;
    let free_text = optional_bool(obj, "freeText")?;

    if kind == Kind::Text {
        if obj.contains_key("options")
            || obj.contains_key("defaults")
            || obj.contains_key("optionDescriptions")
        {
            return Err(
                "text questions cannot specify choice options or defaults"
                    .into(),
            );
        }
        let default_text = match obj.get("defaultText") {
            None => None,
            Some(v) => Some(
                v.as_str()
                    .ok_or_else(|| "defaultText must be a string".to_owned())?
                    .trim(),
            ),
        };
        return Ok(Question {
            question,
            kind,
            options: Vec::new(),
            defaults: HashSet::new(),
            descriptions: HashMap::new(),
            default_text,
            free_text,
            optional,
        });
    }

    if obj.contains_key("defaultText") {
        return Err("defaultText is only allowed on text questions".into());
    }
    let Some(raw_options) = obj.get("options").and_then(Value::as_array) else {
        return Err("choice questions require a non-empty options list".into());
    };
    if raw_options.is_empty() {
        return Err("choice questions require a non-empty options list".into());
    }
    let mut options = Vec::with_capacity(raw_options.len());
    let mut option_set = HashSet::with_capacity(raw_options.len());
    for item in raw_options {
        let Some(label) =
            item.as_str().map(str::trim).filter(|s| !s.is_empty())
        else {
            return Err("each option must be a non-empty string".into());
        };
        if !option_set.insert(label) {
            return Err("duplicate option label".into());
        }
        options.push(label);
    }

    let mut defaults = HashSet::new();
    if let Some(raw_defaults) = obj.get("defaults") {
        let Some(list) = raw_defaults.as_array() else {
            return Err("defaults must be an array of option labels".into());
        };
        if kind == Kind::Single && list.len() > 1 {
            return Err("single choice allows at most one default".into());
        }
        for item in list {
            let Some(label) = item.as_str().map(str::trim) else {
                return Err("defaults must contain only listed options".into());
            };
            if !option_set.contains(label) || !defaults.insert(label) {
                return Err("defaults must contain only listed options".into());
            }
        }
    }

    let mut descriptions = HashMap::new();
    if let Some(raw_descriptions) = obj.get("optionDescriptions") {
        let Some(map) = raw_descriptions.as_object() else {
            return Err(
                "optionDescriptions must be a map of option labels to strings"
                    .into(),
            );
        };
        for (raw_key, raw_val) in map {
            let key = raw_key.trim();
            let Some(desc) = raw_val.as_str().map(str::trim) else {
                return Err("optionDescriptions values must be strings".into());
            };
            if !option_set.contains(key)
                || descriptions.insert(key, desc).is_some()
            {
                return Err(
                    "optionDescriptions keys must match listed options".into(),
                );
            }
        }
    }

    Ok(Question {
        question,
        kind,
        options,
        defaults,
        descriptions,
        default_text: None,
        free_text,
        optional,
    })
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
}

fn is_chinese(questions: &[Question<'_>]) -> bool {
    questions.iter().any(|q| {
        contains_cjk(q.question)
            || q.options.iter().copied().any(contains_cjk)
            || q.descriptions.values().copied().any(contains_cjk)
            || q.default_text.is_some_and(contains_cjk)
    })
}

fn format_question(out: &mut String, q: &Question<'_>, zh: bool) {
    out.push_str(q.question);
    match (q.kind == Kind::Multi, q.optional, zh) {
        (true, true, true) => out.push_str("（可多选，可选）"),
        (true, false, true) => out.push_str("（可多选）"),
        (false, true, true) => out.push_str("（可选）"),
        (true, true, false) => {
            out.push_str(" (select all that apply, optional)")
        }
        (true, false, false) => out.push_str(" (select all that apply)"),
        (false, true, false) => out.push_str(" (optional)"),
        (false, false, _) => {}
    }

    if q.kind == Kind::Text {
        if let Some(default) = q.default_text {
            out.push('\n');
            if zh {
                out.push_str("默认：");
                if default.is_empty() {
                    out.push_str("（空）");
                } else {
                    out.push_str(default);
                }
            } else {
                out.push_str("Default: ");
                if default.is_empty() {
                    out.push_str("(empty)");
                } else {
                    out.push_str(default);
                }
            }
        }
        return;
    }

    for &label in &q.options {
        out.push_str("\n- ");
        out.push_str(label);
        if q.defaults.contains(label) {
            out.push_str(if zh { "（推荐）" } else { " (recommended)" });
        }
        if let Some(&desc) = q.descriptions.get(label)
            && !desc.is_empty()
        {
            out.push_str(if zh { "：" } else { ": " });
            out.push_str(desc);
        }
    }

    if q.free_text {
        out.push('\n');
        out.push_str(if zh {
            "也可直接回复其他内容。"
        } else {
            "Or reply with your own answer."
        });
    }
}

pub(super) fn render(args: &Value) -> Outcome<String> {
    let questions = parse_questions(args)?;
    let zh = is_chinese(&questions);
    let mut out = String::new();
    for (idx, q) in questions.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n");
        }
        format_question(&mut out, q, zh);
    }
    if out.chars().count() > MAX_PROMPT_CHARS {
        return Err(format!(
            "question prompt exceeds {MAX_PROMPT_CHARS} characters"
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_exposes_structured_questions_without_extra_fields() {
        let def = schema();
        assert_eq!(def["required"], json!(["questions"]));
        assert_eq!(def["additionalProperties"], false);
        let item = &def["properties"]["questions"]["items"];
        assert_eq!(item["required"], json!(["id", "question", "type"]));
        assert_eq!(item["additionalProperties"], false);
        assert_eq!(
            item["properties"]["type"]["enum"],
            json!(["single", "multi", "text"])
        );
        for key in ALLOWED_FIELDS {
            assert!(item["properties"].get(key).is_some(), "missing {key}");
        }
    }

    #[test]
    fn renders_chinese_single_multi_and_text_questions_with_all_annotations() {
        let args = json!({
            "questions": [
                {
                    "id": "tone",
                    "question": "希望采用哪种语气？",
                    "type": "single",
                    "options": ["正式", "轻松"],
                    "defaults": ["正式"],
                    "optionDescriptions": { "正式": "适合对外汇报", "轻松": "" },
                    "freeText": true,
                    "optional": true
                },
                {
                    "id": "sections",
                    "question": "需要包含哪些模块？",
                    "type": "multi",
                    "options": ["摘要", "风险", "排期"],
                    "defaults": ["摘要", "排期"]
                },
                {
                    "id": "audience",
                    "question": "目标读者是谁？",
                    "type": "text",
                    "defaultText": "管理层"
                },
                {
                    "id": "notes",
                    "question": "还有补充说明吗？",
                    "type": "text",
                    "optional": true,
                    "defaultText": ""
                },
                {
                    "id": "deadline",
                    "question": "截止日期是什么时候？",
                    "type": "text"
                }
            ]
        });
        assert_eq!(
            render(&args).unwrap(),
            concat!(
                "希望采用哪种语气？（可选）\n",
                "- 正式（推荐）：适合对外汇报\n",
                "- 轻松\n",
                "也可直接回复其他内容。\n\n",
                "需要包含哪些模块？（可多选）\n",
                "- 摘要（推荐）\n",
                "- 风险\n",
                "- 排期（推荐）\n\n",
                "目标读者是谁？\n",
                "默认：管理层\n\n",
                "还有补充说明吗？（可选）\n",
                "默认：（空）\n\n",
                "截止日期是什么时候？"
            )
        );
    }

    #[test]
    fn renders_english_questions_with_localized_annotations() {
        let args = json!({
            "questions": [
                {
                    "id": "sections",
                    "question": "Which sections should be included?",
                    "type": "multi",
                    "options": ["Summary", "Risks"],
                    "defaults": ["Summary"],
                    "optionDescriptions": { "Summary": "One-page overview" },
                    "freeText": true,
                    "optional": true
                },
                {
                    "id": "audience",
                    "question": "Who is the audience?",
                    "type": "text",
                    "defaultText": "Leadership"
                },
                {
                    "id": "note",
                    "question": "Any extra context?",
                    "type": "text",
                    "defaultText": ""
                }
            ]
        });
        assert_eq!(
            render(&args).unwrap(),
            concat!(
                "Which sections should be included? (select all that apply, optional)\n",
                "- Summary (recommended): One-page overview\n",
                "- Risks\n",
                "Or reply with your own answer.\n\n",
                "Who is the audience?\n",
                "Default: Leadership\n\n",
                "Any extra context?\n",
                "Default: (empty)"
            )
        );
    }

    #[test]
    fn rejects_invalid_shapes_types_cross_field_conflicts_and_approval_params()
    {
        for invalid in [
            json!(null),
            json!({}),
            json!({"prompt": "hi"}),
            json!({"questions": []}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text"}], "approval": true}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text"}], "autoApprove": true}),
            json!({"questions": ["not-an-object"]}),
            json!({"questions": [{"id":" ","question":"Hi?","type":"text"}]}),
            json!({"questions": [{"id":"q1","question":"  ","type":"text"}]}),
            json!({"questions": [{"id":1,"question":"Hi?","type":"text"}]}),
            json!({"questions": [{"id":"q1","question":"A?","type":"text"},{"id":"q1","question":"B?","type":"text"}]}),
            json!({"questions": [{"id":"q1","question":"Approve?","type":"approval"}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","approval":true}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","autoApprove":true}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single"}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":[]}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A"," "]}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A","A"]}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A","B"],"defaults":["A","B"]}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"multi","options":["A","B"],"defaults":["C"]}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"multi","options":["A","B"],"defaults":["A","A"]}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A"],"defaults":"A"}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A"],"optionDescriptions":{"B":"x"}}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A"],"optionDescriptions":{"A":123}}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A"],"optionDescriptions":["x"]}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A"],"defaultText":"x"}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"multi","options":["A"],"defaultText":""}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","defaultText":123}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","defaultText":null}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","options":["A"]}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","defaults":[]}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","optionDescriptions":{}}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","optional":"true"}]}),
            json!({"questions": [{"id":"q1","question":"Hi?","type":"text","optional":null}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A"],"freeText":"true"}]}),
            json!({"questions": [{"id":"q1","question":"Pick?","type":"single","options":["A"],"freeText":1}]}),
        ] {
            assert!(render(&invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn enforces_1000_char_limit_without_truncating_options() {
        let base = json!({
            "questions": [{
                "id": "pick",
                "question": "请选择方案？",
                "type": "single",
                "options": ["选项甲", "选项乙"]
            }]
        });
        let base_len = render(&base).unwrap().chars().count();
        let padding = "中".repeat(MAX_PROMPT_CHARS - base_len);
        let exact = json!({
            "questions": [{
                "id": "pick",
                "question": format!("请选择方案？{padding}"),
                "type": "single",
                "options": ["选项甲", "选项乙"]
            }]
        });
        let rendered = render(&exact).unwrap();
        assert_eq!(rendered.chars().count(), MAX_PROMPT_CHARS);
        assert!(rendered.ends_with("\n- 选项甲\n- 选项乙"));

        let over = json!({
            "questions": [{
                "id": "pick",
                "question": format!("请选择方案？{padding}超"),
                "type": "single",
                "options": ["选项甲", "选项乙"]
            }]
        });
        assert!(render(&over).is_err());
    }
}
