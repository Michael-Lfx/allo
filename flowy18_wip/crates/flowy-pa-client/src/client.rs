use crate::gateway::Gateway;
use flowy_core::fs;
use flowy_pa_harness::{Harness, Snapshot};
use sha2::{Digest, Sha256};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    time::Duration,
};
use tokio::runtime::Handle;

enum Input {
    Text(uuid::Uuid, String),
    Open(String, String),
}

#[derive(Debug)]
pub enum Update {
    Closed,
    Snapshot(Snapshot),
    File {
        parent: String,
        asset: String,
        title: String,
        text: String,
    },
    Submitted(Result<String, String>),
    FileError(String),
}

/// The window never waits for the model, SQLite or the file system.
#[derive(Debug)]
pub struct Client {
    send: Sender<Input>,
    incoming: Receiver<Update>,
    closed: Arc<AtomicBool>,
    pub(crate) read_only: bool,
}

impl Drop for Client {
    fn drop(&mut self) {
        // Closing a sender alone would still let the worker drain queued input.
        self.closed.store(true, Ordering::Release);
    }
}

impl Client {
    pub fn submit(&self, text: String) -> bool {
        self.submit_once(uuid::Uuid::now_v7(), text)
    }
    /// Reuse the original key on transport retry, never on a new commission.
    pub fn submit_once(&self, key: uuid::Uuid, text: String) -> bool {
        !self.read_only
            && !self.closed.load(Ordering::Acquire)
            && self.send.send(Input::Text(key, text)).is_ok()
    }
    pub fn open(&self, parent: String, asset: String) -> bool {
        !self.closed.load(Ordering::Acquire)
            && self.send.send(Input::Open(parent, asset)).is_ok()
    }
    pub fn poll(&self) -> Option<Update> {
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        match self.incoming.try_recv() {
            Ok(Update::Closed) | Err(TryRecvError::Disconnected) => {
                self.closed.store(true, Ordering::Release);
                Some(Update::Closed)
            }
            Ok(update) => Some(update),
            Err(TryRecvError::Empty) => None,
        }
    }
}

/// Open an isolated account workspace. The caller invokes this off the UI thread.
pub fn account_client(
    account: Gateway,
    root: &std::path::Path,
    handle: Handle,
) -> Result<Client, String> {
    bind(account, root, handle, false)
}

