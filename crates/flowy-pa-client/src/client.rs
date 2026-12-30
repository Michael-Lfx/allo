use crate::gateway::Gateway;
use flowy_pa_harness::{Harness, Snapshot};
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
pub struct Client {
    send: Sender<Input>,
    incoming: Receiver<Update>,
    closed: Arc<AtomicBool>,
    current: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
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
        !self.closed.load(Ordering::Acquire)
            && (self.current)()
            && self.send.send(Input::Text(key, text)).is_ok()
    }
    pub fn open(&self, parent: String, asset: String) -> bool {
        !self.closed.load(Ordering::Acquire)
            && (self.current)()
            && self.send.send(Input::Open(parent, asset)).is_ok()
    }
    pub fn poll(&self) -> Option<Update> {
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        if !(self.current)() {
            self.closed.store(true, Ordering::Release);
            return Some(Update::Closed);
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

/// The host supplies a private, per-OS-user PA root. Cloud identity gates
/// access and outgoing calls, never the choice of local history.
pub fn account_client(
    account: Gateway,
    root: &std::path::Path,
    handle: Handle,
) -> Result<Client, String> {
    let harness = open_account_harness(&account, root, &handle)?;
    let binding = account.clone();
    Ok(attach_checked(
        harness,
        handle,
        move || !binding.is_revoked(),
        move || account.check_owner().is_ok(),
    ))
}

pub(crate) fn open_account_harness(
    account: &Gateway,
    root: &std::path::Path,
    handle: &Handle,
) -> Result<Harness, String> {
    account.check_owner()?;
    let _scope = handle.enter();
    let harness = Harness::open(
        root,
        "local-workspace",
        account.model(),
        account.stream(),
    )?;
    harness.register_work_resolver(account.work_resolver())?;
    account.attach_attempts(&harness)?;
    Ok(harness)
}

#[cfg(test)]
fn client(harness: Harness, handle: Handle) -> Client {
    attach(harness, handle, || true)
}

#[cfg(test)]
fn attach(
    harness: Harness,
    handle: Handle,
    current: impl Fn() -> bool + Send + Sync + 'static,
) -> Client {
    attach_checked(harness, handle, current, || true)
}

fn attach_checked(
    harness: Harness,
    handle: Handle,
    current: impl Fn() -> bool + Send + Sync + 'static,
    check_owner: impl Fn() -> bool + Send + 'static,
) -> Client {
    let current = Arc::new(current);
    let guard = current.clone();
    let (send, rx) = mpsc::channel();
    let (tx, incoming) = mpsc::channel();
    let closed = Arc::new(AtomicBool::new(false));
    let detached = Arc::clone(&closed);
    // A window may outlive the shared runtime. Runtime shutdown drops
    // the receiver and lets this blocking loop exit even with a live client.
    let (lifetime, shutdown) = tokio::sync::oneshot::channel::<()>();
    handle.spawn(async move {
        let _ = shutdown.await;
    });
    handle.spawn_blocking(move || {
        let current = || {
            !lifetime.is_closed()
                && !detached.load(Ordering::Acquire)
                && guard()
                && check_owner()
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
        current,
    }
}

fn read(h: &Harness, parent: &str, key: &str) -> Result<Update, String> {
    let (title, bytes) = h.read_document(parent, key)?;
    let text = crate::uploads::preview_text(&title, &bytes)
        .map_err(|error| error.code().to_owned())?;
    Ok(Update::File {
        parent: parent.into(),
        asset: key.into(),
        title,
        text,
    })
}

const IGNORED_HTML_TAGS: &[&str] = &[
    "script", "style", "template", "iframe", "object", "noscript", "svg",
    "canvas",
];
const INLINE_HTML_TAGS: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "cite", "code", "data", "del", "dfn", "em",
    "font", "i", "ins", "kbd", "mark", "q", "s", "samp", "small", "span",
    "strong", "sub", "sup", "time", "u", "var",
];

fn ignored_html_element(el: &scraper::node::Element) -> bool {
    IGNORED_HTML_TAGS.contains(&el.name())
        || el.attr("hidden").is_some()
        || el.attr("aria-hidden") == Some("true")
}

fn push_inline_text(
    out: &mut String,
    text: &str,
    brk: &mut bool,
    space: &mut bool,
) {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        if !out.is_empty() && !*brk {
            *space = true;
        }
        return;
    };
    let lead = text.chars().next().is_some_and(char::is_whitespace);
    let trail = text.chars().next_back().is_some_and(char::is_whitespace);
    if !out.is_empty() {
        if *brk {
            out.push('\n');
        } else if *space
            || lead
            || (out.as_bytes().last().is_some_and(u8::is_ascii_digit)
                && first.as_bytes().first().is_some_and(u8::is_ascii_digit))
        {
            out.push(' ');
        }
    }
    out.push_str(first);
    for word in words {
        out.push(' ');
        out.push_str(word);
    }
    *brk = false;
    *space = trail;
}

#[derive(Default)]
struct PreBlock {
    buf: String,
    brk: bool,
    line_has_content: bool,
}

impl PreBlock {
    fn push_text(&mut self, text: &str) {
        let text = if text.contains('\r') {
            std::borrow::Cow::Owned(
                text.replace("\r\n", "\n").replace('\r', "\n"),
            )
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        if text.is_empty() {
            return;
        }
        if self.brk && !text.starts_with('\n') && self.line_has_content {
            self.buf.push('\n');
            self.line_has_content = false;
        }
        self.buf.push_str(&text);
        self.brk = false;
        if let Some((_, tail)) = text.rsplit_once('\n') {
            self.line_has_content = tail.chars().any(|c| !c.is_whitespace());
        } else {
            self.line_has_content |= text.chars().any(|c| !c.is_whitespace());
        }
    }

    fn push_br(&mut self) {
        self.buf.push('\n');
        self.brk = false;
        self.line_has_content = false;
    }

    fn flush(&mut self, out: &mut String) {
        if let (Some(first), Some(last)) = (
            self.buf.find(|c: char| !c.is_whitespace()),
            self.buf.rfind(|c: char| !c.is_whitespace()),
        ) {
            let start = self.buf[..first].rfind('\n').map_or(0, |idx| idx + 1);
            let end = self.buf[last..]
                .find('\n')
                .map_or(self.buf.len(), |off| last + off);
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&self.buf[start..end]);
        }
        self.clear();
    }

    fn clear(&mut self) {
        self.buf.clear();
        self.brk = false;
        self.line_has_content = false;
    }
}

// Only inert text from the selected snapshot reaches the caller. There is no webview,
// URL loading, CSS execution or navigation.
pub(crate) fn static_html(html: &str) -> Result<String, String> {
    let doc = scraper::Html::parse_document(html);
    let (mut out, mut pre) = (String::new(), PreBlock::default());
    let (mut body_depth, mut pre_depth) = (0_usize, 0_usize);
    let (mut brk, mut space) = (false, false);
    let mut cursor = Some((doc.tree.root(), true));
    while let Some((node, open)) = cursor {
        if open {
            let mut descend = true;
            if let Some(el) = node.value().as_element() {
                if ignored_html_element(el) {
                    descend = false;
                    if body_depth > 0 {
                        if pre_depth > 0 {
                            pre.brk = true;
                        } else {
                            (brk, space) = (true, false);
                        }
                    }
                } else {
                    body_depth += usize::from(el.name() == "body");
                    if pre_depth > 0 {
                        if body_depth > 0 && el.name() == "br" {
                            pre.push_br();
                        } else if body_depth > 0
                            && !INLINE_HTML_TAGS.contains(&el.name())
                        {
                            pre.brk = true;
                        }
                        pre_depth += usize::from(el.name() == "pre");
                    } else {
                        if body_depth > 0
                            && !INLINE_HTML_TAGS.contains(&el.name())
                        {
                            (brk, space) = (true, false);
                        }
                        if el.name() == "pre" {
                            pre_depth = 1;
                            pre.clear();
                        }
                    }
                }
            } else if body_depth > 0
                && let Some(text) = node.value().as_text()
            {
                if pre_depth > 0 {
                    pre.push_text(text);
                } else {
                    push_inline_text(&mut out, text, &mut brk, &mut space);
                }
            }
            cursor = if descend {
                node.first_child()
                    .map(|c| (c, true))
                    .or(Some((node, false)))
            } else {
                Some((node, false))
            };
        } else {
            if let Some(el) = node.value().as_element()
                && !ignored_html_element(el)
            {
                if pre_depth > 0 {
                    if el.name() == "pre" {
                        pre_depth -= 1;
                        if pre_depth == 0 {
                            pre.flush(&mut out);
                            if body_depth > 0 {
                                (brk, space) = (true, false);
                            }
                        } else if body_depth > 0 {
                            pre.brk = true;
                        }
                    } else if body_depth > 0
                        && el.name() != "br"
                        && !INLINE_HTML_TAGS.contains(&el.name())
                    {
                        pre.brk = true;
                    }
                } else if body_depth > 0
                    && !INLINE_HTML_TAGS.contains(&el.name())
                {
                    (brk, space) = (true, false);
                }
                body_depth =
                    body_depth.saturating_sub(usize::from(el.name() == "body"));
            }
            cursor = node
                .next_sibling()
                .map(|s| (s, true))
                .or_else(|| node.parent().map(|p| (p, false)));
        }
    }
    if out.is_empty() {
        return Err("empty static document".to_owned());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn revoked_view_discards_already_queued_snapshots_and_previews() {
        use super::{Harness, Update};
        use flowy_account::SessionStore;
        let (root, _endpoint, account, _) =
            crate::gateway::routing_tests::local_gateway();
        let store = SessionStore::new(root.path().to_owned());
        let initial = store.load().unwrap();
        let (model, stream) = crate::fixture::sample();
        let h = Harness::open(root.path(), "local-workspace", model, stream)
            .unwrap();
        let parent = h.submit("SQLite").unwrap();
        let asset =
            tokio::time::timeout(super::Duration::from_secs(5), async {
                loop {
                    if let Some(asset) = h
                        .snapshot()
                        .unwrap()
                        .messages
                        .into_iter()
                        .flat_map(|message| message.assets)
                        .next()
                    {
                        break asset.id;
                    }
                    tokio::time::sleep(super::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        let (seen, checked) = super::mpsc::channel();
        let consumer = std::thread::current().id();
        let binding = account.clone();
        let client = super::attach(h, super::Handle::current(), move || {
            if std::thread::current().id() != consumer {
                let _ = seen.send(());
            }
            !binding.is_revoked()
        });
        assert!(client.open(parent, asset));
        assert!(client.open("missing".into(), "missing".into()));
        // The next idle authorization check follows both queued previews.
        for _ in 0..6 {
            checked.recv_timeout(super::Duration::from_secs(3)).unwrap();
        }
        store.clear().unwrap();
        assert!(account.check_owner().is_err());
        store.save(&initial).unwrap();
        assert_eq!(store.load(), Some(initial));
        assert!(account.check_owner().is_err());
        let mut stale = 0;
        while let Some(update) = client.poll() {
            match update {
                Update::Snapshot(_) => println!("exposed=Snapshot"),
                Update::File { .. } => println!("exposed=File"),
                Update::FileError(_) => println!("exposed=FileError"),
                Update::Submitted(_) => println!("exposed=Submitted"),
                Update::Closed => continue,
            }
            stale += 1;
        }
        println!("\nsameRootStaleEvents={stale}");
        assert_eq!(stale, 0);
        assert_eq!(account.requests(), 0);
    }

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
            current: std::sync::Arc::new(|| true),
        };
        assert!(!client.submit("keep draft".into()));
        assert!(!client.open("parent".into(), "file".into()));
        assert!(matches!(client.poll(), Some(super::Update::Closed)));
        assert!(client.poll().is_none());
    }

    #[test]
    fn only_body_text_is_displayed() {
        assert_eq!(super::static_html("<title>标题</title><body><script>run()</script><style>a{}</style><p hidden>not here</p><h2>深圳</h2><p>盐田&amp;海鲜粥</p><img src='https://invalid.test/'></body>").unwrap(),"深圳\n盐田&海鲜粥");
        assert!(
            super::static_html("<body><script>only()</script></body>").is_err()
        );
    }

    #[test]
    fn static_html_preserves_inline_boundaries_and_breaks_blocks() {
        let inline = "<body><p><span>21</span><small>℃</small></p>\
            <p><span>21</span> <small>℃</small></p>\
            <p><em><strong>Deep</strong>Grid</em> \
            <strong>v<span>1</span>.<span>2</span></strong> \
            on <em>December</em> <strong>29</strong>, 2026 \
            (<span>2026</span>-<em>12</em>-<span>29</span>)</p>\
            <p><em>Hello</em> <strong>world</strong>! \
            <em>Keep </em><strong>space</strong></p>\
            <p><span>17</span><span>24</span></p></body>";
        assert_eq!(
            super::static_html(inline).unwrap(),
            "21℃\n21 ℃\nDeepGrid v1.2 on December 29, 2026 (2026-12-29)\n\
             Hello world! Keep space\n17 24"
        );
        let separated = "<body><p>21</p><p>℃</p>\
            <table><tr><td>18</td><td>℃</td></tr>\
            <tr><td>https://a.test</td><td>/x</td></tr></table>\
            <p><span>19</span><br><small>℃</small></p>\
            <p><span>20</span><span hidden>secret</span><small>℃</small></p>\
            <p><span>22</span><span aria-hidden='true'>x</span><small>℃</small></p>\
            <p><span>https://b.test</span><script>x()</script><span>/y</span></p>\
            <p><span>23</span><x-slot></x-slot><small>℃</small></p></body>";
        assert_eq!(
            super::static_html(separated).unwrap(),
            "21\n℃\n18\n℃\nhttps://a.test\n/x\n19\n℃\n20\n℃\n22\n℃\n\
             https://b.test\n/y\n23\n℃"
        );
        let deep = format!(
            "<body>{}21{}<small>℃</small></body>",
            "<span>".repeat(256),
            "</span>".repeat(256)
        );
        assert_eq!(super::static_html(&deep).unwrap(), "21℃");
    }

    #[test]
    fn static_html_preserves_preformatted_code_and_excludes_hidden() {
        let html = concat!(
            "<title>skip</title><body>",
            "<p><span>21</span><small>℃</small></p>",
            "<pre><code>\n",
            "  <span>fn</span> <span>demo</span>() {\n",
            "    <span>let</span> x = <span>1</span>;\n",
            "\n",
            "    <span>a</span><br>    <span>b</span>\n",
            "    <span>left</span><span hidden>secret</span>",
            "<span>right</span>\n",
            "    <span>u</span><span aria-hidden='true'>h</span>",
            "<span>v</span>\n",
            "    <span>p</span><script>evil()</script>",
            "<style>.s{}</style><span>q</span>\n",
            "  }\n",
            "</code></pre>",
            "<pre><div>  d1</div><div>  d2</div></pre>",
            "<p><span>17</span><span>24</span></p></body>",
        );
        assert_eq!(
            super::static_html(html).unwrap(),
            concat!(
                "21℃\n",
                "  fn demo() {\n",
                "    let x = 1;\n",
                "\n",
                "    a\n",
                "    b\n",
                "    left\n",
                "right\n",
                "    u\n",
                "v\n",
                "    p\n",
                "q\n",
                "  }\n",
                "  d1\n",
                "  d2\n",
                "17 24",
            )
        );
        assert_eq!(
            super::static_html(
                "<body><p>ok</p><pre>  \n  </pre><p>end</p></body>"
            )
            .unwrap(),
            "ok\nend"
        );
        for blank in [
            "<body><pre>   \n\t\n  </pre></body>",
            "<body><pre><code>  </code><br><span>\t</span></pre></body>",
            "<body><pre><span hidden>secret</span>  \n </pre></body>",
        ] {
            assert!(super::static_html(blank).is_err(), "{blank}");
        }
    }
}
