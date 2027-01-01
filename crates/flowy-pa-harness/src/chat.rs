use super::{
    Asset, AttemptRef, Input, InputError, InputKind, Outcome, UploadBinding, id,
};
use flowy_platform::{fs, persistence::ensure_no_symlink_components};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, collections::HashMap, path::Path};
use tokio_util::sync::CancellationToken;

pub(super) mod application;
pub(super) mod dialogue;
pub(super) mod memory;
mod presentation;
pub(super) mod reply;
pub(super) mod schedule;
mod task_attempts;
pub(super) mod task_meta;
pub(crate) mod topics;
pub(super) mod turn;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) control_revision: Option<u64>,
    pub reply_to: Option<String>,
    pub text: String,
    pub assets: Vec<Asset>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
    #[serde(default)]
    pub kind: InputKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upload_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upload_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upload_sha256: Vec<String>,
}

impl Message {
    pub(super) fn is_input(&self) -> bool {
        self.reply_to.is_none() && matches!(self.origin.as_str(), "" | "user")
    }

    pub(super) fn input(input: Input, uploads: &[UploadBinding]) -> Self {
        Self {
            id: input.input_id,
            turn_id: None,
            created_at: None,
            origin: "user".into(),
            control_revision: None,
            reply_to: None,
            text: input.text,
            assets: vec![],
            status: if input.task_id.is_some() {
                "linked"
            } else {
                "queued"
            }
            .into(),
            task_id: input.task_id,
            expected_revision: input.expected_revision,
            kind: input.kind,
            wait_id: input.wait_id,
            upload_ids: input.upload_ids,
            upload_names: uploads.iter().map(|u| u.name.clone()).collect(),
            upload_sha256: uploads.iter().map(|u| u.sha256.clone()).collect(),
        }
    }

    pub(super) fn reply(parent: &str, text: &str, assets: Vec<Asset>) -> Self {
        Self::publication(Some(parent), "main", text, assets)
    }

