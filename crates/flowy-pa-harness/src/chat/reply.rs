use super::{Deserialize, Message, Outcome, Serialize, Store, Task};
use rusqlite::OptionalExtension;

/// A file is the default, including for tasks created before chat delivery.
/// Only a successful Work turn can supply a result for the current revision.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ChatReply {
    pub quote: String,
    pub turn: Option<String>,
    pub revision: u64,
}

fn sentence_boundary(c: char) -> bool {
    "。；！？;.!?\n\r".contains(c)
}

fn clause_boundary(c: char) -> bool {
    sentence_boundary(c) || "，、,".contains(c)
}

fn unique_span(source: &str, quote: &str, boundary: fn(char) -> bool) -> bool {
    let mut matches = source.match_indices(quote);
    let Some((at, _)) = matches.next() else {
        return false;
    };
    matches.next().is_none()
        && source[..at]
            .trim_end_matches([' ', '\t'])
            .chars()
            .next_back()
            .is_none_or(boundary)
        && (quote.ends_with(boundary)
            || source[at + quote.len()..]
                .trim_start_matches([' ', '\t'])
                .chars()
                .next()
                .is_none_or(boundary))
}

// Main decides what to delegate. Only a clear chat-only instruction can
// relax the usual requirement for a staged, verified document.
fn explicit_chat(quote: &str) -> bool {
    let normalized = quote.trim().to_ascii_lowercase();
    let mut parts = normalized.split(['，', ',']).map(str::trim);
    let instruction = parts.next().unwrap_or_default();
    let instruction = instruction.strip_prefix("请").unwrap_or(instruction);
    let chat = matches!(
        instruction,
        "只在主聊回复"
            | "只在聊天里回复"
            | "只在对话中回复"
            | "只在这里回复"
            | "只用文字回复"
            | "只回复文字"
            | "只在主聊回答"
            | "只在这里回答"
            | "reply in chat only"
            | "answer in chat only"
            | "reply here only"
            | "respond in chat only"
    );
    chat && parts.all(no_document)
}

fn no_document(text: &str) -> bool {
    matches!(
        text.trim()
            .trim_start_matches('请')
            .to_ascii_lowercase()
            .as_str(),
        "不创建文件"
            | "不要生成文件"
            | "不用生成文件"
            | "不要附件"
            | "no file"
            | "no files"
            | "no attachments"
    )
}

fn clauses(text: &str) -> impl Iterator<Item = &str> {
    text.split(clause_boundary)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// A document reference can make an answer ambiguous. It never grants file
// tools, and only the selected goal may affect this task.
fn mentions_document(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["文件", "文档", "附件", "表格"]
        .iter()
        .any(|s| text.contains(s))
        || lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| {
            matches!(
                t,
                "markdown"
                    | "html"
                    | "pdf"
                    | "md"
                    | "txt"
                    | "docx"
                    | "xlsx"
                    | "pptx"
                    | "document"
                    | "file"
                    | "attachment"
                    | "spreadsheet"
                    | "slides"
            )
        })
}

fn whole_goal(source: &str, brief: &str) -> bool {
    unique_span(source, brief, sentence_boundary)
}

