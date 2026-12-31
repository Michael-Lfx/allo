use super::{Deserialize, Message, Outcome, Serialize, Store, Task};
use rusqlite::OptionalExtension;
use std::ops::Range;

/// A file is the default, including for tasks created before chat delivery.
/// Only a successful Work turn can supply a result for the current revision.
/// `goal` is the verbatim original goal span from the user input; `brief`
/// is Main's summary and is never itself proof of user authorization.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ChatReply {
    pub quote: String,
    pub turn: Option<String>,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updates: Vec<ReplyChoice>,
}

/// Explicit delivery decision recorded for one user update. Legacy rows store
/// the same lowercase strings; unknown values fail deserialization.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReplyMode {
    Reply,
    Document,
    Neutral,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ReplyChoice {
    pub for_input: String,
    pub brief: String,
    pub mode: ReplyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_quote: Option<String>,
}

/// Main's delivery decision on `chat_send`; Rust verifies it against the
/// source user message before anything is amended or persisted.
pub(crate) struct ReplyUpdateRequest<'a> {
    pub brief: &'a str,
    pub reply_quote: Option<&'a str>,
    pub deliver_as_file: bool,
    pub goal_quote: Option<&'a str>,
}

impl ReplyUpdateRequest<'_> {
    pub(crate) fn validate_flags(&self) -> Outcome<()> {
        if self.reply_quote.is_some() && self.deliver_as_file {
            return Err("conflicting chat and file delivery choices".into());
        }
        if self.reply_quote.is_none() && self.goal_quote.is_some() {
            return Err("goal_quote requires reply_in_chat".into());
        }
        Ok(())
    }

    fn mode(&self) -> ReplyMode {
        if self.reply_quote.is_some() {
            ReplyMode::Reply
        } else if self.deliver_as_file {
            ReplyMode::Document
        } else {
            ReplyMode::Neutral
        }
    }
}

fn dot_boundary(prev: Option<char>, next: Option<char>) -> bool {
    !(prev.is_some_and(char::is_alphanumeric)
        && next.is_some_and(char::is_alphanumeric))
}

fn is_terminal(c: char) -> bool {
    matches!(c, '。' | '；' | '！' | '？' | ';' | '!' | '?' | '\n' | '\r')
}

fn punct_boundary(c: char) -> bool {
    is_terminal(c) || matches!(c, '，' | ',' | '、')
}

fn boundary_at(text: &str, idx: usize) -> bool {
    match text[idx..].chars().next() {
        Some('.') => dot_boundary(
            text[..idx].chars().next_back(),
            text[idx + 1..].chars().next(),
        ),
        Some(c) => punct_boundary(c),
        None => false,
    }
}

fn aligned_in(text: &str, start: usize, len: usize) -> bool {
    let end = start + len;
    let left_trim = text[..start].trim_end_matches([' ', '\t']);
    let left_ok = left_trim.is_empty()
        || left_trim
            .char_indices()
            .next_back()
            .is_some_and(|(i, _)| boundary_at(text, i));
    let quote = &text[start..end];
    let ends_bound = quote.chars().next_back().is_some_and(|c| {
        punct_boundary(c)
            || (c == '.'
                && text[end..]
                    .chars()
                    .next()
                    .is_none_or(|n| !n.is_ascii_digit()))
    });
    let right_trim = text[end..].trim_start_matches([' ', '\t']);
    let offset = text[end..].len() - right_trim.len();
    let right_ok =
        ends_bound || right_trim.is_empty() || boundary_at(text, end + offset);
    left_ok && right_ok
}

fn aligned_occurrences(text: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    text.match_indices(needle)
        .map(|(i, _)| i..i + needle.len())
        .filter(|r| aligned_in(text, r.start, r.len()))
        .collect()
}

fn unique_aligned(text: &str, needle: &str) -> Option<Range<usize>> {
    let mut all = aligned_occurrences(text, needle);
    if all.len() == 1 { all.pop() } else { None }
}

fn split_ranges(text: &str, include_commas: bool) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, ch) in text.char_indices() {
        let split = if ch == '.' {
            dot_boundary(
                text[..i].chars().next_back(),
                text[i + 1..].chars().next(),
            )
        } else if include_commas {
            punct_boundary(ch)
        } else {
            is_terminal(ch)
        };
        if split {
            let end = if include_commas { i } else { i + ch.len_utf8() };
            if !text[start..end].trim().is_empty() {
                out.push(start..end);
            }
            start = i + ch.len_utf8();
        }
    }
    if start < text.len() && !text[start..].trim().is_empty() {
        out.push(start..text.len());
    }
    out
}

fn clauses(text: &str) -> Vec<&str> {
    split_ranges(text, true)
        .into_iter()
        .map(|r| text[r].trim())
        .collect()
}

// ASCII word boundaries; CJK neighbours are non-ASCII so phrases still match.
fn bounded_at(lower: &str, i: usize, len: usize) -> bool {
    lower[..i]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_ascii_alphanumeric())
        && lower[i + len..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric())
}

fn ascii_words(lower: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphanumeric() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            out.push((start, &lower[start..i]));
        } else {
            i += 1;
        }
    }
    out
}

const DOC_NOUN_ZH: [&str; 4] = ["文件", "文档", "附件", "表格"];
const DOC_NOUN_EN: [&str; 10] = [
    "document",
    "documents",
    "file",
    "files",
    "attachment",
    "attachments",
    "spreadsheet",
    "spreadsheets",
    "slide",
    "slides",
];
const DOC_FORMAT_EN: [&str; 8] = [
    "markdown", "html", "pdf", "md", "txt", "docx", "xlsx", "pptx",
];

fn has_any_doc_token(lower: &str) -> bool {
    DOC_NOUN_ZH.iter().any(|s| lower.contains(s))
        || ascii_words(lower)
            .iter()
            .any(|(_, w)| DOC_NOUN_EN.contains(w) || DOC_FORMAT_EN.contains(w))
}

struct DocMention {
    span: Range<usize>,
    is_noun: bool,
}

