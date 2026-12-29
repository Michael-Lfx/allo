//! Domain transactions use the workspace owner and its existing SQLite lock.
use super::{Message, Store, Task, err};
use crate::{Harness, Inner, Outcome, live};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::{Arc, Weak};

fn valid(key: &str) -> Outcome<()> {
    if key.trim().is_empty() || key.contains('\0') {
        return Err("missing or invalid record key".into());
    }
    Ok(())
}

impl Store {
    fn notice(&self, key: &str) -> Outcome<Option<Message>> {
        let raw: Option<String> = self.db.query_row(
            "SELECT body FROM chat_message WHERE json_extract(body,'$.origin')='notice'
               AND json_extract(body,'$.notice_key')=?",
            [key], |r| r.get(0)
        ).optional().map_err(err)?;
        raw.map(|s| serde_json::from_str(&s).map_err(err))
            .transpose()
    }
}

impl Harness {
    /// Probe one closed application namespace without opening a writable
    /// workspace, migrating a database or recovering any earlier sessions.
    pub fn has_app_records(
        root: &std::path::Path,
        owner: &str,
        namespace: &str,
        prefix: &str,
    ) -> Outcome<bool> {
        valid(prefix)?;
        Self::read_closed_app(root, owner, namespace, |app| {
            Ok(!app.list(prefix, None, 1)?.is_empty())
        })
        .map(Option::unwrap_or_default)
    }

    /// Inspect the application's own records with the workspace lock held.
    /// SQLite is opened read-only. No schema changes, jobs, or recovery.
    pub fn read_closed_app<T>(
        root: &std::path::Path,
        owner: &str,
        namespace: &str,
        query: impl FnOnce(&AppTx<'_>) -> Outcome<T>,
    ) -> Outcome<Option<T>> {
        valid(namespace)?;
        let Some(store) = Store::read_only(&crate::workspace(root, owner)?)?
        else {
            return Ok(None);
        };
        let installed:bool=store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='application_record')",
            [],|r|r.get(0)
        ).map_err(err)?;
        if !installed {
            return Ok(None);
        }
        let app = AppTx {
            db: &store.db,
            namespace,
        };
        query(&app).map(Some)
    }

    /// A caller owns its operation key. No user input or inference is created.
    pub fn publish_notice(&self, key: &str, text: &str) -> Outcome<String> {
        valid(key)?;
        if text.trim().is_empty() || text.contains('\0') {
            return Err("invalid notice".into());
        }
        let store = self.inner.store()?;
        if let Some(old) = store.notice(key)? {
            return if old.text == text {
                Ok(old.id)
            } else {
                Err("notice operation already published different text".into())
            };
        }
        let msg = Message::publication(None, "notice", text, vec![]);
        // Keep the private operation key out of the public message projection.
        store.db.execute(
            "INSERT INTO chat_message(id,parent,body) VALUES(?,NULL,
                json_set(?,'$.notice_key',?,'$.created_at',strftime('%Y-%m-%dT%H:%M:%fZ','now')))",
            params![msg.id,serde_json::to_string(&msg).map_err(err)?,key]
        ).map_err(err)?;
        Ok(msg.id)
    }

    pub fn notice_get(&self, key: &str) -> Outcome<Option<Message>> {
        valid(key)?;
        self.inner.store()?.notice(key)
    }

    /// Only the trusted host binds a namespace. The application receives AppTx.
    pub fn app_store(&self, namespace: &str) -> Outcome<AppStore> {
        valid(namespace)?;
        Ok(AppStore {
            inner: Arc::downgrade(&self.inner),
            namespace: namespace.to_owned(),
        })
    }
}

#[derive(Clone)]
pub struct AppStore {
    inner: Weak<Inner>,
    namespace: String,
}

