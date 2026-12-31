use super::{Store, err, params};
use crate::{
    Harness, Inner, Message, Outcome, ProjectTarget, Snapshot,
    concierge::Effects, live, pi,
};
use rpi_agent::AgentTool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, Weak};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Topic {
    pub chat_id: String,
    pub name: String,
    pub version: u64,
    pub archived: bool,
    pub working_folders: Vec<Value>,
}
pub struct TopicHost {
    pub active: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Validates a folder reference. Grants remain per Work revision.
    pub available: Arc<dyn Fn(&ProjectTarget) -> bool + Send + Sync>,
}
impl Inner {
    pub(crate) fn topic_active(&self) -> bool {
        !self.cancel.is_cancelled()
            && self.topics.get().is_some_and(|p| (p.active)())
    }
}
impl Harness {
    pub fn register_topic_host(&self, port: TopicHost) -> Outcome<()> {
        self.inner
            .topics
            .set(port)
            .map_err(|_| "topic host already installed".into())
    }
    pub fn chats(&self) -> Outcome<Vec<Topic>> {
        if !self.inner.topic_active() {
            return Err("chat list unavailable".into());
        }
        self.inner.store()?.chats()
    }
    pub fn topic_snapshot(&self, chat: &str) -> Outcome<Snapshot> {
        if !self.inner.topic_active() {
            return Err("topic unavailable".into());
        }
        let db = self.inner.store()?;
        db.topic(chat)?;
        db.snapshot_for(chat)
    }
    pub fn archive_topic(
        &self,
        chat: &str,
        version: u64,
        archive: bool,
    ) -> Outcome<()> {
        if chat == "main" || !self.inner.topic_active() {
            return Err("topic unavailable".into());
        }
        let db = self.inner.store()?;
        let n=db.db.execute("UPDATE concierge_chat SET archived=?1,version=version+1 WHERE id=?2 AND version=?3 AND archived!=?1",params![archive,chat,version]).map_err(err)?;
        if n != 1 {
            return Err("stale topic".into());
        }
        Ok(())
    }
}
impl Store {
    pub(crate) fn chats(&self) -> Outcome<Vec<Topic>> {
        let mut q=self.db.prepare("SELECT id,name,version,archived,folders FROM concierge_chat ORDER BY rowid").map_err(err)?;
        let mut rows = q.query([]).map_err(err)?;
        let mut all = vec![];
        while let Some(r) = rows.next().map_err(err)? {
            let folders: String = r.get(4).map_err(err)?;
            all.push(Topic {
                chat_id: r.get(0).map_err(err)?,
                name: r.get(1).map_err(err)?,
                version: r.get(2).map_err(err)?,
                archived: r.get(3).map_err(err)?,
                working_folders: serde_json::from_str(&folders).map_err(err)?,
            });
        }
        Ok(all)
    }
    pub(crate) fn topic(&self, key: &str) -> Outcome<Topic> {
        self.chats()?
            .into_iter()
            .find(|c| c.chat_id == key)
            .ok_or("unknown chat".into())
    }
}
fn folder(v: &Value) -> Outcome<ProjectTarget> {
    let o = v.as_object().ok_or("missing folder")?;
    let path = v["path"].as_str().ok_or("missing folder path")?.to_owned();
    let item = match v["kind"].as_str() {
        Some("device") if o.len() == 3 && v["deviceId"] == "local" => {
            ProjectTarget::LocalFolder(path)
        }
        Some("project") if o.len() == 2 => ProjectTarget::Project(path),
        _ => return Err("invalid folder".into()),
    };
    item.valid()
        .then_some(item)
        .ok_or("unsupported folder reference".into())
}

