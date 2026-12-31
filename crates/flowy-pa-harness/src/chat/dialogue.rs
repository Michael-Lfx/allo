use super::{
    Connection, InputKind, Message, OptionalExtension, Outcome, Store, Task,
    Waiting, err, insert, params, rows,
};

pub(crate) enum CardForwardOutcome {
    Forwarded {
        message_id: String,
    },
    Refused {
        error: &'static str,
        reason: String,
        next: String,
        kind: Option<String>,
        task: Option<String>,
        title: Option<String>,
    },
}

fn is_valid_main_reply_target(msg: &Message, expected_id: &str) -> bool {
    msg.id == expected_id
        && msg.is_input()
        && msg.task_id.is_none()
        && msg.kind == InputKind::Message
        && msg.wait_id.is_none()
}

impl Task {
    pub(crate) fn forwardable_wait(&self) -> Option<&Waiting> {
        if self.archived
            || !self.is_origin_here()
            || self.status != "waiting"
            || self.private_action.is_some()
        {
            return None;
        }
        self.waiting
            .as_ref()
            .filter(|w| w.kind == "information" && !w.prompt.trim().is_empty())
    }
}

pub(crate) const DEFAULT_READ_LAST: usize = 6;
pub(crate) const MAX_READ_LAST: usize = 30;
pub(crate) const MAX_READ_CHARS: usize = 30_000;

pub(crate) fn slice_chars(
    text: &str,
    from: usize,
    max_chars: usize,
) -> (&str, usize, usize, usize) {
    let mut total = 0usize;
    let mut start_byte = None;
    let mut end_byte = None;
    let limit = from.saturating_add(max_chars);
    for (byte_idx, _) in text.char_indices() {
        if total == from {
            start_byte = Some(byte_idx);
        }
        if total == limit {
            end_byte = Some(byte_idx);
        }
        total += 1;
    }
    let (slice, actual_start) = match start_byte {
        Some(start) => (&text[start..end_byte.unwrap_or(text.len())], from),
        None => ("", total),
    };
    let actual_end = actual_start + slice.chars().count();
    (slice, actual_start, actual_end, total)
}

impl Message {
    fn question(task: &Task, wait: &Waiting) -> Self {
        let mut question = Self::publication(
            Some(task.target()),
            "work",
            &wait.prompt,
            vec![],
        );
        question.task_id = Some(task.id.clone());
        question.wait_id = Some(wait.wait_id.clone());
        question
    }
}

// A pre-upgrade wait may be the only remaining copy of the question.
// Recover just that wait on a matching answer, inside the same transaction.
pub(super) fn preserve_question(
    db: &Connection,
    task: &Task,
    wait: &Waiting,
) -> Outcome<()> {
    let found:bool=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_message WHERE json_extract(body,'$.origin')='work'
         AND json_extract(body,'$.task_id')=? AND json_extract(body,'$.wait_id')=?)",
        params![task.id,wait.wait_id],|r|r.get(0)).map_err(err)?;
    if !found {
        insert(db, &Message::question(task, wait))?
    }
    Ok(())
}

impl Store {
    pub(crate) fn ask(&mut self, task: &mut Task, prompt: &str) -> Outcome<()> {
        let wait = Waiting {
            wait_id: crate::id(),
            kind: "information".into(),
            prompt: prompt.into(),
        };
        let question = Message::question(task, &wait);
        task.waiting = Some(wait);
        task.put_off = None;
        task.put_off_version = task.put_off_version.saturating_add(1);
        task.status = "waiting".into();
        self.deliver(task, &question)
    }

