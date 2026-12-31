use super::{
    Connection, Message, Outcome, Store, Task, Waiting, err, insert, params,
    rows,
};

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
        let mut stmt = self
            .db
            .prepare(
                "SELECT json_extract(body,'$.origin'), json_extract(body,'$.text')
                 FROM chat_message
                 WHERE json_extract(body,'$.task_id')=?1
                   AND json_extract(body,'$.origin') IN ('user','work')
                   AND json_extract(body,'$.kind')='message'
                 ORDER BY rowid DESC LIMIT ?2",
            )
            .map_err(err)?;
        let mut recent = stmt
            .query_map(params![task.id, limit], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        recent.reverse();
        Ok(recent
            .into_iter()
            .map(|(role, text)| {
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
                serde_json::json!({
                    "role": role,
                    "text": slice,
                    "chars": chars,
                })
            })
            .collect())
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
