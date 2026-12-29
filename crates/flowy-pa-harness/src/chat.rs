use super::{Asset, Outcome, id};
use flowy_platform::{fs, persistence::ensure_no_symlink_components};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub reply_to: Option<String>,
    pub text: String,
    pub assets: Vec<Asset>,
    pub status: String,
}

impl Message {
    pub(super) fn input(key: &str, text: &str) -> Self {
        Self {
            id: key.to_owned(),
            reply_to: None,
            text: text.to_owned(),
            assets: vec![],
            status: "queued".into(),
        }
    }

    pub(super) fn reply(parent: &str, text: &str, assets: Vec<Asset>) -> Self {
        Self {
            id: id(),
            reply_to: Some(parent.into()),
            text: text.into(),
            assets,
            status: "sent".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub source: String,
    pub title: String,
    pub revision: u64,
    pub status: String,
    /// Revision taken by the work chat, not an assertion of provider consumption.
    pub received: u64,
    #[serde(default)]
    pub pending_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    // Re-sending an existing result must not change its document revision.
    #[serde(default)]
    pub(super) review_attempt: u64,
    pub feedback: Vec<String>,
    pub requests: Vec<Request>,
    pub report: Option<String>,
    pub staged: Vec<Asset>,
    // Private evidence for an in-flight edit, never a published attachment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) revision_base: Option<Asset>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub parent: String,
    pub brief: String,
}

impl Task {
    pub(super) fn first(parent: &str, title: &str, brief: &str) -> Self {
        Self {
            id: id(),
            source: parent.to_owned(),
            title: title.to_owned(),
            revision: 1,
            received: 0,
            pending_input: None,
            progress: None,
            review_attempt: 0,
            feedback: Vec::new(),
            requests: vec![Request {
                parent: parent.to_owned(),
                brief: brief.to_owned(),
            }],
            status: "queued".into(),
            report: None,
            staged: vec![],
            revision_base: None,
        }
    }
    pub(super) fn advance_revision(&mut self) {
        match self.staged.as_slice() {
            [copy]
                if (copy.task.as_str(), copy.revision)
                    == (self.id.as_str(), self.revision) =>
            {
                self.revision_base = Some(copy.clone());
            }
            [] => {}
            _ => self.revision_base = None,
        }
        self.staged.clear();
        self.revision += 1;
    }

    pub(super) fn target(&self) -> &str {
        self.requests.last().map_or(&self.source, |r| &r.parent)
    }
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub messages: Vec<Message>,
    pub tasks: Vec<Task>,
}

pub struct Store {
    db: Connection,
    pub active: HashMap<String, CancellationToken>,
    _lock: std::fs::File,
}

#[expect(
    clippy::disallowed_methods,
    reason = "This is the path gateway. SQLite receives an extended-length Windows path."
)]
fn open_database(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open(flowy_platform::persistence::windows_extended_path(path))
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Store {
    pub(super) fn open(root: &Path) -> Outcome<Self> {
        let db_path = root.join("chats.sqlite3");
        let lock_path = root.join("owner.lock");
        ensure_no_symlink_components(&db_path).map_err(err)?;
        ensure_no_symlink_components(&lock_path).map_err(err)?;
        fs::create_dir_all_private(root).map_err(err)?;
        let lock = fs::open_with(
            &lock_path,
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
        )
        .map_err(err)?;
        lock.try_lock().map_err(err)?;
        let db = open_database(&db_path).map_err(err)?;
        db.execute_batch("PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS chat_message(id TEXT PRIMARY KEY,parent TEXT,body TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS parent_message ON chat_message(parent);
        CREATE TABLE IF NOT EXISTS task_chat(id TEXT PRIMARY KEY,source TEXT NOT NULL,body TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS source_task ON task_chat(source);
        BEGIN IMMEDIATE;
        UPDATE task_chat SET body=json_set(body,'$.status','interrupted')
        WHERE json_extract(body,'$.status') IN ('running','queued','pending_report');
        UPDATE chat_message SET body=json_set(body,'$.status','interrupted')
        WHERE parent IS NULL AND json_extract(body,'$.status') IN ('running','queued','pending_report');
        COMMIT;").map_err(err)?;
        Ok(Self {
            db,
            active: HashMap::new(),
            _lock: lock,
        })
    }

    pub(super) fn accepted(&self, id: &str, text: &str) -> Outcome<bool> {
        let matches = self.db.query_row(
            "SELECT parent IS NULL AND json_extract(body,'$.text')=?1 FROM chat_message WHERE id=?2
             UNION ALL SELECT 0 FROM task_chat WHERE id=?2 ORDER BY 1 LIMIT 1",
            params![text, id], |row| row.get::<_, bool>(0),
        ).optional().map_err(err)?;
        match matches {
            Some(false) => Err("message id already in use".into()),
            _ => Ok(matches.is_some()),
        }
    }
    pub(super) fn add(&self, msg: &Message) -> Outcome<()> {
        insert(&self.db, msg)
    }
    pub(super) fn settle(&self, msg: &Message) -> Outcome<()> {
        self.db
            .execute(
                "UPDATE chat_message SET body=? WHERE id=?",
                params![serde_json::to_string(msg).map_err(err)?, msg.id],
            )
            .map_err(err)?;
        Ok(())
    }

    pub(super) fn conversation_since(
        &self,
        source: &str,
    ) -> Outcome<Vec<Message>> {
        rows(&self.db,
            "SELECT body FROM chat_message WHERE rowid > (SELECT rowid FROM chat_message WHERE id=?)
             AND json_extract(body,'$.status') NOT IN ('queued','running') ORDER BY rowid",
            [source])
    }
    pub(super) fn queued_input(&self) -> Outcome<bool> {
        self.db.query_row("SELECT coalesce((SELECT json_extract(body,'$.status') FROM chat_message WHERE parent IS NULL ORDER BY rowid DESC LIMIT 1),'')='queued'",[],|r|r.get(0)).map_err(err)
    }

    pub(super) fn tasks(&self) -> Outcome<Vec<Task>> {
        rows(&self.db, "SELECT body FROM task_chat ORDER BY rowid", [])
    }
    pub(super) fn task(&self, key: &str) -> Outcome<Task> {
        one(&self.db, "SELECT body FROM task_chat WHERE id=?", [key])
    }
    pub(super) fn starts(&self, key: &str) -> Outcome<Vec<Task>> {
        rows(&self.db, "SELECT body FROM task_chat WHERE source=?", [key])
    }
    pub(super) fn save(&self, task: &Task) -> Outcome<()> {
        persist(&self.db, task)
    }

    pub(super) fn deliver(
        &mut self,
        task: &Task,
        msg: &Message,
    ) -> Outcome<()> {
        let tx = self.db.transaction().map_err(err)?;
        persist(&tx, task)?;
        insert(&tx, msg)?;
        tx.commit().map_err(err)
    }
    pub(super) fn change_count(&self) -> u64 {
        self.db.total_changes()
    }

    pub(super) fn snapshot(&self) -> Outcome<Snapshot> {
        Ok(Snapshot {
            messages: rows(
                &self.db,
                "SELECT body FROM chat_message ORDER BY rowid",
                [],
            )?,
            tasks: self.tasks()?,
        })
    }
    pub(super) fn history(&self, source: &str) -> Outcome<Vec<Message>> {
        let mut messages: Vec<Message> = rows(
            &self.db,
            "SELECT body FROM chat_message WHERE rowid < (SELECT rowid FROM chat_message WHERE id=?) ORDER BY rowid DESC LIMIT 24",
            [source],
        )?;
        messages.reverse();
        Ok(messages)
    }
    pub(super) fn delivered(&self, task: &Task) -> Outcome<Option<Asset>> {
        for request in task.requests.iter().rev() {
            let replies: Vec<Message> = rows(
                &self.db,
                "SELECT body FROM chat_message WHERE parent=? ORDER BY rowid DESC",
                [&request.parent],
            )?;
            if let Some(asset) = replies
                .into_iter()
                .flat_map(|m| m.assets)
                .filter(|asset| asset.task == task.id)
                .find(|asset| asset.revision <= task.revision)
            {
                return Ok(Some(asset));
            }
        }
        Ok(None)
    }

    pub(super) fn asset(&self, source: &str, key: &str) -> Outcome<Asset> {
        let messages: Vec<Message> = rows(
            &self.db,
            "SELECT body FROM chat_message WHERE parent=?",
            [source],
        )?;
        messages
            .into_iter()
            .flat_map(|m| m.assets)
            .find(|a| a.id == key)
            .ok_or_else(|| "no such delivered file for this request".into())
    }
}

fn insert(db: &Connection, m: &Message) -> Outcome<()> {
    db.execute(
        "INSERT INTO chat_message VALUES(?,?,?)",
        params![m.id, m.reply_to, serde_json::to_string(m).map_err(err)?],
    )
    .map_err(err)?;
    Ok(())
}
fn persist(db: &Connection, t: &Task) -> Outcome<()> {
    db.execute("INSERT INTO task_chat VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET body=excluded.body",params![t.id,t.source,serde_json::to_string(t).map_err(err)?]).map_err(err)?;
    Ok(())
}
fn rows<T: serde::de::DeserializeOwned>(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Outcome<Vec<T>> {
    let mut stmt = db.prepare(sql).map_err(err)?;
    stmt.query_map(args, |row| row.get::<_, String>(0))
        .map_err(err)?
        .map(|r| serde_json::from_str(&r.map_err(err)?).map_err(err))
        .collect()
}
fn one(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Outcome<Task> {
    let raw: String = db.query_row(sql, args, |r| r.get(0)).map_err(err)?;
    serde_json::from_str(&raw).map_err(err)
}
