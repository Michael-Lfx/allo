//! Independent, account-scoped assistant conversations.

mod actions;
mod assets;
mod chat;
mod concierge;
mod pi;
mod work;

pub use assets::Asset;
pub use chat::{Message, Request, Snapshot, Task};
pub use pi::MAX_REQUESTS;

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
    model: Model,
    stream: StreamFn,
    cancel: CancellationToken,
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
        let bytes = assets::open(&self.root, asset)?;
        if bytes.len() > 64 * 1024 {
            return Err("document exceeds this turn's read limit".into());
        }
        String::from_utf8(bytes).map_err(|_| "not a text document".to_owned())
    }

    fn store(&self) -> Outcome<std::sync::MutexGuard<'_, chat::Store>> {
        self.db
            .lock()
            .map_err(|_| "conversation unavailable".to_owned())
    }
}

impl Harness {
    /// Open one account's local history on an active Tokio runtime. The host
    /// drops this handle when the account or its grant is no longer valid.
    pub fn open(
        root: &Path,
        owner: &str,
        model: Model,
        stream: StreamFn,
    ) -> Outcome<Self> {
        use sha2::{Digest, Sha256};
        tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        if owner.trim().is_empty() || !root.is_absolute() {
            return Err("an account and absolute data root are required".into());
        }
        let root = root.join(format!("{:x}", Sha256::digest(owner.as_bytes())));
        let db = Mutex::new(chat::Store::open(&root)?);
        let (incoming, rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            root,
            db,
            model,
            stream,
            incoming,
            cancel: CancellationToken::new(),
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
        if text.trim().is_empty() {
            return Err("empty message".into());
        }
        if !uuid::Uuid::try_parse(key)
            .is_ok_and(|v| v.get_version_num() == 7 && v.to_string() == key)
        {
            return Err("invalid message id".into());
        }
        let store = self.inner.store()?;
        if store.accepted(key, text)? {
            return Ok(key.to_owned());
        }
        let msg = Message::input(key, text);
        store.add(&msg)?;
        self.inner
            .incoming
            .send(concierge::Turn::User(msg))
            .map_err(|_| "main chat unavailable".to_owned())?;
        drop(store);
        Ok(key.to_owned())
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