impl ChatReply {
    pub fn request(
        db: &Store,
        parent: &str,
        brief: &str,
        quote: &str,
    ) -> Outcome<Self> {
        let source = db.message(parent)?.ok_or("missing user request")?;
        if !source.is_input()
            || source.task_id.is_some()
            || !explicit_chat(quote)
            || !whole_goal(&source.text, brief)
            || !unique_span(brief, quote, clause_boundary)
            || clauses(&brief.replace(quote, ""))
                .any(|s| !no_document(s) && mentions_document(s))
        {
            return Err("quote the complete chat delivery instruction from this user request and brief".into());
        }
        Ok(Self {
            quote: quote.into(),
            turn: None,
            revision: 0,
        })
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
}

impl Store {
    pub(crate) fn reply_update(
        &self,
        task: &Task,
    ) -> Outcome<Option<ReplyUpdate>> {
        if task.chat_reply.is_none() || task.target() == task.source {
            return Ok(None);
        }
        let mut allow_reply = true;
        let mut allow_document = false;
        // Interpret the ordered changes, not just the last message. A title
        // edit cannot clear an outstanding document request.
        for req in task.requests.iter().skip(1) {
            let source =
                self.message(&req.parent)?.ok_or("missing chat update")?;
            if !source.is_input()
                || source.task_id.as_ref().is_some_and(|id| id != &task.id)
            {
                return Err("chat update belongs to another target".into());
            }
            if !whole_goal(&source.text, &req.brief) {
                return Ok(Some(ReplyUpdate {
                    for_input: task.target().into(),
                    allow_reply: false,
                    allow_document: false,
                }));
            }
            let chat = clauses(&req.brief).any(|s| {
                no_document(s) || explicit_chat(s.trim_start_matches('仍'))
            });
            let document = clauses(&req.brief)
                .any(|s| !no_document(s) && mentions_document(s));
            if chat || document {
                allow_reply = chat && !document;
                allow_document = document && !chat;
            }
        }
        Ok(Some(ReplyUpdate {
            for_input: task.target().into(),
            allow_reply,
            allow_document,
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
             AND json_extract(body,'$.origin')='work' AND json_extract(body,'$.turn_id') IS NOT NULL
             AND json_extract(body,'$.wait_id') IS NULL ORDER BY rowid DESC LIMIT 1",
            [serde_json::to_string(&parents).map_err(super::err)?,task.id.clone()],
            |row|row.get(0)
        ).optional().map_err(super::err)?;
        Ok(text.map(|text| if text.len()<=crate::assets::EDIT_BYTES {
            serde_json::json!({"last_answer":text})
        } else {
            serde_json::json!({"last_answer":{"unavailable":"over the 64 KiB reading limit"}})
        }))
    }

    pub(crate) fn publish_answer(&mut self, task: &Task) -> Outcome<()> {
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
        if source.task_id.is_some() {
            return self.deliver(task, &work);
        }
        let mut main =
            Message::publication(Some(task.target()), "report", answer, vec![]);
        main.turn_id = work.turn_id.clone();
        self.publish(task, &main, Some(&work))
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
        assert!(ChatReply::request(&db, &parent, request, quote).is_ok());
        assert!(
            ChatReply::request(&db, &parent, "请整理成附件", quote).is_err()
        );
        for bad in [
            "不要只在主聊回复，必须交付文件。",
            "交付文件",
            "只在主聊回复两句，另附文件。",
            "只在主聊回复。只在主聊回复。",
        ] {
            let wrong = commission(&db, bad);
            assert!(
                ChatReply::request(&db, &wrong, request, quote).is_err(),
                "{bad}"
            );
        }
        let english = "Compare routes. Reply in chat only.";
        let input = commission(&db, english);
        assert!(
            ChatReply::request(&db, &input, english, "Reply in chat only")
                .is_ok()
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
        let bound = ChatReply::request(&db, &parent, brief, quote);
        assert!(bound.is_ok(), "B's file cannot disable A's answer");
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
            ChatReply::request(&db, &source, text, "只在主聊回复").unwrap(),
        );
        for (brief, chat, file) in [
            ("请创建一份 Markdown 文件。", false, true),
            ("标题改短一点。", false, true),
            ("请把刚才的答案缩短，不要生成文件。", true, false),
            ("只保留两条建议。", true, false),
            ("请创建一份 Markdown 文件。", false, true),
            ("只在主聊回答。", true, false),
        ] {
            let parent = commission(&db, brief);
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
    fn second_message_failure_rolls_back_both_views_and_the_task_status() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::workspace(dir.path(), "machine").unwrap();
        let mut db = Store::open(&root).unwrap();
        let text = "Reply in chat only";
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
        let mut reply = ChatReply::request(&db, &parent, text, text).unwrap();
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
}