fn apply(
    weak: &Weak<Inner>,
    src: &str,
    turn: &str,
    call: &str,
    start: bool,
    args: &Value,
) -> Outcome<Value> {
    let h = live(weak)?;
    let check = || {
        if !h.topic_active() || call.is_empty() {
            return Err("topic host unavailable".to_owned());
        }
        let db = h.store()?;
        db.active_attempt(src)?;
        if db.watches.running(src, None)
            || db.message(src)?.and_then(|m| m.turn_id).as_deref() != Some(turn)
        {
            return Err("inactive topic turn".into());
        }
        let here = db.chat_of(src)?;
        if db.topic(&here)?.archived {
            return Err("archived chat".into());
        }
        Ok((db, here))
    };
    let o = args.as_object().ok_or("invalid topic input")?;
    if o.keys().any(|k| {
        k != "name"
            && (start
                || !matches!(
                    k.as_str(),
                    "chatId" | "addWorkingFolders" | "removeWorkingFolders"
                ))
    }) {
        return Err("invalid settings".into());
    }
    let mut topic = {
        let (db, here) = check()?;
        if start {
            Topic {
                chat_id: crate::id(),
                name: String::new(),
                working_folders: vec![],
                archived: false,
                version: 0,
            }
        } else {
            let key = match o.get("chatId") {
                Some(v) => v.as_str().ok_or("invalid chat id")?,
                None => &here,
            };
            db.topic(key)?
        }
    };
    if topic.archived {
        return Err("archived topic".into());
    }
    if let Some(name) = o.get("name") {
        if topic.chat_id == "main" {
            return Err("main chat keeps its name".into());
        }
        topic.name = name
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 50)
            .ok_or("use a short topic name")?
            .to_owned()
    } else if start
        || (!o.contains_key("removeWorkingFolders")
            && !o.contains_key("addWorkingFolders"))
    {
        return Err("no change requested".into());
    }
    if let Some(items) = o.get("removeWorkingFolders") {
        let remove = items.as_array().ok_or("invalid folder list")?;
        for v in remove {
            folder(v)?;
            if !topic.working_folders.contains(v) {
                return Err("folder not on this chat".into());
            }
        }
        topic.working_folders.retain(|v| !remove.contains(v));
    }
    if let Some(items) = o.get("addWorkingFolders") {
        for v in items.as_array().ok_or("invalid folder list")? {
            let target = folder(v)?;
            if !topic.working_folders.contains(v) {
                if !h.topics.get().is_some_and(|p| (p.available)(&target)) {
                    return Err("folder not available".into());
                }
                topic.working_folders.push(v.clone())
            }
        }
    }
    let (mut db, _) = check()?;
    let tx = db.db.transaction().map_err(err)?;
    tx.execute(
        "INSERT INTO topic_call(turn,call) VALUES(?,?)",
        params![turn, call],
    )
    .map_err(|_| "duplicate topic operation")?;
    let result = if start {
        tx.execute(
            "INSERT INTO concierge_chat(id,name) VALUES(?,?)",
            params![topic.chat_id, topic.name],
        )
        .map_err(err)?;
        json!({"chatId":topic.chat_id,"name":topic.name,"link":format!("/chat/{}",topic.chat_id)})
    } else {
        let n=tx.execute("UPDATE concierge_chat SET name=?,folders=?,version=version+1 WHERE id=? AND version=? AND archived=0",
             params![topic.name,json!(topic.working_folders).to_string(),topic.chat_id,topic.version]).map_err(err)?;
        if n != 1 {
            return Err("topic changed".into());
        }
        json!({"chatId":topic.chat_id,"name":topic.name,"workingFolders":topic.working_folders})
    };
    tx.commit()
        .map_err(|_| "unconfirmed topic operation. Do not resend.")?;
    Ok(result)
}
pub(crate) fn tools(
    weak: &Weak<Inner>,
    source: &Message,
    effects: &Arc<Effects>,
) -> Vec<Arc<dyn AgentTool>> {
    let Some(turn) = source.turn_id.as_ref() else {
        return vec![];
    };
    if !source.is_input()
        || source.task_id.is_some()
        || !weak.upgrade().is_some_and(|h| h.topic_active())
    {
        return vec![];
    }
    let folders = json!({"type":"array","items":{"type":"object","required":["kind","path"],"additionalProperties":false,"properties":{"kind":{"type":"string","enum":["project","device"]},"path":{"type":"string"},"deviceId":{"type":"string","enum":["local"]}}}});
    [
        ("topic_start","Start a separate conversation for a single topic only when explicitly requested. Return its name, chatId and link.",json!({"type":"object","required":["name"],"additionalProperties":false,"properties":{"name":{"type":"string"}}})),
        ("topic_update","Change settings for the current chat or another chat from chat_list. Only a topic can be renamed. Add or remove project or local device working folders. This never grants file access.",json!({"type":"object","additionalProperties":false,"properties":{"chatId":{"type":"string"},"name":{"type":"string"},"addWorkingFolders":folders,"removeWorkingFolders":folders}}))
    ].into_iter().map(|(name,description,params)|{
        let weak=weak.clone();let src=source.id.clone();let turn=turn.clone();let effects=effects.clone();
        pi::identified_tool(name,description,params,Arc::new(move|call,args|{
            if !effects.may_start_action(){return Err("closed turn".into())}
            let result=apply(&weak,&src,&turn,call,name=="topic_start",&args).unwrap_or_else(|e|json!({"error":e}));
            Ok(result.to_string())
        }))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Input, InputError, InputKind};
    fn open(root: &std::path::Path) -> Harness {
        let h = Harness::open(
            root,
            "topic-user",
            rpi_ai::Model::new(
                "local",
                "local",
                rpi_ai::Api::Other("local".into()),
                "local",
                "",
            ),
            Arc::new(|_, _, _| panic!("unexpected inference")),
        )
        .unwrap();
        h.register_topic_host(TopicHost {
            active: Arc::new(|| true),
            available: Arc::new(|v| v.name() == "sample"),
        })
        .unwrap();
        h
    }
    fn setup(h: &Harness) -> (String, String) {
        let chat = crate::id();
        h.inner
            .store()
            .unwrap()
            .db
            .execute(
                "INSERT INTO concierge_chat(id,name) VALUES(?,'sample')",
                [&chat],
            )
            .unwrap();
        let k = crate::id();
        h.topic_submit(
            &chat,
            Input {
                input_id: k.clone(),
                text: "topic".into(),
                task_id: None,
                kind: InputKind::Message,
                expected_revision: None,
                upload_ids: vec![],
                wait_id: None,
            },
        )
        .unwrap();
        let db = h.inner.store().unwrap();
        let mut msg = db.message(&k).unwrap().unwrap();
        db.start_main(&mut msg).unwrap();
        (chat, k)
    }
    #[tokio::test]
    async fn task_sidebar_messages_keep_the_owning_topic_on_replay() {
        let root = tempfile::tempdir().unwrap();
        let h = open(root.path());
        let (chat, k) = setup(&h);
        let mut t = crate::Task::first(&k, "work", "test");
        t.origin_chat = Some(chat.clone());
        t.status = "paused".into();
        h.inner.store().unwrap().save(&t).unwrap();
        let reply = Input {
            input_id: crate::id(),
            task_id: Some(t.id.clone()),
            expected_revision: Some("1".into()),
            text: "追加".into(),
            kind: InputKind::Message,
            upload_ids: vec![],
            wait_id: None,
        };
        h.input_submit(reply.clone()).unwrap();
        h.input_submit(reply.clone()).unwrap();
        h.inner
            .store()
            .unwrap()
            .add(&Message::reply(&reply.input_id, "交付", vec![]))
            .unwrap();
        assert!(h.snapshot().unwrap().messages.is_empty());
        assert_eq!(h.topic_snapshot(&chat).unwrap().messages.len(), 3);
    }
    #[tokio::test]
    async fn memory_is_private_to_chat_except_shared_notes() {
        let root = tempfile::tempdir().unwrap();
        let h = open(root.path());
        let (chat, k) = setup(&h);
        h.register_personal_memory("owner".into(), Arc::new(|| true))
            .unwrap();
        let mut tools = vec![];
        let effects = Arc::new(Effects::default());
        assert!(super::super::memory::install(
            &Arc::downgrade(&h.inner),
            &k,
            &effects,
            &mut tools
        ));
        let write = tools.iter().find(|t| t.schema().name == "Write").unwrap();
        for (path, expected) in [
            ("memory/chats/main.md".into(), false),
            (format!("memory/chats/{chat}.md"), true),
            ("memory/MEMORY.md".into(), true),
        ] {
            let _ = write
                .execute(
                    "m",
                    json!({"file_path":path,"content":"abc"}),
                    tokio_util::sync::CancellationToken::new(),
                    Arc::new(|_| {}),
                )
                .await;
            let exists: bool = h
                .inner
                .store()
                .unwrap()
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM memory_file WHERE path=?)",
                    [&path],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(exists, expected, "{path}");
        }
    }
    #[tokio::test]
    async fn topic_edits_are_scoped_versioned_and_persistent() {
        let root = tempfile::tempdir().unwrap();
        let h = open(root.path());
        let weak = Arc::downgrade(&h.inner);
        let key = h.submit("开个话题").unwrap();
        let begin = |key: &str| {
            let db = h.inner.store().unwrap();
            let mut msg = db.message(key).unwrap().unwrap();
            db.start_main(&mut msg).unwrap();
            msg.turn_id.unwrap()
        };
        let turn = begin(&key);
        let main = |id, start, args: Value| {
            apply(&weak, &key, &turn, id, start, &args)
        };
        let t = main("create", true, json!({"name":"讨论"})).unwrap();
        let chat = t["chatId"].as_str().unwrap();
        assert!(main("create", true, json!({"name":"重复"})).is_err());
        assert!(main("rename", false, json!({"name":"不应生效"})).is_err());
        assert_eq!(h.chats().unwrap().len(), 2);
        let input = Input {
            input_id: crate::id(),
            text: "独立输入".into(),
            task_id: None,
            kind: InputKind::Message,
            expected_revision: None,
            upload_ids: vec![],
            wait_id: None,
        };
        let k = &input.input_id;
        h.topic_submit(chat, input.clone()).unwrap();
        assert!(matches!(
            h.input_submit(input.clone()),
            Err(InputError::Conflict)
        ));
        let other = begin(k);
        let update =
            |id, args: Value| apply(&weak, k, &other, id, false, &args);
        let folder = json!({"kind":"project","path":"sample"});
        update(
            "settings",
            json!({"name":"新主题","addWorkingFolders":[folder,folder]}),
        )
        .unwrap();
        assert!(update("missing",json!({"name":"不应生效","removeWorkingFolders":[{"kind":"project","path":"x"}]})).is_err());
        assert!(update("denied",json!({"addWorkingFolders":[{"kind":"device","deviceId":"other","path":"sample"}]})).is_err());
        let chat_config = h.chats().unwrap().pop().unwrap();
        assert_eq!(chat_config.working_folders, vec![folder]);
        assert_eq!(chat_config.name, "新主题");
        assert!(h.inner.store().unwrap().react(k, &key, Some("👍")).is_err());
        assert_eq!(h.topic_snapshot(chat).unwrap().messages.len(), 1);
        assert_eq!(h.snapshot().unwrap().messages.len(), 1);
        assert!(h.archive_topic(chat, 1, true).is_err());
        h.archive_topic(chat, 2, true).unwrap();
        assert!(update("late", json!({"name":"迟到"})).is_err());
        assert!(h.topic_submit(chat, input.clone()).is_ok());
        assert!(
            h.topic_submit(
                chat,
                Input {
                    input_id: crate::id(),
                    ..input
                }
            )
            .is_err()
        );
        assert!(h.archive_topic("main", 1, true).is_err());
        drop(h);
        let h = open(root.path());
        assert!(h.chats().unwrap()[1].archived);
        assert_eq!(h.snapshot().unwrap().messages[0].id, key);
        assert_eq!(
            h.topic_snapshot(chat).unwrap().messages[0].text,
            "独立输入"
        );
    }
}