impl AppStore {
    /// The callback is synchronous and limited to local records. Do not call
    /// back into the workspace, start a model or deliver a notice while locked.
    pub fn transaction<T>(
        &self,
        op: impl FnOnce(&AppTx<'_>) -> Outcome<T>,
    ) -> Outcome<T> {
        let inner = live(&self.inner)?;
        let mut store = inner.store()?;
        let before = store.db.total_changes();
        let result = (|| {
            let tx = store.db.transaction().map_err(err)?;
            let result = op(&AppTx {
                db: &tx,
                namespace: &self.namespace,
            })?;
            if inner.cancel.is_cancelled() {
                return Err("workspace closed".into());
            }
            tx.commit().map_err(err)?;
            Ok(result)
        })();
        // SQLite total_changes counts rows even when their transaction rolls back.
        store.private_changes.set(
            store.private_changes.get() + (store.db.total_changes() - before),
        );
        result
    }
}

/// Built by the trusted workspace binding, never deserialized from an IPC request.
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct AppWorkRequest {
    pub operation: String,
    pub owner: String,
    pub generation: String,
    pub instruction: String,
    pub input: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppWorkState {
    Pending,
    Failed,
    Complete(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct AppWork {
    pub task_id: String,
    pub revision: u64,
    pub state: AppWorkState,
}

impl AppWork {
    fn from_task(task: Task) -> Self {
        let state = match (task.status.as_str(), task.report) {
            ("done", Some(body)) => AppWorkState::Complete(body),
            ("failed", _) => AppWorkState::Failed,
            _ => AppWorkState::Pending,
        };
        Self {
            task_id: task.id,
            revision: task.revision,
            state,
        }
    }
}

impl AppStore {
    fn source(&self, request: &AppWorkRequest) -> Outcome<String> {
        valid(&request.operation)?;
        // User sources are UUIDs. A tuple preserves namespace boundaries even
        // when an operation contains slashes, and excludes the paying account.
        let key = serde_json::to_string(&(&self.namespace, &request.operation))
            .map_err(err)?;
        Ok(format!("app/{key}"))
    }

    fn find(
        store: &Store,
        source: &str,
        request: &AppWorkRequest,
    ) -> Outcome<Option<AppWork>> {
        let raw:Option<String>=store.db.query_row(
            "SELECT body FROM task_chat WHERE source=? AND source GLOB 'app/*'",
            [source], |row|row.get(0)
        ).optional().map_err(err)?;
        let Some(raw) = raw else { return Ok(None) };
        let task: Task = serde_json::from_str(&raw).map_err(err)?;
        if task.source != source || task.application_request()? != *request {
            return Err("conflicting application operation".into());
        }
        Ok(Some(AppWork::from_task(task)))
    }

    /// A read never fills an absent reservation or restarts interrupted work.
    pub fn lookup_work(
        &self,
        request: &AppWorkRequest,
    ) -> Outcome<Option<AppWork>> {
        let inner = live(&self.inner)?;
        let store = inner.store()?;
        Self::find(&store, &self.source(request)?, request)
    }

    pub fn start_work(&self, request: &AppWorkRequest) -> Outcome<AppWork> {
        let inner = live(&self.inner)?;
        let mut store = inner.store()?;
        let source = self.source(request)?;
        if let Some(found) = Self::find(&store, &source, request)? {
            return Ok(found);
        }
        for field in [
            &request.owner,
            &request.generation,
            &request.input,
            &request.instruction,
        ] {
            valid(field)?;
        }
        if inner.resolve_work.get().is_none() || inner.cancel.is_cancelled() {
            return Err("application work unavailable".into());
        }
        let brief = serde_json::to_string(request).map_err(err)?;
        let task = Task::first(&source, &self.namespace, &brief);
        store.save(&task)?;
        crate::concierge::launch(&inner, &mut store);
        Ok(AppWork::from_task(task))
    }
}

impl Task {
    pub(crate) fn application_request(&self) -> Outcome<AppWorkRequest> {
        let [request] = self.requests.as_slice() else {
            return Err("invalid application task".into());
        };
        if !self.is_application()
            || request.parent != self.source
            || self.revision != 1
        {
            return Err("invalid application task".into());
        }
        serde_json::from_str(&request.brief).map_err(err)
    }
}

pub struct AppTx<'a> {
    db: &'a Connection,
    namespace: &'a str,
}

impl AppTx<'_> {
    pub fn get(&self, key: &str) -> Outcome<Option<String>> {
        valid(key)?;
        self.db.query_row(
            "SELECT value FROM application_record WHERE namespace=? AND key=?",
            [self.namespace, key], |row| row.get(0)
        ).optional().map_err(err)
    }

    pub fn put(&self, key: &str, value: &str) -> Outcome<()> {
        valid(key)?;
        self.db.execute(
            "INSERT INTO application_record(namespace,key,value) VALUES(?,?,?)
             ON CONFLICT(namespace,key) DO UPDATE SET value=excluded.value",
             [self.namespace,key,value]
        ).map_err(err)?;
        Ok(())
    }

    /// Descending lexical order, with a literal prefix and an exclusive cursor.
    pub fn list(
        &self,
        prefix: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Outcome<Vec<(String, String)>> {
        if prefix.contains('\0') || !(1..=100).contains(&limit) {
            return Err("invalid record page".into());
        }
        if let Some(cursor) = before {
            valid(cursor)?;
            if !cursor.starts_with(prefix) {
                return Err("record cursor out of range".into());
            }
        }
        let mut stmt = self
            .db
            .prepare(
                "SELECT key,value FROM application_record WHERE namespace=?1
             AND key>=?2 AND substr(key,1,length(?2))=?2
             AND (?3 IS NULL OR key<?3) ORDER BY key DESC LIMIT ?4",
            )
            .map_err(err)?;
        stmt.query_map(params![self.namespace, prefix, before, limit], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(err)?
        .collect::<Result<_, _>>()
        .map_err(err)
    }
}