fn doc_mentions(lower: &str) -> Vec<DocMention> {
    let mut raw: Vec<DocMention> = DOC_NOUN_ZH
        .iter()
        .flat_map(|s| {
            lower.match_indices(s).map(|(i, m)| DocMention {
                span: i..i + m.len(),
                is_noun: true,
            })
        })
        .collect();
    for (i, w) in ascii_words(lower) {
        if DOC_NOUN_EN.contains(&w) || DOC_FORMAT_EN.contains(&w) {
            raw.push(DocMention {
                span: i..i + w.len(),
                is_noun: DOC_NOUN_EN.contains(&w),
            });
        }
    }
    raw.sort_by_key(|m| m.span.start);
    let mut merged: Vec<DocMention> = Vec::with_capacity(raw.len());
    for cur in raw {
        if let Some(prev) = merged.last_mut()
            && !prev.is_noun
            && cur.is_noun
            && lower[prev.span.end..cur.span.start].trim().is_empty()
        {
            prev.span.end = cur.span.end;
            prev.is_noun = true;
        } else {
            merged.push(cur);
        }
    }
    merged
}

fn is_governed_by_negator(head: &str, allow_doc_words: bool) -> bool {
    let zh = ["不", "无需", "勿", "别", "莫", "未", "禁止"]
        .iter()
        .filter_map(|n| head.rfind(n).map(|i| i + n.len()))
        .max();
    let en = ["no", "not", "never", "without", "don't", "dont"]
        .iter()
        .filter_map(|n| {
            head.match_indices(n)
                .map(|(i, _)| i)
                .filter(|&i| bounded_at(head, i, n.len()))
                .last()
                .map(|i| i + n.len())
        })
        .max();
    let Some(end) = zh.max(en) else {
        return false;
    };
    let between = &head[end..];
    let trimmed = between.trim_start();
    if trimmed.starts_with("忘")
        || trimmed.starts_with("要忘")
        || trimmed.starts_with("必忘")
        || between.contains(['的', '而', '但', '却', '并', '且'])
        || between.chars().filter(|c| c.is_alphanumeric()).count() > 12
    {
        return false;
    }
    let words = ascii_words(between);
    if words.len() > 4
        || words.iter().any(|(_, w)| {
            matches!(*w, "but" | "instead" | "forget" | "rather" | "and")
        })
    {
        return false;
    }
    allow_doc_words || !has_any_doc_token(between)
}

fn is_deliverable_mention(
    lower: &str,
    head: &str,
    span: Range<usize>,
    is_noun: bool,
) -> bool {
    let tail = lower[span.end..].trim_start();
    if is_noun {
        let zh_meta = tail.chars().next().is_some_and(|c| {
            matches!(c, '的' | '里' | '中' | '名' | '夹' | '路' | '系')
        });
        let en_meta = ascii_words(tail)
            .first()
            .filter(|(i, _)| *i == 0)
            .is_some_and(|(_, w)| {
                matches!(
                    *w,
                    "name" | "names" | "path" | "paths" | "system" | "systems"
                )
            });
        return !zh_meta && !en_meta;
    }
    if tail.starts_with('的') {
        return false;
    }
    let zh_cue = head.trim_end().chars().next_back().is_some_and(|c| {
        matches!(c, '成' | '为' | '份' | '个' | '附' | '给' | '要')
    }) || ["生成", "创建", "交付", "导出", "输出", "保存", "提供"]
        .iter()
        .any(|k| head.rfind(k).is_some_and(|i| !head[i..].contains('的')));
    let en_cue = ascii_words(head)
        .iter()
        .rev()
        .take(2)
        .any(|(_, w)| matches!(*w, "a" | "an" | "as" | "to" | "into"));
    zh_cue || en_cue
}

fn has_chat_forbid(lower: &str) -> bool {
    let zh_anchors = [
        "主聊",
        "聊天",
        "对话",
        "回复",
        "回答",
        "答复",
        "回在",
        "回这里",
        "这里",
    ];
    zh_anchors.iter().any(|a| {
        lower
            .match_indices(a)
            .any(|(p, _)| is_governed_by_negator(&lower[..p], false))
    }) || ascii_words(lower).iter().any(|&(p, w)| {
        matches!(w, "chat" | "reply" | "respond" | "answer" | "here")
            && is_governed_by_negator(&lower[..p], false)
    })
}

fn has_chat_allow(lower: &str) -> bool {
    let words = ascii_words(lower);
    if ["主聊", "聊天", "对话"].iter().any(|k| lower.contains(k))
        || words.iter().any(|(_, w)| *w == "chat")
        || ["回在", "回这里", "直接回"]
            .iter()
            .any(|k| lower.contains(k))
        || (["回复", "回答", "答复"].iter().any(|k| lower.contains(k))
            && ["这里", "此处", "直接", "只", "仅", "文字"]
                .iter()
                .any(|q| lower.contains(q)))
    {
        return true;
    }
    let verb_pos = words
        .iter()
        .find(|(_, w)| {
            matches!(*w, "reply" | "respond" | "answer" | "send" | "post")
        })
        .map(|(i, _)| *i);
    let here_pos = words
        .iter()
        .enumerate()
        .rev()
        .find(|(idx, (_, w))| {
            *w == "here"
                && !words.get(idx + 1).is_some_and(|(_, next)| {
                    matches!(*next, "is" | "are" | "s")
                })
        })
        .map(|(_, (i, _))| *i);
    matches!((verb_pos, here_pos), (Some(v), Some(h)) if v < h)
}

#[derive(Default)]
struct ClauseAudit {
    file_demand: bool,
    no_file: bool,
    chat_allow: bool,
    chat_forbid: bool,
}

fn analyze_clause(clause: &str) -> ClauseAudit {
    let lower = clause.to_ascii_lowercase();
    let mut audit = ClauseAudit::default();
    let mut prev_end = 0;
    let mut prev_negated = false;
    for mention in doc_mentions(&lower) {
        let head = &lower[prev_end..mention.span.start];
        let coordinated = prev_negated
            && matches!(
                head.trim(),
                "或" | "或者" | "和" | "及" | "以及" | "or" | "nor" | "and"
            );
        let negated = coordinated || is_governed_by_negator(head, true);
        if negated {
            audit.no_file |= mention.is_noun;
        } else if is_deliverable_mention(
            &lower,
            head,
            mention.span.clone(),
            mention.is_noun,
        ) {
            audit.file_demand = true;
        }
        prev_end = mention.span.end;
        prev_negated = negated;
    }
    audit.chat_forbid = has_chat_forbid(&lower);
    if !audit.chat_forbid {
        audit.chat_allow = has_chat_allow(&lower);
    }
    audit
}

#[derive(Default)]
struct TextAudit {
    file_demand: bool,
    no_file: bool,
    chat_allow: bool,
    chat_forbid: bool,
    first_file_clause: Option<String>,
}

