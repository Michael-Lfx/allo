use crate::gateway::Gateway;
use flowy_pa_harness::{Harness, Snapshot};
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::Duration,
};
use tokio::runtime::Handle;

enum Input {
    Text(String),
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
}
impl Client {
    pub fn submit(&self, text: String) -> bool {
        self.send.send(Input::Text(text)).is_ok()
    }
    pub fn open(&self, parent: String, asset: String) -> bool {
        self.send.send(Input::Open(parent, asset)).is_ok()
    }
    pub fn poll(&self) -> Option<Update> {
        self.incoming.try_recv().ok()
    }
}

/// Open an isolated account workspace. The caller invokes this off the UI thread.
pub fn account_client(
    account: Gateway,
    root: &std::path::Path,
    handle: Handle,
) -> Result<Client, String> {
    account.check_owner()?;
    let harness = {
        let _scope = handle.enter();
        Harness::open(root, account.owner(), account.model(), account.stream())?
    };
    Ok(attach(harness, handle, move || {
        account.check_owner().is_ok()
    }))
}

#[cfg(test)]
pub fn client(harness: Harness, handle: Handle) -> Client {
    attach(harness, handle, || true)
}

fn attach(
    harness: Harness,
    handle: Handle,
    current: impl Fn() -> bool + Send + 'static,
) -> Client {
    let (send, rx) = mpsc::channel();
    let (tx, incoming) = mpsc::channel();
    handle.spawn_blocking(move || {
        let mut cursor = None;
        let mut checked = std::time::Instant::now();
        loop {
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
                Ok(Input::Text(input)) => {
                    Update::Submitted(harness.submit(&input))
                }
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
    Client { send, incoming }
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
    fn disconnected_submit_and_open_are_not_accepted() {
        let (send, receiver) = super::mpsc::channel();
        let (_, incoming) = super::mpsc::channel();
        drop(receiver);
        let client = super::Client { send, incoming };
        assert!(!client.submit("keep draft".into()));
        assert!(!client.open("parent".into(), "file".into()));
    }

    #[test]
    fn only_body_text_is_displayed() {
        assert_eq!(super::static_html("<title>标题</title><body><script>run()</script><style>a{}</style><p hidden>not here</p><h2>深圳</h2><p>盐田&amp;海鲜粥</p><img src='https://invalid.test/'></body>").unwrap(),"深圳\n盐田&海鲜粥");
        assert!(
            super::static_html("<body><script>only()</script></body>").is_err()
        );
    }
}
