use super::{
    Connection, Message, Outcome, Store, Task, Waiting, err, insert, params,
    rows,
};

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

    pub(crate) fn recent_dialogue(
        &self,
        task: &Task,
    ) -> Outcome<Vec<serde_json::Value>> {
        let mut recent:Vec<serde_json::Value>=rows(&self.db,
            "SELECT json_object('role',json_extract(body,'$.origin'),'text',json_extract(body,'$.text'))
             FROM chat_message WHERE json_extract(body,'$.task_id')=?
               AND json_extract(body,'$.origin') IN ('user','work')
               AND json_extract(body,'$.kind')='message' ORDER BY rowid DESC LIMIT 24",
             [&task.id])?;
        recent.reverse();
        Ok(recent)
    }
}
