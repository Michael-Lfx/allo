//! Independent, account-scoped assistant conversations.

mod actions;
mod assets;
mod attempts;
mod chat;
mod concierge;
pub use concierge::surface::{
    ChatSurface, ConnectionState, Connector, Presentation,
};
mod grants;
mod intake;
pub use chat::topics::{Topic, TopicHost};
pub use concierge::work_surface::{Proposal, ProposalGate};
mod locations;
mod projects;
pub use projects::{ProjectOpener, ProjectTarget, ProjectView};
mod children;
mod commands;
pub use commands::CommandHost;
mod pi;
mod schedules;
mod skills;
pub use children::DelegationGrant;
pub use skills::{Skill, SkillResolver, SkillRole};
mod wake;
mod work;

pub use actions::application::{
    ApplicationAction, ApplicationResolver, Applications,
};
pub use assets::Asset;
pub use attempts::{
    AttemptGuard, AttemptLookup, AttemptRecorder, AttemptRef, TaskAttempts,
};
pub use chat::application::{
    AppCompletion, AppPublication, AppStore, AppTx, AppWork, AppWorkRequest,
    AppWorkState, NoticeBatch,
};
pub use chat::{Message, Request, Snapshot, Task, Waiting};
pub use concierge::reminders::{ReminderRequest, ReminderResolver, Reminders};
pub use grants::{
    ApprovedAction, Depth, ExactWorkResolver, Operation, WebCapabilities,
    WebOperation, WebResolver, WorkModelCatalog, WorkResolver, WorkRouting,
};
pub use intake::{
    Input, InputError, InputKind, InputLink, Receipt, UploadBinding,
};
pub use locations::{FileEvidence, NamedFile, TaskFileReader};
pub use pi::MAX_REQUESTS;
pub use schedules::{
    DueTask, ScheduleAuthScope, ScheduleAuthorizer, ScheduleGrant,
    ScheduleRejection, ScheduledDispatch, TaskScheduleSpec,
};

use rpi_agent::StreamFn;
use rpi_ai::Model;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

type Outcome<T> = Result<T, String>;

#[derive(Debug)]
pub struct Harness {
    inner: Arc<Inner>,
}

#[cfg(feature = "capture-acceptance")]
pub type DispatchSample = (std::time::Instant, Outcome<Snapshot>);

#[cfg(feature = "capture-acceptance")]
type DispatchTap = (String, tokio::sync::oneshot::Sender<DispatchSample>);

struct Inner {
    root: PathBuf,
    db: Mutex<chat::Store>,
    incoming: mpsc::UnboundedSender<concierge::Turn>,
    runtime: tokio::runtime::Handle,
    model: Model,
    stream: StreamFn,
    cancel: CancellationToken,
    topics: std::sync::OnceLock<TopicHost>,
    proposals: std::sync::OnceLock<ProposalGate>,
    surface: std::sync::OnceLock<ChatSurface>,
    commands: std::sync::OnceLock<CommandHost>,
    action: std::sync::OnceLock<ApprovedAction>,
    web: std::sync::OnceLock<WebResolver>,
    projects: std::sync::OnceLock<ProjectOpener>,
    task_files: std::sync::OnceLock<TaskFileReader>,
    applications: std::sync::OnceLock<ApplicationResolver>,
    memory: std::sync::OnceLock<chat::memory::Grant>,
    delegation: std::sync::OnceLock<children::Authority>,
    skills: std::sync::OnceLock<SkillResolver>,
    wakes: std::sync::OnceLock<wake::Host>,
    reminders: std::sync::OnceLock<ReminderResolver>,
    confirm_schedule: std::sync::OnceLock<schedules::ScheduleConfirmation>,
    schedules: std::sync::OnceLock<ScheduleAuthorizer>,
    resolve_work: std::sync::OnceLock<WorkRouting>,
    #[cfg(feature = "capture-acceptance")]
    capture: Mutex<Option<DispatchTap>>,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Assistant").finish_non_exhaustive()
    }
}

fn id() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn live(inner: &Weak<Inner>) -> Outcome<Arc<Inner>> {
    inner
        .upgrade()
        .filter(|h| !h.cancel.is_cancelled())
        .ok_or_else(|| "conversation closed".to_owned())
}

impl Inner {
    #[cfg(feature = "capture-acceptance")]
    fn capture_dispatch(&self, parent: &str, db: &chat::Store) {
        // Already holding the store lock. Never call back into the harness,
        // wait for an observer, or let an observation error affect dispatch.
        if let Ok(mut slot) = self.capture.try_lock()
            && slot.as_ref().is_some_and(|(id, _)| id == parent)
            && let Some((_, tx)) = slot.take()
        {
            drop(slot);
            let _ = tx.send((std::time::Instant::now(), db.snapshot()));
        }
    }

    fn document(&self, asset: &Asset) -> Outcome<String> {
        self.document_reference(asset)?
            .ok_or_else(|| "document exceeds this turn's read limit".into())
    }

    fn document_reference(&self, asset: &Asset) -> Outcome<Option<String>> {
        let bytes = assets::open(&self.root, asset)?;
        if bytes.len() > assets::EDIT_BYTES {
            return Ok(None);
        }
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "not a text document".to_owned())
    }

    fn store(&self) -> Outcome<std::sync::MutexGuard<'_, chat::Store>> {
        self.db
            .lock()
            .map_err(|_| "conversation unavailable".to_owned())
    }
}