impl TextAudit {
    fn has_chat_evidence(&self) -> bool {
        (self.chat_allow || self.no_file)
            && !self.chat_forbid
            && !self.file_demand
    }

    fn has_file_evidence(&self) -> bool {
        self.file_demand && !self.chat_allow && !self.no_file
    }
}

fn audit_text(text: &str) -> TextAudit {
    let mut out = TextAudit::default();
    for clause in clauses(text) {
        let c = analyze_clause(clause);
        if c.file_demand && out.first_file_clause.is_none() {
            out.first_file_clause = Some(clause.to_owned());
        }
        out.file_demand |= c.file_demand;
        out.no_file |= c.no_file;
        out.chat_allow |= c.chat_allow;
        out.chat_forbid |= c.chat_forbid;
    }
    out
}

fn scope_conflicts_with_chat(text: &str, lo: usize, hi: usize) -> bool {
    split_ranges(text, false)
        .into_iter()
        .filter(|s| s.start < hi && lo < s.end)
        .any(|s| {
            let a = audit_text(&text[s]);
            a.file_demand || a.chat_forbid
        })
}

fn has_goal_content(text: &str, quote: &str) -> bool {
    let rest = if quote.is_empty() {
        text.to_owned()
    } else {
        text.replace(quote, "")
    };
    let cleaned: String = clauses(&rest)
        .into_iter()
        .filter(|c| {
            let a = analyze_clause(c);
            !(a.chat_allow || a.no_file || a.chat_forbid)
        })
        .flat_map(|c| c.chars().collect::<Vec<_>>())
        .filter(|c| c.is_alphanumeric() && *c != '请')
        .collect();
    cleaned.chars().count() >= 2
}

// Conservative evidence guard shared by initial `chat_start`, Main `chat_send`,
// and review-time replay. Main decides delivery; Rust checks unique verbatim
// provenance, complete sentence coverage, goal content and conflicts.
fn verify_scope(
    text: &str,
    brief: &str,
    quote: &str,
    goal_quote: Option<&str>,
    update: bool,
) -> Outcome<String> {
    let brief = brief.trim();
    let quote = quote.trim();
    if quote.is_empty() || !audit_text(quote).has_chat_evidence() {
        return Err(
            "reply_in_chat must quote a non-negated chat-only instruction that does not demand a file"
                .into(),
        );
    }
    let brief_audit = audit_text(brief);
    if brief.is_empty()
        || brief_audit.file_demand
        || brief_audit.chat_forbid
        || (!update && !has_goal_content(brief, quote))
    {
        return Err(
            "brief must state this task's delegated goal without demanding a file, not only the reply requirement"
                .into(),
        );
    }
    let goal_range = match goal_quote {
        Some(raw) => unique_aligned(text, raw.trim()).ok_or_else(|| {
            "goal_quote must quote one unique, complete clause-aligned original goal span verbatim from this user message".to_owned()
        })?,
        None if update => unique_aligned(text, quote).ok_or_else(|| {
            "quote must appear verbatim at clause boundaries in this user message".to_owned()
        })?,
        None => unique_aligned(text, brief).ok_or_else(|| {
            "brief is summarized: pass this task's exact original goal span in goal_quote from this user message"
                .to_owned()
        })?,
    };
    let goal_audit = audit_text(&text[goal_range.clone()]);
    if goal_audit.file_demand || goal_audit.chat_forbid {
        return Err(
            "goal scope conflicts with chat-only delivery; refusing chat-only delivery"
                .into(),
        );
    }
    let mut candidates =
        aligned_occurrences(text, quote).into_iter().filter(|q| {
            if goal_quote.is_some() {
                goal_range.end <= q.start || q.end <= goal_range.start
            } else {
                goal_range.start <= q.start && q.end <= goal_range.end
            }
        });
    let Some(q_range) = candidates.next() else {
        return Err("quote must appear verbatim in this user message at complete clause boundaries, never truncated or overlapping goal_quote".into());
    };
    if candidates.next().is_some() {
        return Err(
            "delivery instruction quote must identify one unique span in this user message"
                .into(),
        );
    }
    let (scope_lo, scope_hi) = if update && goal_quote.is_none() {
        (0, text.len())
    } else {
        (
            goal_range.start.min(q_range.start),
            goal_range.end.max(q_range.end),
        )
    };
    let lo = goal_range.start.min(q_range.start);
    let hi = goal_range.end.max(q_range.end);
    if text[lo..hi].matches(quote).count() != 1
        || scope_conflicts_with_chat(text, scope_lo, scope_hi)
    {
        return Err(
            "the covered sentence(s) also demand a file or forbid chat delivery; chat cannot override that"
                .into(),
        );
    }
    let goal_text = &text[goal_range];
    if (!update || goal_quote.is_some()) && !has_goal_content(goal_text, quote)
    {
        return Err("goal scope contains no delegated work goal".into());
    }
    Ok(goal_text.to_owned())
}

pub(crate) fn verify_document_update(text: &str) -> Outcome<String> {
    let audit = audit_text(text);
    if audit.has_file_evidence()
        && let Some(clause) = audit.first_file_clause
    {
        return Ok(clause);
    }
    Err(
        "deliver_as_file requires an unambiguous affirmative file request in this user message"
            .into(),
    )
}

fn verify_neutral_update(text: &str) -> Outcome<()> {
    let audit = audit_text(text);
    if audit.file_demand {
        return Err(
            "this user message explicitly asks for a file deliverable: pass deliver_as_file:true to switch delivery to a file, or clarify with say; nothing was amended"
                .into(),
        );
    }
    if audit.chat_forbid {
        return Err(
            "this user message rejects chat delivery: clarify the intended format with say or pass deliver_as_file:true when a file is explicitly requested; nothing was amended"
                .into(),
        );
    }
    Ok(())
}

impl ChatReply {
    pub(crate) fn same_start(a: Option<&Self>, b: Option<&Self>) -> bool {
        a.map(|r| (&r.quote, &r.goal)) == b.map(|r| (&r.quote, &r.goal))
    }