fn synthetic_name(name: &str) -> bool {
    name.strip_prefix("synthetic-pa-").is_some_and(|suffix| {
        suffix.len() == 6 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// Reopen only an existing account-bound synthetic journey. Normal startup
/// recovery still runs; no user input can be dispatched from this client.
pub fn reopen_client(
    account: Gateway,
    name: &str,
    handle: Handle,
) -> Result<Client, String> {
    if !synthetic_name(name) {
        return Err("invalid synthetic journey name".into());
    }
    let root = std::env::temp_dir().join(name);
    let owner =
        root.join(format!("{:x}", Sha256::digest(account.owner().as_bytes())));
    if !root.is_absolute()
        || owner.ancestors().any(|path| {
            !fs::symlink_metadata(path).is_ok_and(|m| {
                m.is_dir()
                    && !m.is_symlink()
                    && !fs::is_windows_reparse_point(&m)
            })
        })
        || ["owner.lock", "chats.sqlite3"].iter().any(|file| {
            !fs::symlink_metadata(owner.join(file)).is_ok_and(|m| {
                m.is_file()
                    && !m.is_symlink()
                    && !fs::is_windows_reparse_point(&m)
            })
        })
    {
        return Err("existing synthetic journey unavailable".into());
    }
    bind(account, &root, handle, true)
}

fn bind(
    account: Gateway,
    root: &std::path::Path,
    handle: Handle,
    read_only: bool,
) -> Result<Client, String> {
    account.check_owner()?;
    let harness = {
        let _scope = handle.enter();
        Harness::open(root, account.owner(), account.model(), account.stream())?
    };
    Ok(attach(harness, handle, read_only, move || {
        account.check_owner().is_ok()
    }))
}

#[cfg(any(test, feature = "test-support"))]
pub fn client(harness: Harness, handle: Handle) -> Client {
    attach(harness, handle, false, || true)
}

fn attach(
    harness: Harness,
    handle: Handle,
    read_only: bool,
    current: impl Fn() -> bool + Send + 'static,
) -> Client {
    let (send, rx) = mpsc::channel();
    let (tx, incoming) = mpsc::channel();
    let closed = Arc::new(AtomicBool::new(false));
    let detached = Arc::clone(&closed);
    // A GPUI entity may outlive the shared runtime. Runtime shutdown drops
    // the receiver and lets this blocking loop exit even with a live client.
    let (lifetime, shutdown) = tokio::sync::oneshot::channel::<()>();
    handle.spawn(async move {
        let _ = shutdown.await;
    });
    handle.spawn_blocking(move || {
        let current = || {
            !lifetime.is_closed()
                && !detached.load(Ordering::Acquire)
                && current()
        };
        let mut cursor = None;
        let mut checked = std::time::Instant::now();
        loop {
            if lifetime.is_closed() || detached.load(Ordering::Acquire) {
                break;
            }
            if checked.elapsed() >= Duration::from_secs(1) {
                if !current() {
                    let _ = tx.send(Update::Closed);
                    break;
                }
                checked = std::time::Instant::now();
            }
            match harness.snapshot_since(&mut cursor) {
                Ok(Some(view)) => {
                    if !current() {
                        let _ = tx.send(Update::Closed);
                        break;
                    }
                    if tx.send(Update::Snapshot(view)).is_err() {
                        break;
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    let _ = tx.send(Update::Closed);
                    break;
                }
            }
            let event = match rx.recv_timeout(Duration::from_millis(60)) {
                Ok(_) if !current() => {
                    let _ = tx.send(Update::Closed);
                    break;
                }
                Ok(Input::Text(..)) if read_only => {
                    Update::Submitted(Err("read-only journey".into()))
                }
                Ok(Input::Text(key, input)) => Update::Submitted(
                    harness.submit_once(&key.to_string(), &input),
                ),
                Ok(Input::Open(parent, asset)) => {
                    read(&harness, &parent, &asset)
                        .unwrap_or_else(Update::FileError)
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if !current() {
                let _ = tx.send(Update::Closed);
                break;
            }
            if tx.send(event).is_err() {
                break;
            }
        }
    });
    Client {
        send,
        incoming,
        closed,
        read_only,
    }
}

fn read(h: &Harness, parent: &str, key: &str) -> Result<Update, String> {
    let (title, bytes) = h.read_document(parent, key)?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("document exceeds preview limit".to_owned());
    }
    let body = String::from_utf8(bytes)
        .map_err(|_| "invalid document encoding".to_owned())?;
    let text = if title.to_ascii_lowercase().ends_with(".html") {
        static_html(&body)?
    } else {
        body
    };
    Ok(Update::File {
        parent: parent.into(),
        asset: key.into(),
        title,
        text,
    })
}

// Only inert text from the selected snapshot reaches GPUI. There is no webview,
// URL loading, CSS execution or navigation.
fn static_html(html: &str) -> Result<String, String> {
    let doc = scraper::Html::parse_document(html);
    let mut out = String::new();
    for node in doc.tree.nodes() {
        let Some(text) = node.value().as_text() else {
            continue;
        };
        let mut body = false;
        let hidden = node
            .ancestors()
            .filter_map(|p| p.value().as_element())
            .any(|el| {
                body |= el.name() == "body";
                matches!(
                    el.name(),
                    "script"
                        | "style"
                        | "template"
                        | "iframe"
                        | "object"
                        | "noscript"
                        | "svg"
                        | "canvas"
                ) || el.attr("hidden").is_some()
                    || el.attr("aria-hidden") == Some("true")
            });
        if hidden || !body || text.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(text.trim());
    }
    if out.is_empty() {
        return Err("empty static document".to_owned());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn runtime_can_exit_before_the_last_view_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (model, stream) = crate::fixture::sample();
        let client = {
            let _guard = rt.enter();
            let h = super::Harness::open(dir.path(), "shutdown", model, stream)
                .unwrap();
            super::client(h, rt.handle().clone())
        };
        client
            .incoming
            .recv_timeout(super::Duration::from_secs(3))
            .unwrap();
        let (done, wait) = super::mpsc::channel();
        let thread = std::thread::spawn(move || {
            drop(rt);
            let _ = done.send(());
        });
        let stopped = wait.recv_timeout(super::Duration::from_secs(3));
        drop(client);
        thread.join().unwrap();
        stopped.expect("runtime must not wait for a mounted view");
    }

    #[test]
    fn disconnected_submit_and_open_are_not_accepted() {
        let (send, receiver) = super::mpsc::channel();
        let (_, incoming) = super::mpsc::channel();
        drop(receiver);
        let client = super::Client {
            send,
            incoming,
            closed: std::sync::Arc::default(),
            read_only: false,
        };
        assert!(!client.submit("keep draft".into()));
        assert!(!client.open("parent".into(), "file".into()));
        assert!(matches!(client.poll(), Some(super::Update::Closed)));
        assert!(client.poll().is_none());
    }

    #[test]
    fn reopen_accepts_only_journey_names_and_blocks_new_input() {
        assert!(super::synthetic_name("synthetic-pa-aB019z"));
        for name in [
            "",
            "synthetic-pa-aBCde",
            "synthetic-pa-../abc",
            "synthetic-pa-..\\abc",
            "C:\\synthetic-pa-abc123",
            "synthetic-pa-abc123.",
        ] {
            assert!(!super::synthetic_name(name));
        }
        let (send, receiver) = super::mpsc::channel();
        let (_, incoming) = super::mpsc::channel();
        let client = super::Client {
            send,
            incoming,
            closed: std::sync::Arc::default(),
            read_only: true,
        };
        assert!(!client.submit("new task".into()));
        assert!(receiver.try_recv().is_err());
        assert!(client.open("parent".into(), "file".into()));
        assert!(matches!(receiver.try_recv(), Ok(super::Input::Open(_, _))));
    }

    #[test]
    fn only_body_text_is_displayed() {
        assert_eq!(super::static_html("<title>标题</title><body><script>run()</script><style>a{}</style><p hidden>not here</p><h2>深圳</h2><p>盐田&amp;海鲜粥</p><img src='https://invalid.test/'></body>").unwrap(),"深圳\n盐田&海鲜粥");
        assert!(
            super::static_html("<body><script>only()</script></body>").is_err()
        );
    }
}