fn workspace(root: &Path, owner: &str) -> Outcome<PathBuf> {
    use sha2::{Digest, Sha256};
    if owner.trim().is_empty() || !root.is_absolute() {
        return Err("an account and absolute data root are required".into());
    }
    Ok(root.join(format!("{:x}", Sha256::digest(owner.as_bytes()))))
}

impl Harness {
    /// Inspect a closed workspace without opening a model or running recovery.
    /// When already open, read through the owning instance instead.
    pub fn read_snapshot(root: &Path, owner: &str) -> Outcome<Snapshot> {
        chat::Store::read_snapshot(&workspace(root, owner)?)
    }

    pub fn read_closed_document(
        root: &Path,
        owner: &str,
        message_id: &str,
        asset_id: &str,
    ) -> Outcome<(String, Vec<u8>)> {
        let root = workspace(root, owner)?;
        let db = chat::Store::read_only(&root)?.ok_or("no such workspace")?;
        let asset = db.asset(message_id, asset_id)?;
        let bytes = assets::open(&root, &asset)?;
        Ok((asset.name, bytes))
    }

    /// Open one account's local history on an active Tokio runtime. The host
    /// drops this handle when the account or its grant is no longer valid.
    pub fn open(
        root: &Path,
        owner: &str,
        model: Model,
        stream: StreamFn,
    ) -> Outcome<Self> {
        let runtime =
            tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        let root = workspace(root, owner)?;
        let db = Mutex::new(chat::Store::open(&root)?);
        let (incoming, rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            root,
            db,
            model,
            stream,
            incoming,
            runtime,
            cancel: CancellationToken::new(),
            topics: Default::default(),
            proposals: Default::default(),
            surface: Default::default(),
            commands: Default::default(),
            action: std::sync::OnceLock::new(),
            web: std::sync::OnceLock::new(),
            projects: Default::default(),
            task_files: std::sync::OnceLock::new(),
            applications: std::sync::OnceLock::new(),
            memory: Default::default(),
            delegation: Default::default(),
            skills: Default::default(),
            wakes: std::sync::OnceLock::new(),
            reminders: std::sync::OnceLock::new(),
            confirm_schedule: Default::default(),
            schedules: std::sync::OnceLock::new(),
            resolve_work: std::sync::OnceLock::new(),
            #[cfg(feature = "capture-acceptance")]
            capture: Mutex::new(None),
        });
        tokio::spawn(concierge::listen(Arc::downgrade(&inner), rx));
        Ok(Self { inner })
    }

    /// Persist before accepting. Work chats do not use the main input queue.
    pub fn submit(&self, text: &str) -> Outcome<String> {
        self.submit_once(&id(), text)
    }

    /// Reuse the caller's message ID after an uncertain acknowledgement.
    /// This confirms durable intake only. A retry never resumes a task.
    pub fn submit_once(&self, key: &str, text: &str) -> Outcome<String> {
        self.input_submit(Input {
            input_id: key.to_owned(),
            task_id: None,
            expected_revision: None,
            kind: InputKind::Message,
            text: text.to_owned(),
            upload_ids: vec![],
            wait_id: None,
        })
        .map(|receipt| receipt.input_id)
        .map_err(|error| match error {
            InputError::Conflict => "message id already in use".to_owned(),
            InputError::InvalidInput if text.trim().is_empty() => {
                "empty message".to_owned()
            }
            InputError::InvalidInput => "invalid message id".to_owned(),
            _ => error.code().to_owned(),
        })
    }

    pub fn snapshot(&self) -> Outcome<Snapshot> {
        self.inner.store()?.snapshot()
    }

    /// Capture one committed queue state before dispatch for this input.
    #[cfg(feature = "capture-acceptance")]
    pub fn capture_next_dispatch(
        &self,
        parent: &str,
    ) -> Outcome<tokio::sync::oneshot::Receiver<DispatchSample>> {
        let mut slot =
            self.inner.capture.try_lock().map_err(|_| "capture busy")?;
        if slot.is_some() {
            return Err("capture already armed".into());
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        *slot = Some((parent.to_owned(), tx));
        drop(slot);
        Ok(rx)
    }

    /// A cursor is local to one open account. Avoid decoding its history on idle frames.
    pub fn snapshot_since(
        &self,
        cursor: &mut Option<u64>,
    ) -> Outcome<Option<Snapshot>> {
        let db = self.inner.store()?;
        let now = db.change_count();
        if *cursor == Some(now) {
            return Ok(None);
        }
        let view = db.snapshot()?;
        drop(db);
        *cursor = Some(now);
        Ok(Some(view))
    }

    /// Resolve the released version through its actual parent, never a path
    /// supplied by the caller or the latest file in a task directory.
    pub fn open_asset(
        &self,
        message_id: &str,
        asset_id: &str,
    ) -> Outcome<Vec<u8>> {
        self.read_document(message_id, asset_id)
            .map(|(_, bytes)| bytes)
    }

    /// Returns metadata and verified bytes of the same message attachment.
    pub fn read_document(
        &self,
        message_id: &str,
        asset_id: &str,
    ) -> Outcome<(String, Vec<u8>)> {
        let asset = self.inner.store()?.asset(message_id, asset_id)?;
        let bytes = assets::open(&self.inner.root, &asset)?;
        Ok((asset.name, bytes))
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.inner.cancel.cancel();
    }
}