    pub fn request(
        db: &Store,
        parent: &str,
        brief: &str,
        quote: &str,
        goal_quote: Option<&str>,
    ) -> Outcome<Self> {
        let source = db.message(parent)?.ok_or("missing user request")?;
        if !source.is_input() || source.task_id.is_some() {
            return Err(
                "chat delivery evidence must come from this main-chat user request"
                    .into(),
            );
        }
        let goal = verify_scope(&source.text, brief, quote, goal_quote, false)?;
        Ok(Self {
            quote: quote.trim().into(),
            turn: None,
            revision: 0,
            goal,
            updates: Vec::new(),
        })
    }

    pub(crate) fn matches_recorded(
        &self,
        is_initial: bool,
        parent: &str,
        req: &ReplyUpdateRequest<'_>,
    ) -> bool {
        let requested_mode = req.mode();
        let quote = req.reply_quote.map(str::trim);
        let goal_quote = req.goal_quote.map(str::trim);
        if let Some(recorded) = self
            .updates
            .iter()
            .rev()
            .find(|c| c.for_input == parent && c.brief == req.brief)
        {
            recorded.mode == requested_mode
                && (requested_mode != ReplyMode::Reply
                    || (recorded.quote.as_deref() == quote
                        && recorded.goal_quote.as_deref() == goal_quote))
        } else if is_initial {
            requested_mode == ReplyMode::Reply
                && quote == Some(self.quote.as_str())
                && goal_quote.is_none_or(|g| g == self.goal)
        } else {
            false
        }
    }

    pub fn record_update(
        &mut self,
        db: &Store,
        task_id: &str,
        parent: &str,
        req: ReplyUpdateRequest<'_>,
    ) -> Outcome<()> {
        req.validate_flags()?;
        let source = db.message(parent)?.ok_or("missing chat update")?;
        if !source.is_input()
            || source.task_id.as_ref().is_some_and(|id| id != task_id)
        {
            return Err("chat update belongs to another target".into());
        }
        let goal_quote = req.goal_quote.map(str::trim);
        let (mode, quote) = match req.mode() {
            ReplyMode::Reply => {
                let q = req.reply_quote.expect("reply mode carries quote");
                verify_scope(&source.text, req.brief, q, goal_quote, true)?;
                (ReplyMode::Reply, Some(q.trim().to_owned()))
            }
            ReplyMode::Document => {
                let file = verify_document_update(&source.text)?;
                (ReplyMode::Document, Some(file))
            }
            ReplyMode::Neutral => {
                verify_neutral_update(&source.text)?;
                (ReplyMode::Neutral, None)
            }
        };
        self.updates
            .retain(|c| !(c.for_input == parent && c.brief == req.brief));
        self.updates.push(ReplyChoice {
            for_input: parent.to_owned(),
            brief: req.brief.to_owned(),
            mode,
            quote,
            goal_quote: goal_quote.map(str::to_owned),
        });
        Ok(())
    }
}

impl Task {
    pub(crate) fn chat_result(&self) -> Outcome<(&str, &str)> {
        let reply = self.chat_reply.as_ref().ok_or("not a chat result")?;
        if self.is_application()
            || self.received != self.revision
            || reply.revision != self.revision
            || self.private_action.is_some()
            || self.waiting.is_some()
            || self.revision_base.is_some()
            || !self.staged.is_empty()
        {
            return Err("invalid chat result".into());
        }
        let turn = reply
            .turn
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or("missing Work turn")?;
        let text = self
            .report
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or("missing Work answer")?;
        Ok((turn, text))
    }
}

#[derive(Serialize)]
pub(crate) struct ReplyUpdate {
    pub for_input: String,
    pub allow_reply: bool,
    pub allow_document: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
}

fn direct_update_flags(text: &str, prev: (bool, bool)) -> (bool, bool) {
    let audit = audit_text(text);
    if audit.has_chat_evidence() {
        (true, false)
    } else if audit.has_file_evidence() {
        (false, true)
    } else if audit.file_demand
        || audit.chat_forbid
        || audit.chat_allow
        || audit.no_file
    {
        (false, false)
    } else {
        prev
    }
}

impl Store {
    pub(crate) fn reply_update(
        &self,
        task: &Task,
    ) -> Outcome<Option<ReplyUpdate>> {
        let Some(reply) = task.chat_reply.as_ref() else {
            return Ok(None);
        };
        if task.target() == task.source {
            return Ok(None);
        }
        let mut allow_reply = true;
        let mut allow_document = false;
        // Interpret the ordered changes with the same source evidence and
        // explicit mode used at relay time. Neutral edits keep the pending
        // format; unproven or conflicting rows grant neither form.
        for req in task.requests.iter().skip(1) {
            let source =
                self.message(&req.parent)?.ok_or("missing chat update")?;
            if !source.is_input()
                || source.task_id.as_ref().is_some_and(|id| id != &task.id)
            {
                return Err("chat update belongs to another target".into());
            }
            let choice =
                reply.updates.iter().rev().find(|c| {
                    c.for_input == req.parent && c.brief == req.brief
                });
            match choice {
                Some(c) => match c.mode {
                    ReplyMode::Reply => {
                        let ok = c.quote.as_deref().is_some_and(|q| {
                            verify_scope(
                                &source.text,
                                &c.brief,
                                q,
                                c.goal_quote.as_deref(),
                                true,
                            )
                            .is_ok()
                        });
                        (allow_reply, allow_document) =
                            if ok { (true, false) } else { (false, false) };
                    }
                    ReplyMode::Document => {
                        let ok = verify_document_update(&source.text)
                            .is_ok_and(|f| {
                                c.quote.as_deref().is_none_or(|q| {
                                    q == f || source.text.contains(q)
                                })
                            });
                        (allow_reply, allow_document) =
                            if ok { (false, true) } else { (false, false) };
                    }
                    ReplyMode::Neutral => {
                        if verify_neutral_update(&source.text).is_err() {
                            allow_reply = false;
                            allow_document = false;
                        }
                    }
                },
                None => {
                    if source.task_id.as_deref() == Some(task.id.as_str())
                        && req.brief == source.text
                    {
                        (allow_reply, allow_document) = direct_update_flags(
                            &source.text,
                            (allow_reply, allow_document),
                        );
                    } else {
                        allow_reply = false;
                        allow_document = false;
                    }
                }
            }
        }
        let for_input = task.target().to_owned();
        let quote = reply
            .updates
            .iter()
            .rev()
            .find(|c| c.for_input == for_input)
            .and_then(|c| c.quote.clone());
        let request = self.message(&for_input)?.map(|m| m.text);
        Ok(Some(ReplyUpdate {
            for_input,
            allow_reply,
            allow_document,
            instruction: quote,
            request,
        }))
    }

