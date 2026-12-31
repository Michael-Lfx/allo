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

fn notice(db: &Connection, key: &str) -> Outcome<Option<Message>> {
    let raw:Option<String>=db.query_row(
        "SELECT body FROM chat_message WHERE json_extract(body,'$.origin')='notice'
           AND json_extract(body,'$.notice_key')=?",
        [key],|r|r.get(0)
    ).optional().map_err(err)?;
    raw.map(|s| serde_json::from_str(&s).map_err(err))
        .transpose()
}

fn insert_notice(
    db: &Connection,
    key: &str,
    text: &str,
) -> Outcome<(String, bool)> {
    valid(key)?;
    if text.trim().is_empty() || text.contains('\0') {
        return Err("invalid notice".into());
    }
    if let Some(old) = notice(db, key)? {
        return if old.text == text {
            Ok((old.id, false))
        } else {
            Err("notice operation already published different text".into())
        };
    }
    let msg = Message::publication(None, "notice", text, vec![]);
    // Keep the private operation key out of the public message projection.
    let rows=db.execute(
        "INSERT INTO chat_message(id,parent,body) VALUES(?,NULL,
            json_set(?,'$.notice_key',?,'$.created_at',strftime('%Y-%m-%dT%H:%M:%fZ','now')))",
        params![msg.id,serde_json::to_string(&msg).map_err(err)?,key]
    ).map_err(err)?;
    if rows != 1 {
        return Err("notice was not inserted".into());
    }
    Ok((msg.id, true))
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
        insert_notice(&self.inner.store()?.db, key, text).map(|(id, _)| id)
    }

    pub fn notice_get(&self, key: &str) -> Outcome<Option<Message>> {
        valid(key)?;
        notice(&self.inner.store()?.db, key)
    }

    /// The trusted host binds both namespaces. A local receipt and its
    /// publication share a transaction, even for existing operation keys.
    /// The callback must only use its arguments and lock-free revocation flags.
    pub fn publish_notices<T>(
        &self,
        records: &str,
        channel: &str,
        record: impl FnOnce(&AppTx<'_>, &mut NoticeBatch<'_>) -> Outcome<T>,
    ) -> Outcome<T> {
        valid(channel)?;
        if channel.contains('/') {
            return Err("ambiguous publication namespace".into());
        }
        let app = self.app_store(records)?;
        let mut store = self.inner.store()?;
        app.commit(&self.inner, &mut store, |tx| {
            let mut batch = NoticeBatch {
                db: tx.db,
                channel,
                writes: 0,
                inserted: 0,
            };
            let output = record(tx, &mut batch)?;
            Ok((output, batch.inserted))
        })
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

pub struct NoticeBatch<'a> {
    db: &'a Connection,
    channel: &'a str,
    writes: usize,
    inserted: u64,
}

