use super::{Outcome, Store, Task, err, params, persist};

#[derive(Clone, Copy)]
pub(crate) enum Landing {
    Started,
    Steering,
}

impl Store {
    pub(crate) fn start_main(&self, msg: &mut super::Message) -> Outcome<()> {
        let turn = crate::id();
        let changed = self.db.execute(
            "UPDATE chat_message SET body=json_set(body,'$.turn_id',?1,'$.status','running')
             WHERE id=?2 AND parent IS NULL AND json_extract(body,'$.task_id') IS NULL
             AND json_extract(body,'$.status')='queued' AND json_extract(body,'$.turn_id') IS NULL",
            params![turn,msg.id],
        ).map_err(err)?;
        if changed != 1 {
            return Err("main input no longer queued".into());
        }
        msg.turn_id = Some(turn);
        msg.status = "running".into();
        Ok(())
    }

    // The Work conversation owns its receipt. A forwarded request keeps
    // its original Main receipt even when it targets several tasks.
    pub(crate) fn take_turn(
        &mut self,
        expected: &Task,
        turn: &str,
        landing: Landing,
    ) -> Outcome<()> {
        let mut task = self.task(&expected.id)?;
        if task.status != "queued"
            || task.id != expected.id
            || task.revision != expected.revision
            || task.received != expected.received
            || task.depth != expected.depth
            || task.private_action.is_some()
            || self.active.get(&task.id).is_none_or(|t| t.is_cancelled())
        {
            return Err("work no longer queued".into());
        }
        let previous = task.received;
        task.received = task.revision;
        task.status = "running".into();
        if task.is_application() {
            return self.save(&task);
        }
        let disposition = match landing {
            Landing::Started => "started",
            Landing::Steering => "steering",
        };
        let tx = self.db.transaction().map_err(err)?;
        for request in &task.requests {
            if !request
                .revision
                .is_some_and(|v| previous < v && v <= task.revision)
            {
                continue;
            }
            // Update only the landing facts. Preserve private uploads and attempt records.
            tx.execute(
                "UPDATE chat_message SET body=json_set(body,'$.turn_id',?1,'$.status',?2)
                 WHERE id=?3 AND parent IS NULL AND json_extract(body,'$.task_id')=?4
                 AND json_extract(body,'$.status')='linked' AND json_extract(body,'$.turn_id') IS NULL",
                params![turn,disposition,request.parent,task.id],
            ).map_err(err)?;
        }
        persist(&tx, &task)?;
        tx.commit().map_err(err)
    }
}