    pub(crate) fn previous_answer(
        &self,
        task: &Task,
    ) -> Outcome<Option<serde_json::Value>> {
        if task.revision <= 1 || task.is_application() {
            return Ok(None);
        }
        let parents: Vec<_> =
            task.requests.iter().map(|r| r.parent.as_str()).collect();
        let text: Option<String> = self.db.query_row(
            "SELECT json_extract(body,'$.text') FROM chat_message
             WHERE parent IN (SELECT value FROM json_each(?)) AND json_extract(body,'$.task_id')=?
             AND json_extract(body,'$.origin')='work' AND json_extract(body,'$.wait_id') IS NULL
             ORDER BY rowid DESC LIMIT 1",
            [serde_json::to_string(&parents).map_err(super::err)?,task.id.clone()],
            |row|row.get(0)
        ).optional().map_err(super::err)?;
        Ok(text.map(|text| if text.len()<=crate::assets::EDIT_BYTES {
            serde_json::json!({"last_answer":text})
        } else {
            serde_json::json!({"last_answer":{"unavailable":"over the 64 KiB reading limit"}})
        }))
    }

    fn build_work_answer(&self, task: &Task) -> Outcome<(Message, bool)> {
        let (turn, answer) = task.chat_result()?;
        let source = self
            .message(task.target())?
            .ok_or("missing answer target")?;
        if !source.is_input()
            || source.task_id.as_ref().is_some_and(|id| id != &task.id)
        {
            return Err("wrong answer target".into());
        }
        let mut work =
            Message::publication(Some(task.target()), "work", answer, vec![]);
        work.task_id = Some(task.id.clone());
        work.turn_id = Some(turn.into());
        Ok((work, source.task_id.is_some()))
    }

    pub(crate) fn publish_answer(&mut self, task: &Task) -> Outcome<()> {
        let (work, task_only) = self.build_work_answer(task)?;
        if task_only {
            return self.deliver(task, &work);
        }
        let mut main = Message::publication(
            Some(task.target()),
            "report",
            &work.text,
            vec![],
        );
        main.turn_id = work.turn_id.clone();
        self.publish(task, &main, Some(&work))
    }

    /// Persist a silent `when_it_matters` scheduled run result on the original
    /// task without posting a main-chat report message or treating it as a
    /// published delivery.
    pub(crate) fn record_silent_answer(&mut self, task: &Task) -> Outcome<()> {
        let (mut work, _) = self.build_work_answer(task)?;
        work.turn_id = None;
        self.deliver(task, &work)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Input, InputKind, id};

    fn commission(store: &Store, text: &str) -> String {
        let input = Message::input(
            Input {
                input_id: id(),
                task_id: None,
                expected_revision: None,
                kind: InputKind::Message,
                text: text.into(),
                wait_id: None,
                upload_ids: vec![],
            },
            &[],
        );
        store.add(&input).unwrap();
        input.id
    }

    #[test]
    fn binding_rejects_a_partial_negation_an_unrelated_brief_and_a_different_input()
     {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let quote = "只在主聊回复";
        let request = "请比较方案，只在主聊回复。";
        let parent = commission(&db, request);
        assert!(ChatReply::request(&db, &parent, request, quote, None).is_ok());
        assert!(
            ChatReply::request(&db, &parent, "请整理成附件", quote, None)
                .is_err()
        );
        assert!(
            ChatReply::request(
                &db,
                &parent,
                "请比较方案",
                quote,
                Some("只在主聊回复")
            )
            .is_err(),
            "goal_quote pointing only at the delivery clause cannot stand in for a goal"
        );
        for (bad, goal) in [
            (
                "不要只在主聊回复，必须交付文件。",
                "不要只在主聊回复，必须交付文件",
            ),
            ("交付文件", "交付文件"),
            ("只在主聊回复两句，另附文件。", "只在主聊回复两句"),
            ("只在主聊回复。只在主聊回复。", "只在主聊回复。只在主聊回复"),
        ] {
            let wrong = commission(&db, bad);
            assert!(
                ChatReply::request(&db, &wrong, request, quote, None).is_err(),
                "{bad}"
            );
            assert!(
                ChatReply::request(&db, &wrong, request, quote, Some(goal))
                    .is_err(),
                "{bad} with goal_quote"
            );
        }
        let english = "Compare routes. Reply in chat only.";
        let input = commission(&db, english);
        assert!(
            ChatReply::request(
                &db,
                &input,
                english,
                "Reply in chat only",
                None
            )
            .is_ok()
        );
        assert!(
            ChatReply::request(
                &db,
                &input,
                "Reply in chat only",
                "Reply in chat only",
                Some("Reply in chat only")
            )
            .is_err(),
            "a reply-only sentence cannot replace the delegated goal"
        );
    }

    #[test]
    fn unrelated_document_commission_and_spelling_edit_do_not_change_the_target()
     {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let quote = "只在主聊回复，不创建文件";
        let brief = "比较高铁和飞机，只在主聊回复，不创建文件。";
        let joined = format!("{brief}另写一份骑行攻略 Markdown 文件。");
        let parent = commission(&db, &joined);
        let mut t = Task::first(&parent, "出行", brief);
        let bound = ChatReply::request(&db, &parent, brief, quote, None);
        assert!(bound.is_ok(), "B's file cannot disable A's answer");
        assert!(
            ChatReply::request(&db, &parent, &joined, quote, None).is_err(),
            "pulling B's file goal into A's scope is refused"
        );
        t.chat_reply = Some(bound.unwrap());
        t.amend(&id(), "只改答案中 PDF 的拼写，仍只在主聊回复。", vec![]);
        assert!(
            t.chat_reply.is_some(),
            "no file capability for a spelling correction"
        );
    }