impl NoticeBatch<'_> {
    fn key(&self, id: &str) -> Outcome<String> {
        valid(id)?;
        Ok(format!("{}/{id}", self.channel))
    }

    pub fn get(&self, id: &str) -> Outcome<Option<Message>> {
        notice(self.db, &self.key(id)?)
    }

    pub fn publish(&mut self, id: &str, text: &str) -> Outcome<String> {
        if self.writes == 32 {
            return Err("publication page full".into());
        }
        self.writes += 1;
        let (id, inserted) = insert_notice(self.db, &self.key(id)?, text)?;
        self.inserted += u64::from(inserted);
        Ok(id)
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
        self.commit(&inner, &mut store, |app| op(app).map(|v| (v, 0)))
    }

    /// Revalidate outside the store lock. Bind the check to this connection's
    /// change count, including private settings, plans and other publications.
    /// A concurrent change returns None without inserting or calling record.
    /// The record callback must only use the supplied transaction.
    pub fn publish_notice<T>(
        &self,
        operation: &str,
        text: &str,
        eligible: impl FnOnce() -> Outcome<bool>,
        record: impl FnOnce(&AppTx<'_>, &str) -> Outcome<T>,
    ) -> Outcome<Option<T>> {
        valid(operation)?;
        if self.namespace.contains('/') {
            return Err("ambiguous publication namespace".into());
        }
        let inner = live(&self.inner)?;
        let before = inner.store()?.db.total_changes();
        if !eligible()? {
            return Ok(None);
        }
        let key = format!("{}/{operation}", self.namespace);
        let mut store = inner.store()?;
        if store.db.total_changes() != before {
            return Ok(None);
        }
        self.commit(&inner, &mut store, |app| {
            let (id, inserted) = insert_notice(app.db, &key, text)?;
            Ok((record(app, &id)?, u64::from(inserted)))
        })
        .map(Some)
    }

    fn commit<T>(
        &self,
        inner: &Inner,
        store: &mut Store,
        op: impl FnOnce(&AppTx<'_>) -> Outcome<(T, u64)>,
    ) -> Outcome<T> {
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
        // SQLite also counts rolled-back writes. Only committed new notices
        // advance the public cursor, once each.
        let public = result.as_ref().map_or(0, |(_, inserted)| *inserted);
        store.private_changes.set(
            store.private_changes.get() + (store.db.total_changes() - before)
                - public,
        );
        result.map(|(value, _)| value)
    }
}

/// A single structured reply for a private application turn. The tool
/// records only a proposal. The owner checks and commits the actual effect.
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct AppCompletion {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// Built by the trusted workspace binding, never deserialized from an IPC request.
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct AppWorkRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<AppCompletion>,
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

fn app_source(namespace: &str, operation: &str) -> Outcome<String> {
    valid(operation)?;
    // Operation keys can contain slashes. Preserve both components exactly.
    let key = serde_json::to_string(&(namespace, operation)).map_err(err)?;
    Ok(format!("app/{key}"))
}

fn app_task(db: &Connection, source: &str) -> Outcome<Option<Task>> {
    let found:Option<(String,String)>=db.query_row(
        "SELECT id,body FROM task_chat WHERE source=? AND source GLOB 'app/*'",
        [source], |row|Ok((row.get(0)?,row.get(1)?))
    ).optional().map_err(err)?;
    let Some((id, raw)) = found else {
        return Ok(None);
    };
    let task: Task = serde_json::from_str(&raw).map_err(err)?;
    if task.source != source || task.id != id {
        return Err("conflicting application task".into());
    }
    Ok(Some(task))
}

impl AppStore {
    fn find(
        store: &Store,
        source: &str,
        request: &AppWorkRequest,
    ) -> Outcome<Option<AppWork>> {
        let Some(task) = app_task(&store.db, source)? else {
            return Ok(None);
        };
        if task.application_request()? != *request {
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
        Self::find(
            &store,
            &app_source(&self.namespace, &request.operation)?,
            request,
        )
    }

    pub fn start_work(&self, request: &AppWorkRequest) -> Outcome<AppWork> {
        self.start_authorized_work(request, Arc::new(|| true))
    }
    /// The owner rechecks the original operation outside the store lock,
    /// both at dispatch and before every new transport attempt.
    pub fn start_authorized_work(
        &self,
        request: &AppWorkRequest,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Outcome<AppWork> {
        if !current() {
            return Err("application authority expired".into());
        }
        let inner = live(&self.inner)?;
        let mut store = inner.store()?;
        let source = app_source(&self.namespace, &request.operation)?;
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
        store.application_grants.insert(task.id.clone(), current);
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

/// Local identity proof for a completed private task behind a notice.
/// Neither the operation nor the private task is part of the public message.
pub struct AppPublication {
    pub operation: String,
    pub text: String,
    pub task_id: String,
    pub revision: u64,
}

pub struct AppTx<'a> {
    db: &'a Connection,
    namespace: &'a str,
}

impl AppTx<'_> {
    pub fn publication(
        &self,
        message_id: &str,
        owner: &str,
    ) -> Outcome<Option<AppPublication>> {
        valid(message_id)?;
        valid(owner)?;
        if self.namespace.contains('/') {
            return Err("ambiguous publication namespace".into());
        }
        let row:Option<(String,String)>=self.db.query_row(
            "SELECT body,json_extract(body,'$.notice_key') FROM chat_message
             WHERE id=? AND parent IS NULL AND json_type(body,'$.notice_key')='text'",
            [message_id],|r|Ok((r.get(0)?,r.get(1)?))
        ).optional().map_err(err)?;
        let Some((raw, key)) = row else {
            return Ok(None);
        };
        let Some((namespace, operation)) = key.split_once('/') else {
            return Ok(None);
        };
        if namespace != self.namespace {
            return Ok(None);
        }
        let message: Message = serde_json::from_str(&raw).map_err(err)?;
        if message.id != message_id
            || message.origin != "notice"
            || message.status != "sent"
            || message.reply_to.is_some()
            || message.task_id.is_some()
        {
            return Ok(None);
        }
        let source = app_source(namespace, operation)?;
        let Some(task) = app_task(self.db, &source)? else {
            return Ok(None);
        };
        let request = task.application_request()?;
        if task.status != "done"
            || task.report.is_none()
            || request.owner != owner
            || request.operation != operation
        {
            return Ok(None);
        }
        Ok(Some(AppPublication {
            operation: request.operation,
            text: message.text,
            task_id: task.id,
            revision: task.revision,
        }))
    }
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
