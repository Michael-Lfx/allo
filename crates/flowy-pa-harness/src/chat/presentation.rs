use super::{Message, OptionalExtension, Store, err, insert, params};
use crate::{Outcome, Presentation};
use serde_json::Value;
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
            || (emoji.is_some() && !self.linked(target)?.is_empty())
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
        &self,
        item: &Presentation,
    ) -> Outcome<()> {
        self.db.execute("INSERT INTO presentation_attempt(turn,call,message) VALUES(?,?,?)",
            params![item.turn,item.tool_use_id,item.message_id]).map_err(err)?;
        self.private_changes.set(self.private_changes.get() + 1);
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