    fn publication(
        parent: Option<&str>,
        origin: &str,
        text: &str,
        assets: Vec<Asset>,
    ) -> Self {
        Self {
            id: id(),
            turn_id: None,
            reply_to: parent.map(str::to_owned),
            created_at: None,
            origin: origin.into(),
            control_revision: None,
            text: text.into(),
            assets,
            status: "sent".into(),
            task_id: None,
            expected_revision: None,
            kind: InputKind::Message,
            wait_id: None,
            upload_ids: vec![],
            upload_names: vec![],
            upload_sha256: vec![],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Waiting {
    pub wait_id: String,
    pub kind: String,
    pub prompt: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub source: String,
    pub title: String,
    #[serde(default)]
    pub depth: super::Depth,
    pub revision: u64,
    pub status: String,
    /// Revision taken by the work chat, not an assertion of provider consumption.
    pub received: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
    #[serde(default, skip_serializing)]
    pub(super) private_action: Option<super::grants::Pending>,
    #[serde(default, skip_serializing)]
    pub(super) location: Option<super::locations::Location>,
    #[serde(default, skip_serializing)]
    pub(super) project: Option<super::ProjectTarget>,
    #[serde(default, skip_serializing)]
    pub(super) plan: Option<(u64, serde_json::Value)>,
    #[serde(default, skip_serializing)]
    pub(super) children: Vec<crate::children::Session>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) chat_reply: Option<reply::ChatReply>,
    pub staged: Vec<Asset>,
    #[serde(default, skip_serializing)]
    pub(super) needs_selection: bool,
    // Unselected copies are private context for a correction, never a delivery or edit base.
    #[serde(default, skip_serializing)]
    pub(super) repair_sources: Vec<Asset>,
    // A restart or resume cannot substitute for the requested review pass.
    #[serde(default, skip_serializing)]
    pub(super) private_first_pass: bool,
    // Private evidence for an in-flight edit, never a published attachment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) revision_base: Option<Asset>,
    #[serde(default, skip_serializing)]
    pub(super) private_note: Option<task_meta::PrivateNote>,
    #[serde(default, skip_serializing)]
    pub(super) archived: bool,
    #[serde(default, skip_serializing)]
    pub(super) put_off: Option<task_meta::PutOff>,
    #[serde(default, skip_serializing)]
    pub(super) ended_at: Option<String>,
    #[serde(default, skip_serializing)]
    pub(super) updated_at: Option<String>,
    #[serde(default, skip_serializing)]
    pub(super) origin_chat: Option<String>,
    #[serde(default, skip_serializing)]
    pub(super) initial_title: Option<String>,
    #[serde(default, skip_serializing)]
    pub(super) title_version: u64,
    #[serde(default, skip_serializing)]
    pub(super) note_version: u64,
    #[serde(default, skip_serializing)]
    pub(super) archived_version: u64,
    #[serde(default, skip_serializing)]
    pub(super) put_off_version: u64,
    #[serde(default, skip_serializing)]
    pub(super) schedule: Option<schedule::TaskSchedule>,
    #[serde(default, skip_serializing)]
    pub(super) schedule_version: u64,
    #[serde(default, skip_serializing)]
    pub(super) scheduled_run: Option<schedule::ScheduledRun>,
    #[serde(default, skip_serializing)]
    pub(super) exact_model: Option<String>,
    #[serde(default, skip_serializing)]
    pub(crate) invocation: Option<String>,
    #[serde(default, skip_serializing)]
    pub(crate) skill_reads: Vec<(String, String)>,
    #[serde(default, skip_serializing)]
    pub(crate) system_wake: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub parent: String,
    pub brief: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upload_ids: Vec<String>,
}

impl Task {
    pub(super) fn is_application(&self) -> bool {
        self.source.starts_with("app/")
    }

    pub(super) fn first(parent: &str, title: &str, brief: &str) -> Self {
        Self {
            id: id(),
            source: parent.to_owned(),
            title: title.to_owned(),
            depth: super::Depth::default(),
            revision: 1,
            received: 0,
            waiting: None,
            private_action: None,
            location: None,
            project: None,
            plan: None,
            children: Vec::new(),
            pending_input: None,
            progress: None,
            review_attempt: 0,
            feedback: Vec::new(),
            requests: vec![Request {
                parent: parent.to_owned(),
                brief: brief.to_owned(),
                revision: Some(1),
                upload_ids: vec![],
            }],
            status: "queued".into(),
            report: None,
            chat_reply: None,
            staged: vec![],
            needs_selection: false,
            repair_sources: vec![],
            private_first_pass: false,
            revision_base: None,
            private_note: None,
            archived: false,
            put_off: None,
            ended_at: None,
            updated_at: None,
            origin_chat: (!parent.starts_with("app/"))
                .then(|| task_meta::MAIN_ORIGIN_CHAT.to_owned()),
            initial_title: None,
            title_version: 0,
            note_version: 0,
            archived_version: 0,
            put_off_version: 0,
            schedule: None,
            schedule_version: 0,
            scheduled_run: None,
            exact_model: None,
            invocation: None,
            skill_reads: Vec::new(),
            system_wake: false,
        }
    }

    pub(crate) fn exact_model(&self) -> Option<&str> {
        self.exact_model.as_deref()
    }
    pub(super) fn initial_title(&self) -> &str {
        self.initial_title.as_deref().unwrap_or(&self.title)
    }

    pub(super) fn active_put_off(&self) -> Option<&task_meta::PutOff> {
        if self.status != "waiting" {
            return None;
        }
        let wait = self.waiting.as_ref()?;
        self.put_off
            .as_ref()
            .filter(|po| po.wait_id == wait.wait_id)
    }

    pub(super) fn is_origin_here(&self) -> bool {
        let id = self
            .origin_chat
            .as_deref()
            .unwrap_or(task_meta::MAIN_ORIGIN_CHAT);
        id == task_meta::MAIN_ORIGIN_CHAT
            || uuid::Uuid::parse_str(id).is_ok_and(|u| u.get_version_num() == 7)
    }

    pub(super) fn amend(
        &mut self,
        parent: &str,
        brief: &str,
        upload_ids: Vec<String>,
    ) {
        if self.private_action.take().is_some() {
            self.waiting = None;
            self.status = "paused".into();
            if let Some(sched) = self.schedule.as_mut() {
                sched.awaiting_schedule = false;
            }
        }
        self.put_off = None;
        self.advance_revision();
        self.requests.push(Request {
            parent: parent.into(),
            brief: brief.into(),
            revision: Some(self.revision),
            upload_ids,
        });
        self.feedback.clear();
        self.progress = None;
        self.pending_input = None;
        self.report = None;
        if !matches!(self.status.as_str(), "stopped" | "paused" | "waiting") {
            self.status = "queued".into();
        }
    }
    pub(super) fn stop(&mut self, paused: bool) {
        self.status = if paused { "paused" } else { "stopped" }.into();
        self.pending_input = None;
        self.waiting = None;
        self.private_action = None;
        self.progress = None;
        self.put_off = None;
        self.scheduled_run = None;
        if !paused && self.schedule.take().is_some() {
            self.schedule_version = self.schedule_version.saturating_add(1);
        } else if paused
            && let Some(sched) = self.schedule.as_mut()
            && sched.awaiting_schedule
        {
            sched.awaiting_schedule = false;
            self.schedule_version = self.schedule_version.saturating_add(1);
        }
    }
    /// A review correction is another turn of the same run, not a new
    /// user instruction. Preserve the exact claim; never mint a new grant.
    pub(super) fn advance_review(&mut self) {
        let bound = self.scheduled_run().cloned();
        let mut sources = std::mem::take(&mut self.repair_sources);
        if self.needs_selection || self.staged.len() > 1 {
            sources.append(&mut self.staged);
        }
        sources.retain(|a| a.task == self.id && a.revision == self.revision);
        self.advance_revision();
        self.repair_sources = sources;
        self.private_first_pass = false;
        if let Some(mut run) = bound {
            run.revision = self.revision;
            self.scheduled_run = Some(run);
            if let Some(schedule) = &mut self.schedule {
                schedule.last_run_revision = Some(self.revision);
            }
        }
    }

    pub(super) fn advance_revision(&mut self) {
        self.system_wake = false;
        match self.staged.as_slice() {
            [copy]
                if !self.needs_selection
                    && (copy.task.as_str(), copy.revision)
                        == (self.id.as_str(), self.revision) =>
            {
                self.revision_base = Some(copy.clone());
            }
            [] => {}
            _ => self.revision_base = None,
        }
        if let Some(reply) = &mut self.chat_reply {
            reply.turn = None;
        }
        self.staged.clear();
        self.repair_sources.clear();
        self.needs_selection = false;
        self.scheduled_run = None;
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

impl Task {
    fn owns_publication(&self, message: &Message, asset: &Asset) -> bool {
        asset.task == self.id
            && (1..=self.revision).contains(&asset.revision)
            && message.task_id.as_ref().is_none_or(|id| id == &self.id)
            && match message.origin.as_str() {
                "work" => message.task_id.is_some(),
                "main" => message.task_id.is_none(),
                "report" => true,
                _ => false,
            }
            // User order is authoritative even if Main finished parsing
            // an older request late. Review-only revisions add no request.
            && self.requests.iter().rev()
                .find(|request| request.revision.is_none_or(|n| n<=asset.revision))
                .is_some_and(|request|message.reply_to.as_ref()==Some(&request.parent))
    }
}

impl Snapshot {
    /// A main-chat report can belong to a Work. A forwarded input only
    /// carries its own selected uploads, never the original delivery.
    pub fn published_assets<'a>(
        &'a self,
        message: &'a Message,
    ) -> impl Iterator<Item = &'a Asset> {
        message.assets.iter().filter(move |asset| {
            self.tasks
                .iter()
                .any(|task| task.owns_publication(message, asset))
                && self.messages.iter().any(|input| {
                    Some(&input.id) == message.reply_to.as_ref()
                        && input.reply_to.is_none()
                        && if message.origin == "work" {
                            input.task_id.is_none()
                                || input.task_id == message.task_id
                        } else {
                            input.task_id == message.task_id
                        }
                })
        })
    }
}

pub struct Store {
    pub(crate) watches: crate::wake::Book,
    db: Connection,
    private_changes: Cell<u64>,
    pub active: HashMap<String, CancellationToken>,
    pub(super) application_grants:
        HashMap<String, std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
    _lock: std::fs::File,
}

#[expect(
    clippy::disallowed_methods,
    reason = "This is the path gateway. SQLite receives an extended-length Windows path."
)]
fn open_database(
    path: &Path,
    flags: OpenFlags,
) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        flowy_platform::persistence::windows_extended_path(path),
        flags,
    )
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Store {
    pub(super) fn read_snapshot(root: &Path) -> Outcome<Snapshot> {
        match Self::read_only(root)? {
            Some(db) => db.snapshot(),
            None => Ok(Snapshot {
                messages: vec![],
                tasks: vec![],
            }),
        }
    }

    pub(super) fn read_only(root: &Path) -> Outcome<Option<Self>> {
        let db_path = root.join("chats.sqlite3");
        let lock_path = root.join("owner.lock");
        ensure_no_symlink_components(&db_path).map_err(err)?;
        ensure_no_symlink_components(&lock_path).map_err(err)?;
        if !fs::exists(&db_path).map_err(err)?
            && !fs::exists(&lock_path).map_err(err)?
        {
            return Ok(None);
        }
        let lock = fs::open_regular_reader(&lock_path).map_err(err)?;
        lock.try_lock().map_err(err)?;
        let db = open_database(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(err)?;
        Ok(Some(Self {
            db,
            private_changes: Cell::new(0),
            active: HashMap::new(),
            watches: Default::default(),
            application_grants: HashMap::new(),
            _lock: lock,
        }))
    }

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
        let db = open_database(&db_path, OpenFlags::default()).map_err(err)?;
        db.execute_batch("PRAGMA synchronous=FULL;
        BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS chat_message(id TEXT PRIMARY KEY,parent TEXT,body TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS parent_message ON chat_message(parent);
        CREATE TABLE IF NOT EXISTS task_chat(id TEXT PRIMARY KEY,source TEXT NOT NULL,body TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS source_task ON task_chat(source);
        CREATE UNIQUE INDEX IF NOT EXISTS notice_operation
          ON chat_message(json_extract(body,'$.notice_key'))
          WHERE json_extract(body,'$.origin')='notice';
        CREATE TABLE IF NOT EXISTS concierge_chat(id TEXT PRIMARY KEY,name TEXT NOT NULL,folders TEXT NOT NULL DEFAULT '[]',archived INTEGER NOT NULL DEFAULT 0,version INTEGER NOT NULL DEFAULT 1);
        INSERT OR IGNORE INTO concierge_chat(id,name) VALUES('main','主聊');
        CREATE TABLE IF NOT EXISTS topic_call(turn TEXT NOT NULL,call TEXT NOT NULL,PRIMARY KEY(turn,call)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS presentation_attempt(turn TEXT NOT NULL,call TEXT NOT NULL,message TEXT NOT NULL UNIQUE,PRIMARY KEY(turn,call)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS routine_activation(
          task TEXT NOT NULL, effect TEXT NOT NULL, message TEXT NOT NULL UNIQUE,
          PRIMARY KEY(task,effect)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS memory_file(
          owner TEXT NOT NULL, path TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL,
          PRIMARY KEY(owner,path)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS application_record(
          namespace TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
          PRIMARY KEY(namespace,key)) WITHOUT ROWID;
        CREATE UNIQUE INDEX IF NOT EXISTS application_operation
          ON task_chat(source) WHERE source GLOB 'app/*';
        UPDATE task_chat SET body=json_set(body,'$.status','interrupted')
        WHERE json_extract(body,'$.status') IN ('running','queued','pending_report');
        UPDATE chat_message SET body=json_set(body,'$.status','interrupted')
        WHERE parent IS NULL AND json_extract(body,'$.status') IN ('running','queued','pending_report');
        COMMIT;").map_err(err)?;
        Ok(Self {
            db,
            private_changes: Cell::new(0),
            active: HashMap::new(),
            watches: Default::default(),
            application_grants: HashMap::new(),
            _lock: lock,
        })
    }

    pub(super) fn message(&self, id: &str) -> Outcome<Option<Message>> {
        message_in(&self.db, id)
    }

    pub(super) fn has_task(&self, id: &str) -> Outcome<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM task_chat WHERE id=?)",
                [id],
                |row| row.get(0),
            )
            .map_err(err)
    }
    pub(super) fn add(&self, msg: &Message) -> Outcome<()> {
        insert(&self.db, msg)
    }
    #[cfg(test)]
    pub(super) fn accept(
        &mut self,
        msg: &Message,
        uploads: &[UploadBinding],
        task: Option<&Task>,
    ) -> Result<(), InputError> {
        self.accept_in(msg, uploads, task, "main")
    }
    pub(super) fn accept_in(
        &mut self,
        msg: &Message,
        uploads: &[UploadBinding],
        task: Option<&Task>,
        chat: &str,
    ) -> Result<(), InputError> {
        let mut body =
            serde_json::to_value(msg).map_err(|_| InputError::InvalidInput)?;
        if chat != "main" {
            body["topic"] = serde_json::json!(chat);
        }
        let prior = if msg.kind == InputKind::Message && msg.wait_id.is_some() {
            Some(
                self.task(msg.task_id.as_deref().ok_or(InputError::StaleWait)?)
                    .map_err(|_| InputError::Unconfirmed)?,
            )
        } else {
            None
        };
        let tx = self.db.transaction().map_err(|_| InputError::Unconfirmed)?;
        if let Some(t) = prior {
            let wait = t
                .waiting
                .as_ref()
                .filter(|w| {
                    w.kind == "information"
                        && Some(&w.wait_id) == msg.wait_id.as_ref()
                })
                .ok_or(InputError::StaleWait)?;
            dialogue::preserve_question(&tx, &t, wait)
                .map_err(|_| InputError::Unconfirmed)?;
        }
        if !uploads.is_empty() {
            let claimed: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_message AS m, json_each(m.body,'$.upload_ids') AS u
                 WHERE m.parent IS NULL AND u.value IN (SELECT value FROM json_each(?)))",
                [body["upload_ids"].to_string()], |r|r.get(0),
            ).map_err(|_| InputError::Unconfirmed)?;
            if claimed {
                return Err(InputError::InvalidInput);
            }
            // Only this private record retains the authorized excerpts. Message
            // deserialization deliberately ignores them on all public reads.
            body["private_uploads"] = serde_json::to_value(
                uploads.iter().map(|u| &u.text).collect::<Vec<_>>(),
            )
            .map_err(|_| InputError::InvalidInput)?;
        }
        tx.execute(
            "INSERT INTO chat_message(id,parent,body) VALUES(?,NULL,json_set(?,'$.created_at',strftime('%Y-%m-%dT%H:%M:%fZ','now')))",
            params![msg.id, body.to_string()],
        )
        .map_err(|_| InputError::Unconfirmed)?;
        if let Some(t) = task {
            persist(&tx, t).map_err(|_| InputError::Unconfirmed)?;
        }
        tx.commit().map_err(|_| InputError::Unconfirmed)
    }

    // Main can finish parsing an older input after a sidebar edit was
    // accepted. Keep each immutable revision but present inputs in user order.
    pub(super) fn order_requests(&self, task: &mut Task) -> Outcome<()> {
        let parents =
            task.requests.iter().map(|r| &r.parent).collect::<Vec<_>>();
        let mut stmt = self.db.prepare(
            "SELECT id,rowid FROM chat_message WHERE parent IS NULL AND id IN
                (SELECT value FROM json_each(?))").map_err(err)?;
        let order = stmt
            .query_map([serde_json::to_string(&parents).map_err(err)?], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(err)?
            .collect::<Result<HashMap<_, _>, _>>()
            .map_err(err)?;
        if parents.iter().any(|id| !order.contains_key(*id)) {
            return Err("missing task input".into());
        }
        task.requests.sort_by_key(|r| order[&r.parent]);
        Ok(())
    }

    pub(super) fn references(
        &self,
        task: &Task,
    ) -> Outcome<Vec<serde_json::Value>> {
        use serde_json::json;
        let mut data = Vec::new();
        let mut budget: usize = 64 * 1024;
        for req in task.requests.iter().filter(|r| !r.upload_ids.is_empty()) {
            let raw: String = self.db.query_row(
                "SELECT body FROM chat_message WHERE id=? AND parent IS NULL",
                [&req.parent], |r|r.get(0)).map_err(err)?;
            #[derive(Deserialize)]
            struct Material {
                upload_ids: Vec<String>,
                upload_names: Vec<String>,
                private_uploads: Vec<String>,
                task_id: Option<String>,
            }
            let source: Material = serde_json::from_str(&raw)
                .map_err(|_| "invalid upload record")?;
            if source.task_id.as_ref().is_some_and(|id| id != &task.id) {
                return Err("upload belongs to another task".into());
            }
            for id in &req.upload_ids {
                let i = source
                    .upload_ids
                    .iter()
                    .position(|u| u == id)
                    .ok_or("unbound upload")?;
                let name =
                    source.upload_names.get(i).ok_or("missing upload name")?;
                let text = source
                    .private_uploads
                    .get(i)
                    .ok_or("missing upload data")?;
                let item = if text.is_empty() || text.len() > budget {
                    json!({"upload_id":id,"name":name,"unread":true})
                } else {
                    budget -= text.len();
                    json!({"upload_id":id,"name":name,"text":text})
                };
                data.push(item);
            }
        }
        Ok(data)
    }

    pub(super) fn settle(&self, msg: &Message) -> Outcome<()> {
        self.db
            .execute(
                "UPDATE chat_message SET body=json_set(body,'$.status',?) WHERE id=?",
                params![msg.status, msg.id],
            )
            .map_err(err)?;
        Ok(())
    }

    pub(super) fn conversation_since(
        &self,
        source: &str,
    ) -> Outcome<Vec<Message>> {
        rows(&self.db,
            "SELECT body FROM chat_message WHERE rowid > (SELECT rowid FROM chat_message WHERE id=?1)
              AND json_extract(body,'$.topic') IS (SELECT json_extract(body,'$.topic') FROM chat_message WHERE id=?1)
             AND json_extract(body,'$.task_id') IS NULL
             AND json_extract(body,'$.origin') IS NOT 'notice'
             AND json_extract(body,'$.status') NOT IN ('queued','running') ORDER BY rowid",
            [source])
    }
    pub(super) fn queued_input(&self) -> Outcome<bool> {
        self.db.query_row("SELECT EXISTS(SELECT 1 FROM chat_message WHERE parent IS NULL
            AND json_extract(body,'$.task_id') IS NULL AND json_extract(body,'$.status')='queued')",[],|r|r.get(0)).map_err(err)
    }

    pub(super) fn tasks(&self) -> Outcome<Vec<Task>> {
        rows(
            &self.db,
            "SELECT body FROM task_chat WHERE source NOT GLOB 'app/*' ORDER BY rowid",
            [],
        )
    }

    pub(super) fn tasks_with_rowid(&self) -> Outcome<Vec<(i64, Task)>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT rowid, body FROM task_chat WHERE source NOT GLOB 'app/*' ORDER BY rowid",
            )
            .map_err(err)?;
        stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(err)?
        .map(|entry| {
            let (rowid, raw) = entry.map_err(err)?;
            let task: Task = serde_json::from_str(&raw).map_err(err)?;
            Ok((rowid, task))
        })
        .collect()
    }

    pub(super) fn is_main_owned(&self, task: &Task) -> Outcome<bool> {
        is_main_owned_in(&self.db, task)
    }

    pub(super) fn task_ended_at_ms(&self, task: &Task) -> Outcome<Option<i64>> {
        if let Some(ts) = task.ended_at.as_deref() {
            return Ok(task_meta::parse_iso8601_tz_ms(ts).ok());
        }
        let parents: Vec<&str> =
            task.requests.iter().map(|r| r.parent.as_str()).collect();
        let parents_json = serde_json::to_string(&parents).map_err(err)?;
        let ts: Option<String> = self
            .db
            .query_row(
                "SELECT max(json_extract(body,'$.created_at')) FROM chat_message
                 WHERE json_extract(body,'$.task_id')=?1
                    OR parent IN (SELECT value FROM json_each(?2))
                    OR id=?3",
                params![task.id, parents_json, task.source],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?
            .flatten();
        Ok(ts.and_then(|s| task_meta::parse_iso8601_tz_ms(&s).ok()))
    }

    /// Return the first 200 Unicode characters of a genuinely published
    /// delivery for this task. Never reads unreviewed `task.report` or staged drafts.
    pub(super) fn delivered_preview(
        &self,
        task: &Task,
    ) -> Outcome<Option<String>> {
        let parents: Vec<&str> =
            task.requests.iter().map(|r| r.parent.as_str()).collect();
        let parents_json = serde_json::to_string(&parents).map_err(err)?;
        let candidates: Vec<Message> = rows(
            &self.db,
            "SELECT body FROM chat_message
             WHERE (json_extract(body,'$.origin')='work'
                    AND json_extract(body,'$.task_id')=?1
                    AND json_extract(body,'$.turn_id') IS NOT NULL
                    AND json_extract(body,'$.wait_id') IS NULL)
                OR (json_extract(body,'$.origin')='report'
                    AND parent IN (SELECT value FROM json_each(?2)))
             ORDER BY rowid DESC",
            params![task.id, parents_json],
        )?;
        for msg in candidates {
            let genuine_chat = msg.origin == "work"
                && msg.task_id.as_deref() == Some(task.id.as_str())
                && msg.turn_id.is_some()
                && msg.wait_id.is_none()
                && !msg.text.trim().is_empty();
            let genuine_file = msg.origin == "report"
                && msg
                    .assets
                    .iter()
                    .any(|a| a.task == task.id && a.revision <= task.revision)
                && !msg.text.trim().is_empty();
            if genuine_chat || genuine_file {
                return Ok(Some(task_meta::truncate_chars(
                    &msg.text,
                    task_meta::DELIVERED_PREVIEW_CHARS,
                )));
            }
        }
        Ok(None)
    }

    pub(super) fn task(&self, key: &str) -> Outcome<Task> {
        one(&self.db, "SELECT body FROM task_chat WHERE id=?", [key])
    }
    pub(super) fn ready(&self) -> Outcome<Vec<String>> {
        let mut statement=self.db.prepare(
            "SELECT id FROM task_chat WHERE json_extract(body,'$.status')='queued'
             AND coalesce(json_extract(body,'$.archived'),0)=0
             ORDER BY json_extract(body,'$.queue_position'),rowid"
        ).map_err(err)?;
        statement
            .query_map([], |row| row.get(0))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)
    }
    pub(super) fn starts(&self, key: &str) -> Outcome<Vec<Task>> {
        rows(
            &self.db,
            "SELECT body FROM task_chat WHERE source=? AND source NOT GLOB 'app/*'",
            [key],
        )
    }

    pub(super) fn linked(&self, parent: &str) -> Outcome<Vec<Task>> {
        rows(
            &self.db,
            "SELECT body FROM task_chat WHERE source NOT GLOB 'app/*' AND (source=?1 OR EXISTS (
            SELECT 1 FROM json_each(task_chat.body,'$.requests') AS r
            WHERE json_extract(r.value,'$.parent')=?1)) ORDER BY rowid",
            [parent],
        )
    }
    pub(super) fn save(&self, task: &Task) -> Outcome<()> {
        persist(&self.db, task)?;
        if task.is_application() {
            self.private_changes.set(self.private_changes.get() + 1);
        }
        Ok(())
    }

    pub(super) fn deliver(
        &mut self,
        task: &Task,
        msg: &Message,
    ) -> Outcome<()> {
        self.publish(task, msg, None)
    }
    fn publish(
        &mut self,
        task: &Task,
        msg: &Message,
        work: Option<&Message>,
    ) -> Outcome<()> {
        let tx = self.db.transaction().map_err(err)?;
        persist(&tx, task)?;
        insert(&tx, msg)?;
        if let Some(copy) = work {
            insert(&tx, copy)?;
        }
        tx.commit().map_err(err)
    }
    pub(super) fn attempts(
        &self,
        owner: &str,
        input: &str,
    ) -> Outcome<Vec<AttemptRef>> {
        if input.contains('/') {
            let (id, _) = super::attempts::task_key(input)?;
            return rows(&self.db, "SELECT a.value FROM task_chat t, json_each(t.body,'$.attempts') AS a
                WHERE t.id=? AND json_extract(a.value,'$.owner')=? AND json_extract(a.value,'$.session')=? ORDER BY a.key", params![id,owner,input]);
        }
        rows(&self.db, "SELECT a.value FROM chat_message m, json_each(m.body,'$.attempts') AS a
            WHERE m.id=? AND m.parent IS NULL AND json_extract(a.value,'$.owner')=? ORDER BY a.key", params![input,owner])
    }

    pub(super) fn active_attempt<'a>(
        &self,
        input: &'a str,
    ) -> Outcome<&'a str> {
        if input.contains('/') {
            let (id, revision) = super::attempts::task_key(input)?;
            let task = self.task(id)?;
            let active = if input.starts_with("report/") {
                task.status == "pending_report"
            } else {
                task.status == "running"
                    && self.active.get(id).is_some_and(|t| !t.is_cancelled())
            };
            if task.id != id
                || task.revision != revision
                || task.received != revision
                || !active
            {
                return Err("inactive task".into());
            }
            Ok(id)
        } else {
            let current = self.message(input)?.ok_or("unknown input")?;
            if current.id != input
                || !current.is_input()
                || current.task_id.is_some()
                || (current.status != "running"
                    && !self.watches.running(input, None))
                || !crate::wake::valid_run(self, input)
            {
                return Err("inactive main input".into());
            }
            Ok(input)
        }
    }

    pub(super) fn record_attempt(
        &mut self,
        input: &str,
        attempt: &AttemptRef,
    ) -> Outcome<()> {
        let id = self.active_attempt(input)?;
        let statement = if input.contains('/') {
            "UPDATE task_chat SET body=json_insert(json_insert(body,'$.attempts',json('[]')),'$.attempts[#]',json(?)) WHERE id=?"
        } else {
            "UPDATE chat_message SET body=json_insert(json_insert(body,'$.attempts',json('[]')),'$.attempts[#]',json(?)) WHERE id=?"
        };
        if let Some(previous) = self
            .attempts(&attempt.owner, input)?
            .iter()
            .find(|a| a.turn_id == attempt.turn_id)
        {
            return if previous == attempt {
                Ok(())
            } else {
                Err("conflicting attempt".into())
            };
        }
        self.db
            .execute(
                statement,
                params![serde_json::to_string(attempt).map_err(err)?, id],
            )
            .map_err(err)?;
        self.private_changes.set(self.private_changes.get() + 1);
        Ok(())
    }

    pub(super) fn change_count(&self) -> u64 {
        self.db.total_changes() - self.private_changes.get()
    }

    pub(super) fn snapshot(&self) -> Outcome<Snapshot> {
        self.snapshot_for("main")
    }
    pub(super) fn snapshot_for(&self, chat: &str) -> Outcome<Snapshot> {
        let mut messages: Vec<Message> = rows(
            &self.db,
            "SELECT body FROM chat_message WHERE COALESCE(json_extract(body,'$.topic'),'main')=? ORDER BY rowid",
            [chat],
        )?;
        for msg in &mut messages {
            if msg.origin.is_empty() {
                msg.origin = if msg.reply_to.is_none() {
                    "user"
                } else if msg.assets.is_empty() {
                    "main"
                } else {
                    "report"
                }
                .into();
            }
        }
        Ok(Snapshot {
            messages,
            tasks: self
                .tasks()?
                .into_iter()
                .filter(|t| t.origin_chat.as_deref().unwrap_or("main") == chat)
                .collect(),
        })
    }
    pub(super) fn history(&self, source: &str) -> Outcome<Vec<Message>> {
        let mut messages: Vec<Message> = rows(
            &self.db,
            "SELECT body FROM chat_message WHERE rowid < (SELECT rowid FROM chat_message WHERE id=?1)
              AND json_extract(body,'$.topic') IS (SELECT json_extract(body,'$.topic') FROM chat_message WHERE id=?1)
             AND json_extract(body,'$.origin') IS NOT 'notice'
             AND json_extract(body,'$.task_id') IS NULL ORDER BY rowid DESC LIMIT 24",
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

fn message_in(db: &Connection, id: &str) -> Outcome<Option<Message>> {
    let raw = db
        .query_row("SELECT body FROM chat_message WHERE id=?", [id], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(err)?;
    raw.map(|s| serde_json::from_str(&s).map_err(err))
        .transpose()
}

fn is_main_owned_in(db: &Connection, task: &Task) -> Outcome<bool> {
    if task.is_application()
        || task
            .origin_chat
            .as_deref()
            .is_some_and(|origin| origin.starts_with("app/"))
    {
        return Ok(false);
    }
    if let Some(source) = message_in(db, &task.source)?
        && (!source.is_input() || source.task_id.is_some())
    {
        return Ok(false);
    }
    Ok(true)
}

fn insert(db: &Connection, m: &Message) -> Outcome<()> {
    db.execute(
        "INSERT INTO chat_message VALUES(?1,?2,json_set(?3,'$.created_at',strftime('%Y-%m-%dT%H:%M:%fZ','now'),
          '$.topic',(SELECT json_extract(body,'$.topic') FROM chat_message WHERE id=?2)))",
        params![m.id, m.reply_to, serde_json::to_string(m).map_err(err)?],
    )
    .map_err(err)?;
    Ok(())
}
fn persist(db: &Connection, t: &Task) -> Outcome<()> {
    let existing: Option<Task> = db
        .query_row("SELECT body FROM task_chat WHERE id=?", [&t.id], |r| {
            r.get::<_, String>(0)
        })
        .optional()
        .map_err(err)?
        .map(|raw| serde_json::from_str(&raw).map_err(err))
        .transpose()?;

    let mut title = t.title.clone();
    let mut initial_title = t.initial_title.clone();
    let mut title_version = t.title_version;
    let mut private_note = t.private_note.clone();
    let mut note_version = t.note_version;
    let archived = t.archived;
    let archived_version = t.archived_version;
    let mut put_off = t.put_off.clone();
    let mut put_off_version = t.put_off_version;
    let mut schedule = t.schedule.clone();
    let mut schedule_version = t.schedule_version;
    let mut scheduled_run = t.scheduled_run.clone();
    let mut origin_chat = t.origin_chat.clone();
    let mut ended_at = t.ended_at.clone();
    if existing
        .as_ref()
        .is_some_and(|old| old.invocation != t.invocation)
    {
        return Err("task skill is immutable".into());
    }
    let exact_model = if let Some(prev) = &existing {
        if t.exact_model != prev.exact_model {
            return Err("task model binding is immutable".into());
        }
        prev.exact_model.clone()
    } else {
        if t.exact_model
            .as_deref()
            .is_some_and(|id| !super::grants::valid_exact_model_id(id))
        {
            return Err("invalid exact model id".into());
        }
        t.exact_model.clone()
    };

    if let Some(prev) = &existing {
        // Reject stale saves from before an archive transition so late Work,
        // Report, or approval callbacks cannot resurrect or overwrite the task.
        if archived_version < prev.archived_version {
            return Err("task superseded by archive state".into());
        }
        // Preserve newer concurrent Main metadata edits against stale saves.
        if title_version < prev.title_version {
            title = prev.title.clone();
            initial_title = prev.initial_title.clone();
            title_version = prev.title_version;
        } else if let Some(initial) = &prev.initial_title {
            initial_title = Some(initial.clone());
        } else if initial_title.is_none() && title != prev.title {
            initial_title = Some(prev.title.clone());
        }
        if note_version < prev.note_version {
            private_note = prev.private_note.clone();
            note_version = prev.note_version;
        }
        if put_off_version < prev.put_off_version {
            put_off = prev.put_off.clone();
            put_off_version = prev.put_off_version;
        }
        if schedule_version < prev.schedule_version {
            schedule = prev.schedule.clone();
            schedule_version = prev.schedule_version;
        }
        if scheduled_run.is_none()
            && let Some(run) = prev.scheduled_run()
            && run.revision == t.revision
        {
            scheduled_run = Some(run.clone());
        }
        if origin_chat.is_none() {
            origin_chat = prev.origin_chat.clone();
        }
        if task_meta::is_ended_status(&t.status) {
            if ended_at.is_none() {
                ended_at = prev.ended_at.clone();
            }
        } else {
            ended_at = None;
        }
    } else if !task_meta::is_ended_status(&t.status) {
        ended_at = None;
    }

    if archived
        && matches!(
            t.status.as_str(),
            "queued" | "running" | "pending_report" | "waiting"
        )
    {
        return Err("cannot activate archived task".into());
    }

    let prev_schedule_version =
        existing.as_ref().map_or(0, |prev| prev.schedule_version);
    if archived || t.status == "stopped" {
        let adding_schedule = t.schedule.is_some()
            && (existing.is_none()
                || t.schedule_version > prev_schedule_version
                || (t.schedule_version == prev_schedule_version
                    && existing
                        .as_ref()
                        .is_some_and(|prev| prev.schedule.is_none())));
        if adding_schedule {
            return Err("cannot schedule a stopped or archived task".into());
        }
        if schedule.is_some() {
            schedule = None;
            schedule_version = schedule_version.saturating_add(1);
        }
    }
    if archived
        || t.status == "stopped"
        || scheduled_run
            .as_ref()
            .is_some_and(|run| !run.matches_revision(t.revision))
    {
        scheduled_run = None;
    }
    if t.status != "paused"
        && let Some(sched) = schedule.as_mut()
    {
        sched.awaiting_schedule = false;
    }

    // Bind putOff strictly to the active wait_id; any other status or new wait clears it.
    if t.status != "waiting"
        || t.waiting.as_ref().map(|w| w.wait_id.as_str())
            != put_off.as_ref().map(|p| p.wait_id.as_str())
    {
        put_off = None;
    }

    let now_iso = task_meta::now_rfc3339_utc()?;
    if task_meta::is_ended_status(&t.status) && ended_at.is_none() {
        ended_at = Some(now_iso.clone());
    }

    let mut body = serde_json::to_value(t).map_err(err)?;
    body["title"] = serde_json::Value::String(title);
    if let Some(initial) = &initial_title {
        body["initial_title"] = serde_json::Value::String(initial.clone());
    }
    if let Some(op) = &t.private_action {
        body["private_action"] = serde_json::to_value(op).map_err(err)?;
    }
    if !t.children.is_empty() {
        body["children"] = serde_json::to_value(&t.children).map_err(err)?;
    }
    if t.private_first_pass {
        body["private_first_pass"] = serde_json::Value::Bool(true);
    }
    if !t.repair_sources.is_empty() {
        body["repair_sources"] =
            serde_json::to_value(&t.repair_sources).map_err(err)?;
    }
    if t.needs_selection {
        body["needs_selection"] = serde_json::Value::Bool(true);
    }
    if let Some(plan) = &t.plan
        && plan.0 == t.revision
    {
        body["plan"] = serde_json::to_value(plan).map_err(err)?;
    }
    if let Some(project) = &t.project {
        body["project"] = serde_json::to_value(project).map_err(err)?;
    }
    if let Some(source) = &t.location {
        body["location"] = serde_json::to_value(source).map_err(err)?;
    }
    if let Some(note) = &private_note {
        body["private_note"] = serde_json::to_value(note).map_err(err)?;
    }
    if archived {
        body["archived"] = serde_json::Value::Bool(true);
    }
    if let Some(po) = &put_off {
        body["put_off"] = serde_json::to_value(po).map_err(err)?;
    }
    if let Some(sched) = &schedule {
        body["schedule"] = serde_json::to_value(sched).map_err(err)?;
    }
    if let Some(run) = &scheduled_run {
        body["scheduled_run"] = serde_json::to_value(run).map_err(err)?;
    }
    if let Some(name) = &t.invocation {
        body["invocation"] = serde_json::json!(name);
    }
    if !t.skill_reads.is_empty() {
        body["skill_reads"] = serde_json::json!(t.skill_reads);
    }
    if t.system_wake {
        body["system_wake"] = serde_json::json!(true);
    }
    if let Some(model) = &exact_model {
        body["exact_model"] = serde_json::Value::String(model.clone());
    }
    if let Some(ts) = &ended_at {
        body["ended_at"] = serde_json::Value::String(ts.clone());
    }
    body["updated_at"] = serde_json::Value::String(now_iso);
    if let Some(origin) = &origin_chat {
        body["origin_chat"] = serde_json::Value::String(origin.clone());
    }
    if title_version > 0 {
        body["title_version"] = serde_json::Value::from(title_version);
    }
    if note_version > 0 {
        body["note_version"] = serde_json::Value::from(note_version);
    }
    if archived_version > 0 {
        body["archived_version"] = serde_json::Value::from(archived_version);
    }
    if put_off_version > 0 {
        body["put_off_version"] = serde_json::Value::from(put_off_version);
    }
    if schedule_version > 0 {
        body["schedule_version"] = serde_json::Value::from(schedule_version);
    }
    if t.status == "queued" {
        // A revision to a queued task keeps its place. Resuming older work
        // joins the tail, independent of the task's original creation order.
        let position:i64=db.query_row(
            "SELECT coalesce(
                (SELECT json_extract(body,'$.queue_position') FROM task_chat WHERE id=?),
                (SELECT coalesce(max(json_extract(body,'$.queue_position')),0)+1 FROM task_chat)
            )",[&t.id],|r|r.get(0)).map_err(err)?;
        body["queue_position"] = position.into();
    }
    db.execute("INSERT INTO task_chat VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET body=
        CASE WHEN json_type(task_chat.body,'$.attempts')='array'
        THEN json_set(excluded.body,'$.attempts',json_extract(task_chat.body,'$.attempts'))
        ELSE excluded.body END",params![t.id,t.source,body.to_string()]).map_err(err)?;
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

#[cfg(test)]
mod topic_isolation {
    use super::*;
    #[test]
    fn topic_history_and_later_reports_follow_only_the_original_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(dir.path()).unwrap();
        for (key, scope) in [
            ("a", None),
            ("b", Some("topic-1")),
            ("c", None),
            ("d", Some("topic-1")),
        ] {
            let m = Message::input(
                Input {
                    input_id: key.into(),
                    task_id: None,
                    expected_revision: None,
                    kind: InputKind::Message,
                    text: key.into(),
                    upload_ids: vec![],
                    wait_id: None,
                },
                &[],
            );
            db.add(&m).unwrap();
            db.db.execute("UPDATE chat_message SET body=json_set(body,'$.topic',?,'$.status','done') WHERE id=?",params![scope,key]).unwrap();
            db.add(&Message::reply(key, key, vec![])).unwrap();
        }
        let text = |ms: Vec<Message>| {
            ms.into_iter().map(|m| m.text).collect::<String>()
        };
        assert_eq!(text(db.history("c").unwrap()), "aa");
        assert_eq!(text(db.history("d").unwrap()), "bb");
        assert_eq!(text(db.conversation_since("b").unwrap()), "bdd");
        assert_eq!(text(db.snapshot().unwrap().messages), "aacc");
    }
}
