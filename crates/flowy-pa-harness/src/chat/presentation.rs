use super::{Message, OptionalExtension, Store, err, insert, params};
use crate::{Outcome, Presentation};
use serde_json::Value;
fn activation_key(draft: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut identity = serde_json::json!([
        draft["trigger"],
        draft["account"],
        draft["actionName"],
        draft["args"]
    ]);
    identity.sort_all_objects();
    if identity[0]["type"] == "event-bus"
        && let Some(conditions) =
            identity[0].get_mut("filter").and_then(Value::as_array_mut)
    {
        conditions.sort_by_cached_key(Value::to_string);
        conditions.dedup();
    }
    format!("{:x}", Sha256::digest(identity.to_string().as_bytes()))
}

impl Store {
    pub(crate) fn react(
        &self,
        source: &str,
        target: &str,
        emoji: Option<&str>,
    ) -> Outcome<()> {
        let m = self.message(target)?.ok_or("unknown reaction target")?;
        if !m.is_input()
            || m.task_id.is_some()
            || self.chat_of(source)? != self.chat_of(target)?
            || (emoji.is_some()
                && self.linked(target)?.iter().any(|task| {
                    task.target() == target
                        && !super::task_meta::is_ended_status(&task.status)
                }))
        {
            return Err("ineligible target".into());
        }
        self.db.execute("UPDATE chat_message SET body=json_set(body,'$.reaction',?1) WHERE id=?2",params![emoji,target]).map_err(err)?;
        Ok(())
    }
    pub(crate) fn chat_of(&self, key: &str) -> Outcome<String> {
        self.db.query_row("SELECT COALESCE(json_extract(body,'$.topic'),'main') FROM chat_message WHERE id=?",[key],|r|r.get(0)).map_err(err)
    }
    pub(crate) fn decoration(&self, key: &str) -> Outcome<Option<Value>> {
        let raw:Option<String>=self.db.query_row(
         "SELECT CASE WHEN json_extract(body,'$.reaction') IS NOT NULL THEN json_object('reaction',json_extract(body,'$.reaction')) ELSE json_extract(body,'$.presentation') END FROM chat_message WHERE id=?",
          [key],|r|r.get(0)).optional().map_err(err)?.flatten();
        raw.map(|s| serde_json::from_str(&s).map_err(err))
            .transpose()
    }
    pub(crate) fn reserve_presentation(
        &mut self,
        item: &Presentation,
    ) -> Outcome<()> {
        self.reserve_effect(item, None)
    }

    pub(crate) fn reserve_effect(
        &mut self,
        item: &Presentation,
        activation: Option<(&str, &Value)>,
    ) -> Outcome<()> {
        let tx = self.db.transaction().map_err(err)?;
        // An unknown presentation blocks every further card in the turn,
        // including retries with a fresh tool id or altered fallback text.
        let n=tx.execute("INSERT INTO presentation_attempt(turn,call,message)
          SELECT ?1,?2,?3 WHERE NOT EXISTS (
             SELECT 1 FROM presentation_attempt p LEFT JOIN chat_message m ON m.id=p.message
             WHERE p.turn=?1 AND m.id IS NULL)",
          params![item.turn,item.tool_use_id,item.message_id]).map_err(err)?;
        if n != 1 {
            return Err("unconfirmed presentation".into());
        }
        // A change of tool id, wording or review revision cannot authorize
        // a second execution. Commit the effect key BEFORE either host call.
        if let Some((task, draft)) = activation {
            let effect = activation_key(draft);
            if draft["trigger"]["filter"].is_array() {
                // Older reservations hashed the original order. Reconstruct
                // them only from a confirmed card, never from a guess.
                let mut stmt = tx.prepare("SELECT json_extract(m.body,'$.presentation.draft')
                    FROM routine_activation a LEFT JOIN chat_message m ON m.id=a.message
                    WHERE a.task=?1").map_err(err)?;
                let mut cards = stmt.query([task]).map_err(err)?;
                while let Some(row) = cards.next().map_err(err)? {
                    let json = row
                        .get::<_, Option<String>>(0)
                        .map_err(err)?
                        .ok_or("unconfirmed prior activation")?;
                    let previous: Value =
                        serde_json::from_str(&json).map_err(err)?;
                    if activation_key(&previous) == effect {
                        return Err("activation already reserved".into());
                    }
                }
            }
            tx.execute("INSERT INTO routine_activation(task,effect,message) VALUES(?1,?2,?3)",
                params![task,effect,item.message_id]).map_err(|_|"activation already reserved".to_string())?;
        }
        tx.commit().map_err(err)?;
        self.private_changes.set(
            self.private_changes.get() + 1 + u64::from(activation.is_some()),
        );
        Ok(())
    }
    pub(crate) fn post_presentation(
        &mut self,
        item: &Presentation,
        reply: &Message,
    ) -> Outcome<()> {
        let tx = self.db.transaction().map_err(err)?;
        insert(&tx, reply)?;
        let count=tx.execute("UPDATE chat_message SET body=json_set(body,'$.presentation',json(?1),'$.presentation.toolUseId',?2)
            WHERE id=?3 AND EXISTS(SELECT 1 FROM presentation_attempt WHERE turn=?4 AND call=?2 AND message=?3)",params![item.content.to_string(),item.tool_use_id,reply.id,item.turn]).map_err(err)?;
        if count != 1 {
            return Err("missing presentation receipt".into());
        }
        tx.commit().map_err(err)
    }
}

#[test]
fn legacy_activation_uses_the_confirmed_draft_and_preserves_action_order() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(dir.path()).unwrap();
    let msg = Message::reply("input", "review", vec![]);
    let mut draft = json!({"trigger":{"type":"event-bus","filter":[{"field":"z","equals":"2"},{"field":"a","equals":"1"}]},"actionName":"sample:read","args":{"steps":[1,2]}});
    let item = Presentation {
        input: "input".into(),
        turn: "turn".into(),
        tool_use_id: "call".into(),
        message_id: msg.id.clone(),
        content: json!({"type":"routine","draft":draft}),
    };
    db.reserve_presentation(&item).unwrap();
    db.post_presentation(&item, &msg).unwrap();
    db.db.execute("INSERT INTO routine_activation(task,effect,message) VALUES('task','legacy-order',?1)",[&msg.id]).unwrap();
    draft["trigger"]["filter"].as_array_mut().unwrap().reverse();
    let next = Presentation {
        turn: "next".into(),
        message_id: "new".into(),
        ..item
    };
    assert_eq!(
        db.reserve_effect(&next, Some(("task", &draft)))
            .unwrap_err(),
        "activation already reserved"
    );
    draft["args"]["steps"] = json!([2, 1]);
    db.reserve_effect(&next, Some(("task", &draft))).unwrap();
}