    // Keep the ordered task briefs (including late Main forwarding) and
    // associate each question only with the answer to its own wait.
    pub(crate) fn answered(
        &self,
        task: &Task,
    ) -> Outcome<std::collections::HashMap<String, String>> {
        let pairs:Vec<(String,String)>=rows(&self.db,
            "SELECT json_array(a.id,json_extract(q.body,'$.text'))
             FROM chat_message q JOIN chat_message a
               ON json_extract(q.body,'$.wait_id')=json_extract(a.body,'$.wait_id')
             WHERE json_extract(q.body,'$.task_id')=?1 AND json_extract(a.body,'$.task_id')=?1
               AND json_extract(q.body,'$.origin')='work' AND a.parent IS NULL
               AND json_extract(a.body,'$.kind')='message' AND q.rowid<a.rowid",
             [&task.id])?;
        let count = pairs.len();
        let by_answer = std::collections::HashMap::from_iter(pairs);
        if by_answer.len() != count {
            return Err("ambiguous task question".into());
        }
        Ok(by_answer)
    }

    pub(crate) fn read_dialogue(
        &self,
        task: &Task,
        last: usize,
        from: usize,
    ) -> Outcome<Vec<serde_json::Value>> {
        let limit = i64::try_from(last).map_err(err)?;
        let active_card_id = if self.is_main_owned(task)? {
            task.forwardable_wait().map(|w| w.wait_id.as_str())
        } else {
            None
        };
        let mut stmt = self
            .db
            .prepare(
                "SELECT json_extract(body,'$.origin'), json_extract(body,'$.text'), json_extract(body,'$.wait_id')
                 FROM chat_message
                 WHERE json_extract(body,'$.task_id')=?1
                   AND json_extract(body,'$.origin') IN ('user','work')
                   AND json_extract(body,'$.kind')='message'
                 ORDER BY rowid DESC LIMIT ?2",
            )
            .map_err(err)?;
        let mut recent = stmt
            .query_map(params![task.id, limit], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        recent.reverse();
        Ok(recent
            .into_iter()
            .map(|(role, text, wait_id)| {
                let (slice, start, end, total) =
                    slice_chars(&text, from, MAX_READ_CHARS);
                let truncated = end < total;
                let mut chars = serde_json::json!({
                    "from": start,
                    "to": end,
                    "total": total,
                    "truncated": truncated,
                });
                if truncated {
                    chars["next_from"] = serde_json::json!(end);
                }
                let mut item = serde_json::json!({
                    "role": role,
                    "text": slice,
                    "chars": chars,
                });
                if role == "work"
                    && let Some(wid) = wait_id
                {
                    if active_card_id == Some(wid.as_str()) {
                        item["cardId"] = serde_json::json!(&wid);
                    }
                    item["wait_id"] = serde_json::json!(wid);
                }
                item
            })
            .collect())
    }
}

pub(crate) enum ApprovalNoticeOutcome {
    /// Notice inserted now or already durable for this exact `wait_id`.
    Notified,
    /// Stale, changed, cancelled or unauthorized; never execute or retry.
    Ineligible,
    /// Confirmed rolled back or failed before any write; safe backoff retry.
    NotApplied,
    /// Lock/commit outcome not confirmed; never auto-retry as a fresh write.
    Unconfirmed,
}

fn approval_wait_current(
    db: &Store,
    task: &Task,
    revision: u64,
    attempt: u64,
    wait_id: &str,
) -> bool {
    !task.archived
        && !task.is_application()
        && db.is_main_owned(task).unwrap_or(false)
        && task.is_origin_here()
        && task.status == "waiting"
        && task.revision == revision
        && task.review_attempt == attempt
        && task.active_put_off().is_none()
        && task
            .waiting
            .as_ref()
            .is_some_and(|w| w.kind == "approval" && w.wait_id == wait_id)
        && task.private_action.is_some()
}

impl Store {
    /// Persist one safe approval-needed hint on Main with IPC `origin="notice"`,
    /// strictly deduplicated by durable `wait_id` (never matching ordinary
    /// application notices). Never exposes action details, fee, payload, or
    /// private notes, and never decides approval or executes the action.
    ///
    /// Associated (no `self`) so a caller can never pass a locked `Store`
    /// across the external authorization callback.
    pub(crate) fn notify_approval_wait(
        host: &crate::Inner,
        task_id: &str,
        revision: u64,
        attempt: u64,
        wait_id: &str,
    ) -> ApprovalNoticeOutcome {
        // 1. Snapshot the exact pending wait while briefly holding the lock.
        let snapshot = {
            let Ok(db) = host.store() else {
                return ApprovalNoticeOutcome::Unconfirmed;
            };
            let Ok(task) = db.task(task_id) else {
                return ApprovalNoticeOutcome::Ineligible;
            };
            if task.status == "unknown" {
                return ApprovalNoticeOutcome::Unconfirmed;
            }
            if host.cancel.is_cancelled()
                || !approval_wait_current(
                    &db, &task, revision, attempt, wait_id,
                )
            {
                return ApprovalNoticeOutcome::Ineligible;
            }
            task
        };
        // 2. Store lock is released: run only the read-only existing check.
        let Some(pending) = snapshot.private_action.clone() else {
            return ApprovalNoticeOutcome::Ineligible;
        };
        if !pending.authorization_active(host, &snapshot, wait_id)
            || host.cancel.is_cancelled()
        {
            return ApprovalNoticeOutcome::Ineligible;
        }
        // 3. Re-acquire the lock and re-verify exact identity and state.
        let Ok(mut db) = host.store() else {
            return ApprovalNoticeOutcome::Unconfirmed;
        };
        let Ok(current) = db.task(task_id) else {
            // Read failed before any write began: confirmed zero writes.
            return ApprovalNoticeOutcome::NotApplied;
        };
        if current.status == "unknown" {
            return ApprovalNoticeOutcome::Unconfirmed;
        }
        let same_wait = match (&current.waiting, &snapshot.waiting) {
            (Some(a), Some(b)) => {
                a.kind == b.kind
                    && a.wait_id == b.wait_id
                    && a.prompt == b.prompt
                    && a.wait_id == wait_id
            }
            (None, None) => false,
            _ => false,
        };
        if host.cancel.is_cancelled()
            || current.id != snapshot.id
            || current.source != snapshot.source
            || current.revision != snapshot.revision
            || current.review_attempt != snapshot.review_attempt
            || current.private_action != snapshot.private_action
            || !same_wait
            || !approval_wait_current(&db, &current, revision, attempt, wait_id)
        {
            return ApprovalNoticeOutcome::Ineligible;
        }

        // 4. Idempotent publication in one transaction.
        let Ok(tx) = db.db.transaction() else {
            return ApprovalNoticeOutcome::NotApplied;
        };
        let existing: rusqlite::Result<Option<String>> = tx
            .query_row(
                "SELECT id FROM chat_message
                 WHERE json_extract(body,'$.origin')='notice'
                   AND json_extract(body,'$.wait_id')=?1
                   AND json_extract(body,'$.notice_key') IS NULL LIMIT 1",
                [wait_id],
                |row| row.get(0),
            )
            .optional();
        let Ok(existing) = existing else {
            return if tx.rollback().is_ok() {
                ApprovalNoticeOutcome::NotApplied
            } else {
                ApprovalNoticeOutcome::Unconfirmed
            };
        };
        if existing.is_some() {
            return ApprovalNoticeOutcome::Notified;
        }
        if host.cancel.is_cancelled() {
            drop(tx);
            return ApprovalNoticeOutcome::Ineligible;
        }
        let title: String = current
            .title
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect();
        let text = format!(
            "任务「{title}」有一项操作等待你审批。请在原任务中查看并处理；主聊文字不能授权，未经你在原任务批准不会执行。"
        );
        let mut msg = Message::publication(
            Some(current.source.as_str()),
            "notice",
            &text,
            vec![],
        );
        msg.wait_id = Some(wait_id.to_owned());
        if insert(&tx, &msg).is_err() {
            return if tx.rollback().is_ok() {
                ApprovalNoticeOutcome::NotApplied
            } else {
                ApprovalNoticeOutcome::Unconfirmed
            };
        }
        if tx.commit().is_ok() {
            ApprovalNoticeOutcome::Notified
        } else {
            ApprovalNoticeOutcome::Unconfirmed
        }
    }