    #[test]
    fn a_neutral_follow_up_preserves_the_pending_format_choice_until_explicit_change()
     {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let text = "请比较方案，只在主聊回复。";
        let source = commission(&db, text);
        let mut task = Task::first(&source, "路线", text);
        task.chat_reply = Some(
            ChatReply::request(&db, &source, text, "只在主聊回复", None)
                .unwrap(),
        );
        for (brief, quote, as_file, chat, file) in [
            ("请创建一份 Markdown 文件。", None, true, false, true),
            ("标题改短一点。", None, false, false, true),
            (
                "请把刚才的答案缩短，不要生成文件。",
                Some("不要生成文件"),
                false,
                true,
                false,
            ),
            ("只保留两条建议。", None, false, true, false),
            ("请创建一份 Markdown 文件。", None, true, false, true),
            ("只在主聊回答。", Some("只在主聊回答"), false, true, false),
        ] {
            let parent = commission(&db, brief);
            let tid = task.id.clone();
            task.chat_reply
                .as_mut()
                .unwrap()
                .record_update(
                    &db,
                    &tid,
                    &parent,
                    ReplyUpdateRequest {
                        brief,
                        reply_quote: quote,
                        deliver_as_file: as_file,
                        goal_quote: None,
                    },
                )
                .unwrap();
            task.amend(&parent, brief, vec![]);
            let decision = db.reply_update(&task).unwrap().unwrap();
            assert_eq!(decision.for_input, parent);
            assert_eq!(
                (decision.allow_reply, decision.allow_document),
                (chat, file),
                "{brief}"
            );
            assert!(task.chat_reply.is_some());
        }
    }

    #[test]
    fn brief_only_unrecorded_format_never_grants_file_tools() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let text = "请比较方案，只在主聊回复。";
        let source = commission(&db, text);
        let mut task = Task::first(&source, "路线", text);
        task.chat_reply = Some(
            ChatReply::request(&db, &source, text, "只在主聊回复", None)
                .unwrap(),
        );
        let parent = commission(&db, "请创建一份 Markdown 文件。");
        task.amend(&parent, "请创建一份 Markdown 文件。", vec![]);
        let decision = db.reply_update(&task).unwrap().unwrap();
        assert!(!decision.allow_reply && !decision.allow_document);
        assert!(task.chat_reply.is_some());
    }

    #[test]
    fn second_message_failure_rolls_back_both_views_and_the_task_status() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let mut db = Store::open(&root).unwrap();
        let text = "Compare routes. Reply in chat only";
        let parent = commission(&db, text);
        let mut task = Task::first(&parent, "route", text);
        task.status = "pending_report".into();
        task.report = Some("Take the train".into());
        task.received = 1;
        // Deserializing legacy data with a report provides no permission.
        let old: Task =
            serde_json::from_value(serde_json::to_value(&task).unwrap())
                .unwrap();
        assert!(old.chat_result().is_err());
        let mut reply = ChatReply::request(
            &db,
            &parent,
            text,
            "Reply in chat only",
            Some("Compare routes"),
        )
        .unwrap();
        reply.turn = Some(id());
        reply.revision = 1;
        task.chat_reply = Some(reply);
        db.save(&task).unwrap();
        db.db.execute_batch("CREATE TEMP TRIGGER stop_second BEFORE INSERT ON chat_message
            WHEN json_extract(NEW.body,'$.origin')='work' AND EXISTS(
            SELECT 1 FROM chat_message WHERE parent=NEW.parent AND json_extract(body,'$.origin')='report')
            BEGIN SELECT RAISE(ABORT,'second insert'); END;").unwrap();
        task.status = "done".into();
        assert!(
            db.publish_answer(&task)
                .unwrap_err()
                .contains("second insert")
        );
        assert_eq!(db.task(&task.id).unwrap().status, "pending_report");
        assert_eq!(db.snapshot().unwrap().messages.len(), 1);
        task.revision += 1;
        task.received += 1;
        assert!(task.chat_result().is_err());
        task.revision = 1;
        task.received = 1;
        task.source = "app/morning-brief/001".into();
        assert!(task.chat_result().is_err());
    }

    #[test]
    fn legacy_choice_modes_roundtrip_and_unknown_mode_is_rejected() {
        for mode in ["reply", "document", "neutral"] {
            let raw = serde_json::json!({
                "for_input":"m1","brief":"b","mode":mode,"quote":"只在主聊回复"
            });
            let choice: ReplyChoice =
                serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(serde_json::to_value(&choice).unwrap()["mode"], mode);
        }
        for bad in [
            serde_json::json!({"for_input":"m1","brief":"b","mode":"bogus"}),
            serde_json::json!({"for_input":"m1","brief":"b","mode":""}),
            serde_json::json!({"for_input":"m1","brief":"b"}),
        ] {
            assert!(serde_json::from_value::<ReplyChoice>(bad).is_err());
        }
    }

    #[test]
    fn omitted_file_choice_on_file_demand_is_refused_but_explicit_choice_works()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let origin = "请比较方案，只在主聊回复。";
        let origin_id = commission(&db, origin);
        for text in [
            "请把比较结果导出成一份 PDF 文件。",
            "请生成一份不要封面的 PDF 文件。",
            "请把比较结果导出成 PDF 文件，不要用 Markdown 格式。",
        ] {
            let parent = commission(&db, text);
            let mut explicit = ChatReply::request(
                &db,
                &origin_id,
                origin,
                "只在主聊回复",
                None,
            )
            .unwrap();
            let tid = "task-1";
            explicit
                .record_update(
                    &db,
                    tid,
                    &parent,
                    ReplyUpdateRequest {
                        brief: text,
                        reply_quote: None,
                        deliver_as_file: true,
                        goal_quote: None,
                    },
                )
                .unwrap_or_else(|e| {
                    panic!("explicit deliver_as_file on {text} must pass: {e}")
                });
            let mut t = Task::first(&origin_id, "路线", origin);
            t.chat_reply = Some(explicit);
            t.amend(&parent, text, vec![]);
            let d = db.reply_update(&t).unwrap().unwrap();
            assert!(
                !d.allow_reply && d.allow_document,
                "explicit file mode must block chat reply for {text}"
            );

            let mut omitted = ChatReply::request(
                &db,
                &origin_id,
                origin,
                "只在主聊回复",
                None,
            )
            .unwrap();
            assert!(
                omitted
                    .record_update(
                        &db,
                        tid,
                        &parent,
                        ReplyUpdateRequest {
                            brief: text,
                            reply_quote: None,
                            deliver_as_file: false,
                            goal_quote: None,
                        },
                    )
                    .is_err(),
                "omitted deliver_as_file on explicit file demand must be refused: {text}"
            );
        }

        let parent = commission(&db, "请把比较结果导出成一份 PDF 文件。");
        let mut legacy =
            ChatReply::request(&db, &origin_id, origin, "只在主聊回复", None)
                .unwrap();
        let mut t = Task::first(&origin_id, "路线", origin);
        t.amend(&parent, "把比较结果导出为 PDF", vec![]);
        legacy.updates.push(ReplyChoice {
            for_input: parent.clone(),
            brief: "把比较结果导出为 PDF".into(),
            mode: ReplyMode::Neutral,
            quote: None,
            goal_quote: None,
        });
        t.chat_reply = Some(legacy);
        let d = db.reply_update(&t).unwrap().unwrap();
        assert!(
            !d.allow_reply,
            "legacy neutral cannot publish chat text over a file demand"
        );
    }

    #[test]
    fn here_and_chat_inside_english_words_are_not_chat_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        for (text, quote, goal) in [
            (
                "Summarize the release notes, show where they apply.",
                "show where they apply",
                "Summarize the release notes",
            ),
            (
                "Compare the two sync tools, describe chatbot retry behavior.",
                "describe chatbot retry behavior",
                "Compare the two sync tools",
            ),
        ] {
            let parent = commission(&db, text);
            assert!(
                ChatReply::request(&db, &parent, goal, quote, Some(goal))
                    .is_err(),
                "substring inside another word is not chat evidence: {quote}"
            );
        }
    }

    #[test]
    fn verify_scope_checks_whole_covered_sentence_not_only_between_spans() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        for (text, brief, quote, goal) in [
            (
                "比较两种方案，结果直接回复在这里，同时请附一份 PDF 文件。",
                "比较两种方案并给出对比结论",
                "结果直接回复在这里",
                "比较两种方案",
            ),
            (
                "请生成一份 PDF 文件，比较两种方案，结果直接回复在这里。",
                "比较两种方案",
                "结果直接回复在这里",
                "比较两种方案",
            ),
            (
                "比较方案并生成一份不要封面的 PDF 文件，结果直接回复在这里。",
                "比较方案并给出报告",
                "结果直接回复在这里",
                "比较方案并生成一份不要封面的 PDF 文件",
            ),
        ] {
            let parent = commission(&db, text);
            assert!(
                ChatReply::request(&db, &parent, brief, quote, Some(goal))
                    .is_err(),
                "same-sentence file conflict must be refused: {text}"
            );
        }
        let ok_text = "比较两种方案，结果直接回复在这里。另写一份骑行攻略 Markdown 文件。";
        let parent = commission(&db, ok_text);
        assert!(
            ChatReply::request(
                &db,
                &parent,
                "比较两种方案",
                "结果直接回复在这里",
                Some("比较两种方案")
            )
            .is_ok(),
            "adjacent independent file task must not taint chat scope"
        );
    }

    fn sidebar_input(store: &Store, task_id: &str, text: &str) -> String {
        let input = Message::input(
            Input {
                input_id: id(),
                task_id: Some(task_id.to_owned()),
                expected_revision: Some("1".into()),
                kind: InputKind::Message,
                text: text.into(),
                wait_id: None,
                upload_ids: vec![],
            },
            &[],
        );
        store.add(&input).unwrap();
        input.id
    }

    #[test]
    fn negated_format_with_affirmative_pdf_is_not_chat_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let text = "请比较方案。不要 Markdown 而生成 PDF 文件。";
        let parent = commission(&db, text);
        assert!(
            ChatReply::request(
                &db,
                &parent,
                "比较方案",
                "不要 Markdown 而生成 PDF 文件",
                Some("请比较方案")
            )
            .is_err(),
            "second sentence demanding a PDF cannot authorize chat-only delivery"
        );

        let origin = "请比较方案，只在主聊回复。";
        let origin_id = commission(&db, origin);
        let mut reply =
            ChatReply::request(&db, &origin_id, origin, "只在主聊回复", None)
                .unwrap();
        assert!(
            reply
                .record_update(
                    &db,
                    "task-1",
                    &parent,
                    ReplyUpdateRequest {
                        brief: "生成 PDF 文件",
                        reply_quote: Some("不要 Markdown 而生成 PDF 文件"),
                        deliver_as_file: false,
                        goal_quote: Some("请比较方案"),
                    },
                )
                .is_err()
        );
        assert!(
            reply
                .record_update(
                    &db,
                    "task-1",
                    &parent,
                    ReplyUpdateRequest {
                        brief: "不要 Markdown 而生成 PDF 文件",
                        reply_quote: None,
                        deliver_as_file: false,
                        goal_quote: None,
                    },
                )
                .is_err()
        );
        reply
            .record_update(
                &db,
                "task-1",
                &parent,
                ReplyUpdateRequest {
                    brief: "不要 Markdown 而生成 PDF 文件",
                    reply_quote: None,
                    deliver_as_file: true,
                    goal_quote: None,
                },
            )
            .unwrap();
        let mut task = Task::first(&origin_id, "方案", origin);
        task.chat_reply = Some(reply);
        task.amend(&parent, "不要 Markdown 而生成 PDF 文件", vec![]);
        let decision = db.reply_update(&task).unwrap().unwrap();
        assert!(!decision.allow_reply && decision.allow_document);
    }

    #[test]
    fn negated_or_bare_here_and_late_chat_negation_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        for (text, brief, quote, goal) in [
            (
                "请比较方案，不要发在这里。",
                "比较方案",
                "不要发在这里",
                Some("请比较方案"),
            ),
            (
                "Compare options, do not post here.",
                "Compare options",
                "do not post here",
                Some("Compare options"),
            ),
            (
                "Analyze customer reply latency, here are the constraints.",
                "Analyze customer reply latency",
                "here are the constraints",
                Some("Analyze customer reply latency"),
            ),
            (
                "Analyze customer reply latency here are the constraints.",
                "Analyze customer reply latency here are the constraints.",
                "Analyze customer reply latency here are the constraints.",
                None,
            ),
            (
                "Answer this and do not reply in chat",
                "Answer this and do not reply in chat",
                "Answer this and do not reply in chat",
                None,
            ),
            (
                "Answer this and do not reply in chat",
                "Answer this",
                "do not reply in chat",
                Some("Answer this"),
            ),
        ] {
            let parent = commission(&db, text);
            assert!(
                ChatReply::request(&db, &parent, brief, quote, goal).is_err(),
                "must refuse chat-only for: {text} (quote={quote})"
            );
        }

        let origin = "请比较方案，只在主聊回复。";
        let origin_id = commission(&db, origin);
        for neg_text in [
            "请比较方案，不要发在这里。",
            "Compare options, do not post here.",
            "Answer this and do not reply in chat",
        ] {
            let mut task = Task::first(&origin_id, "方案", origin);
            task.chat_reply = Some(
                ChatReply::request(
                    &db,
                    &origin_id,
                    origin,
                    "只在主聊回复",
                    None,
                )
                .unwrap(),
            );
            let side = sidebar_input(&db, &task.id, neg_text);
            task.amend(&side, neg_text, vec![]);
            let decision = db.reply_update(&task).unwrap().unwrap();
            assert!(
                !decision.allow_reply,
                "sidebar negation must not keep chat delivery: {neg_text}"
            );
        }
    }

    #[test]
    fn give_me_pdf_conflict_in_same_sentence_is_intercepted() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let text = "请比较方案，同时给我一份 PDF 文件，结果直接回复在这里。";
        let parent = commission(&db, text);
        assert!(
            ChatReply::request(
                &db,
                &parent,
                "比较方案",
                "结果直接回复在这里",
                Some("请比较方案")
            )
            .is_err(),
            "same-sentence PDF request must block chat-only delivery"
        );
    }

    #[test]
    fn chat_send_cannot_cherry_pick_trailing_reply_or_hide_chat_negation() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let origin = "请比较方案，只在主聊回复。";
        let origin_id = commission(&db, origin);

        let mixed = "请生成一份 PDF 文件。只在主聊回复。";
        let mixed_id = commission(&db, mixed);
        let mut reply =
            ChatReply::request(&db, &origin_id, origin, "只在主聊回复", None)
                .unwrap();
        assert!(
            reply
                .record_update(
                    &db,
                    "task-1",
                    &mixed_id,
                    ReplyUpdateRequest {
                        brief: "只在主聊回复",
                        reply_quote: Some("只在主聊回复"),
                        deliver_as_file: false,
                        goal_quote: None,
                    },
                )
                .is_err(),
            "quoting only the trailing sentence without goal_quote must inspect the full update"
        );
        assert!(
            reply
                .record_update(
                    &db,
                    "task-1",
                    &mixed_id,
                    ReplyUpdateRequest {
                        brief: "生成 PDF 文件",
                        reply_quote: None,
                        deliver_as_file: true,
                        goal_quote: None,
                    },
                )
                .is_err(),
            "self-contradictory PDF + chat update must also refuse file switch"
        );
        let mut task = Task::first(&origin_id, "方案", origin);
        task.amend(&mixed_id, "只在主聊回复", vec![]);
        reply.updates.push(ReplyChoice {
            for_input: mixed_id.clone(),
            brief: "只在主聊回复".into(),
            mode: ReplyMode::Reply,
            quote: Some("只在主聊回复".into()),
            goal_quote: None,
        });
        task.chat_reply = Some(reply);
        let d = db.reply_update(&task).unwrap().unwrap();
        assert!(!d.allow_reply, "stored trailing quote must not pass review");

        let withdraw = "不要在聊天里回复了，把第三点改短。";
        let withdraw_id = commission(&db, withdraw);
        let mut reply2 =
            ChatReply::request(&db, &origin_id, origin, "只在主聊回复", None)
                .unwrap();
        assert!(
            reply2
                .record_update(
                    &db,
                    "task-2",
                    &withdraw_id,
                    ReplyUpdateRequest {
                        brief: "把第三点改短。",
                        reply_quote: None,
                        deliver_as_file: false,
                        goal_quote: None,
                    },
                )
                .is_err(),
            "omitting flags cannot silently preserve chat delivery when user rejects chat"
        );
        let mut task2 = Task::first(&origin_id, "方案", origin);
        task2.amend(&withdraw_id, "把第三点改短。", vec![]);
        reply2.updates.push(ReplyChoice {
            for_input: withdraw_id,
            brief: "把第三点改短。".into(),
            mode: ReplyMode::Neutral,
            quote: None,
            goal_quote: None,
        });
        task2.chat_reply = Some(reply2);
        let d2 = db.reply_update(&task2).unwrap().unwrap();
        assert!(
            !d2.allow_reply,
            "legacy neutral choice over chat negation must not grant chat delivery"
        );
    }

    #[test]
    fn save_as_pdf_switches_explicitly_and_refuses_omitted_choice() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let db = Store::open(&root).unwrap();
        let origin = "请比较方案，只在主聊回复。";
        let origin_id = commission(&db, origin);
        for text in [
            "把比较结果保存成 PDF 文件。",
            "Save it as a PDF.",
            "不要在聊天里回复了，把比较结果保存成 PDF 文件。",
        ] {
            let parent = commission(&db, text);
            let mut explicit = ChatReply::request(
                &db,
                &origin_id,
                origin,
                "只在主聊回复",
                None,
            )
            .unwrap();
            explicit
                .record_update(
                    &db,
                    "task-1",
                    &parent,
                    ReplyUpdateRequest {
                        brief: text,
                        reply_quote: None,
                        deliver_as_file: true,
                        goal_quote: None,
                    },
                )
                .unwrap_or_else(|e| {
                    panic!("explicit deliver_as_file must pass for {text}: {e}")
                });
            let mut t = Task::first(&origin_id, "方案", origin);
            t.chat_reply = Some(explicit);
            t.amend(&parent, text, vec![]);
            let d = db.reply_update(&t).unwrap().unwrap();
            assert!(
                !d.allow_reply && d.allow_document,
                "explicit switch must allow document and block chat for {text}"
            );

            let mut omitted = ChatReply::request(
                &db,
                &origin_id,
                origin,
                "只在主聊回复",
                None,
            )
            .unwrap();
            assert!(
                omitted
                    .record_update(
                        &db,
                        "task-1",
                        &parent,
                        ReplyUpdateRequest {
                            brief: text,
                            reply_quote: None,
                            deliver_as_file: false,
                            goal_quote: None,
                        },
                    )
                    .is_err(),
                "omitted deliver_as_file must be refused for {text}"
            );

            let mut side_task = Task::first(&origin_id, "方案", origin);
            side_task.chat_reply = Some(
                ChatReply::request(
                    &db,
                    &origin_id,
                    origin,
                    "只在主聊回复",
                    None,
                )
                .unwrap(),
            );
            let side_id = sidebar_input(&db, &side_task.id, text);
            side_task.amend(&side_id, text, vec![]);
            let sd = db.reply_update(&side_task).unwrap().unwrap();
            assert!(
                !sd.allow_reply && sd.allow_document,
                "sidebar save-as-PDF must switch to document: {text}"
            );
        }
    }
}