    pub(crate) fn forward_card(
        &mut self,
        caller_id: &str,
        card_id: &str,
        reply_to: Option<&str>,
    ) -> Outcome<CardForwardOutcome> {
        let Some(caller) = self.message(caller_id)? else {
            return Err("unknown main input".into());
        };
        if !caller.is_input() || caller.task_id.is_some() {
            return Err("card_forward is only available in main chat".into());
        }

        let mut matches: Vec<Task> = self
            .tasks()?
            .into_iter()
            .filter(|t| {
                t.waiting.as_ref().is_some_and(|w| w.wait_id == card_id)
            })
            .collect();
        if matches.len() > 1 {
            return Ok(CardForwardOutcome::Refused {
                error: "card_ambiguous",
                reason: "Multiple tasks matched this cardId.".into(),
                next: "Nothing was forwarded. Inspect chat_list and direct the guardian to the exact original task."
                    .into(),
                kind: None,
                task: None,
                title: None,
            });
        }
        let Some(task) = matches.pop() else {
            let historical_task: Option<String> = self
                .db
                .query_row(
                    "SELECT json_extract(body,'$.task_id') FROM chat_message
                     WHERE json_extract(body,'$.origin')='work'
                       AND json_extract(body,'$.wait_id')=?1
                       AND json_extract(body,'$.task_id') IS NOT NULL
                     ORDER BY rowid DESC LIMIT 1",
                    [card_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
                .map_err(err)?
                .flatten();
            if let Some(tid) = historical_task
                && let Ok(t) = self.task(&tid)
                && self.is_main_owned(&t)?
                && t.is_origin_here()
            {
                return Ok(CardForwardOutcome::Refused {
                    error: "card_not_active",
                    reason: "This question was already answered or is no longer waiting."
                        .into(),
                    next: "Nothing was forwarded. Do not resend answered or historical questions; direct the guardian to the original task if follow-up is needed."
                        .into(),
                    kind: None,
                    task: (!t.archived).then_some(t.id),
                    title: (!t.archived).then_some(t.title),
                });
            }
            return Ok(CardForwardOutcome::Refused {
                error: "card_not_found",
                reason: "No active information question matches this cardId in this main chat."
                    .into(),
                next: "Nothing was forwarded. Do not guess or fabricate a card; check chat_list/chat_read or direct the guardian to the original task."
                    .into(),
                kind: None,
                task: None,
                title: None,
            });
        };

        if !self.is_main_owned(&task)?
            || !task.is_origin_here()
            || self.chat_of(caller_id)? != self.chat_of(&task.source)?
        {
            return Ok(CardForwardOutcome::Refused {
                error: "card_not_found",
                reason: "No active information question matches this cardId in this main chat."
                    .into(),
                next: "Nothing was forwarded. Only active information questions owned by this main chat can be forwarded; direct the guardian to the original task if needed."
                    .into(),
                kind: None,
                task: None,
                title: None,
            });
        }
        if task.archived || task.status != "waiting" {
            return Ok(CardForwardOutcome::Refused {
                error: "card_not_active",
                reason: "This task is archived or no longer waiting on this card."
                    .into(),
                next: "Nothing was forwarded. Do not forward archived or inactive waits; direct the guardian to the original task if needed."
                    .into(),
                kind: None,
                task: (!task.archived).then_some(task.id),
                title: (!task.archived).then_some(task.title),
            });
        }
        let Some(wait) = task.waiting.as_ref() else {
            return Ok(CardForwardOutcome::Refused {
                error: "card_not_active",
                reason: "This task has no active wait.".into(),
                next: "Nothing was forwarded. Direct the guardian to the original task."
                    .into(),
                kind: None,
                task: Some(task.id),
                title: Some(task.title),
            });
        };
        if task.private_action.is_some() || wait.kind != "information" {
            let blocked_kind = if task.private_action.is_some() {
                "approval".to_owned()
            } else {
                wait.kind.clone()
            };
            let title = &task.title;
            let next = if blocked_kind == "approval" {
                format!(
                    "Nothing was forwarded or decided. Approval cards cannot be forwarded in this no-card channel and chat text cannot decide approvals. Direct the guardian to open task「{title}」and approve or decline the request directly there."
                )
            } else {
                format!(
                    "Nothing was forwarded. {blocked_kind} cards cannot be forwarded in this no-card channel. Direct the guardian to open task「{title}」and handle it directly there."
                )
            };
            return Ok(CardForwardOutcome::Refused {
                error: "unsupported_card_kind",
                reason: format!(
                    "Cannot forward a {blocked_kind} card on a no-card channel; only active information questions can be forwarded."
                ),
                next,
                kind: Some(blocked_kind),
                task: Some(task.id),
                title: Some(task.title),
            });
        }
        if wait.prompt.trim().is_empty() {
            return Ok(CardForwardOutcome::Refused {
                error: "card_unavailable",
                reason: "The waiting question has no prompt text to forward."
                    .into(),
                next: "Nothing was forwarded. Direct the guardian to open the original task."
                    .into(),
                kind: None,
                task: Some(task.id),
                title: Some(task.title),
            });
        }

        let target_id = reply_to.unwrap_or(task.source.as_str());
        let valid_target = self
            .message(target_id)?
            .is_some_and(|m| is_valid_main_reply_target(&m, target_id));
        if !valid_target
            || self.chat_of(target_id)? != self.chat_of(caller_id)?
        {
            return Ok(CardForwardOutcome::Refused {
                error: "invalid_reply_target",
                reason: "replyTo must identify an existing user message in this main chat."
                    .into(),
                next: "Nothing was forwarded. Omit replyTo to reply to the task's original commission, pass a valid main-chat user message id, or direct the guardian to the original task."
                    .into(),
                kind: None,
                task: Some(task.id),
                title: Some(task.title),
            });
        }

        let wait_id = wait.wait_id.clone();
        let prompt = wait.prompt.clone();
        let reply_parent = target_id.to_owned();
        let turn_id = caller.turn_id;

        let tx = self.db.transaction().map_err(err)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT body FROM chat_message
                 WHERE json_extract(body,'$.origin')='forward'
                   AND json_extract(body,'$.task_id') IS NULL
                   AND json_extract(body,'$.wait_id')=?1
                 ORDER BY rowid ASC LIMIT 1",
                [&wait_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        if let Some(raw) = existing {
            let saved: Message = serde_json::from_str(&raw).map_err(err)?;
            if saved.text != prompt {
                return Err(
                    "forwarded card already recorded different text".into()
                );
            }
            return Ok(CardForwardOutcome::Forwarded {
                message_id: saved.id,
            });
        }

        let mut msg = Message::publication(
            Some(reply_parent.as_str()),
            "forward",
            &prompt,
            vec![],
        );
        msg.turn_id = turn_id;
        msg.wait_id = Some(wait_id);
        insert(&tx, &msg)?;
        tx.commit().map_err(err)?;
        Ok(CardForwardOutcome::Forwarded { message_id: msg.id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_chars_respects_chinese_utf8_boundaries_and_offsets() {
        let text = format!("开头{}结尾", "汉".repeat(32_000));
        let (first, s0, e0, total) = slice_chars(&text, 0, MAX_READ_CHARS);
        assert_eq!(total, 32_004);
        assert_eq!((s0, e0), (0, 30_000));
        assert_eq!(first.chars().count(), 30_000);
        assert!(first.starts_with("开头"));

        let (second, s1, e1, total1) = slice_chars(&text, e0, MAX_READ_CHARS);
        assert_eq!(total1, 32_004);
        assert_eq!((s1, e1), (30_000, 32_004));
        assert_eq!(second.chars().count(), 2_004);
        assert!(second.ends_with("结尾"));
        assert_eq!(format!("{first}{second}"), text);

        let (past, s2, e2, total2) = slice_chars(&text, 99_999, MAX_READ_CHARS);
        assert_eq!((past, s2, e2, total2), ("", 32_004, 32_004, 32_004));
    }
}
