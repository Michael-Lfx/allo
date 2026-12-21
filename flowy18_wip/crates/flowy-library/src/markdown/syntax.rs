//! Conversation-only code colors. The parser checkpoint precedes the last
//! incomplete line, which can change meaning on every streaming append.
use super::runs::{Run, Scope};
use flowy_ui::ResolvedTheme;
use gpui::{App, HighlightStyle, IntoElement, RenderOnce, Window};
use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, LazyLock, Weak},
};
use two_face::re_exports::syntect::parsing::{
    ParseState, Scope as SyntaxScope, ScopeStack, SyntaxSet,
};

const BLOCK_LIMIT: usize = 256 * 1024;
const LINE_LIMIT: usize = 4096;
const TOKEN_LIMIT: usize = 32 * 1024;
static SYNTAXES: LazyLock<SyntaxSet> =
    LazyLock::new(two_face::syntax::extra_newlines);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Keyword,
    String,
    Comment,
    Function,
    Type,
    Constant,
}

impl Kind {
    fn style(self, theme: ResolvedTheme) -> HighlightStyle {
        let color = match self {
            Self::Keyword => theme.viz_purple_ink(),
            Self::String => theme.viz_green_ink(),
            Self::Comment => theme.muted(),
            Self::Function => theme.viz_blue_ink(),
            Self::Type => theme.viz_teal_ink(),
            Self::Constant => theme.viz_warn_ink(),
        };
        HighlightStyle {
            color: Some(color.into()),
            ..Default::default()
        }
    }
}

static RULES: LazyLock<Vec<(SyntaxScope, Kind)>> = LazyLock::new(|| {
    [
        ("comment", Kind::Comment),
        ("string", Kind::String),
        ("entity.name.function", Kind::Function),
        ("support.function", Kind::Function),
        ("variable.function", Kind::Function),
        ("entity.name.tag", Kind::Function),
        ("entity.name.type", Kind::Type),
        ("support.type", Kind::Type),
        ("support.class", Kind::Type),
        ("storage.type.primitive", Kind::Type),
        ("constant", Kind::Constant),
        ("keyword", Kind::Keyword),
        ("storage", Kind::Keyword),
    ]
    .into_iter()
    .filter_map(|(name, kind)| Some((SyntaxScope::new(name).ok()?, kind)))
    .collect()
});

fn language(tag: &str) -> &str {
    match tag {
        "pwsh" | "powershell" => "ps1",
        "shell" | "bash" | "zsh" => "sh",
        "typescript" => "ts",
        "javascript" => "js",
        "csharp" | "c#" => "cs",
        "c++" => "cpp",
        "yml" => "yaml",
        _ => tag,
    }
}

type Tokens = Vec<(Range<usize>, Kind)>;

#[derive(Clone)]
struct Cursor {
    parser: ParseState,
    stack: ScopeStack,
    offset: usize,
}

impl Cursor {
    fn line(&mut self, line: &str, tokens: &mut Tokens) -> Option<()> {
        let offset = self.offset;
        self.offset += line.len();
        if line.trim_end_matches(['\r', '\n']).len() > LINE_LIMIT {
            // A skipped line could contain a closing quote or comment delimiter.
            // Reset before the next line rather than carrying stale scopes.
            return None;
        }
        let ops = self.parser.parse_line(line, &SYNTAXES).ok()?;
        let mut start = 0;
        for (end, op) in ops
            .iter()
            .map(|(i, op)| (*i, Some(op)))
            .chain([(line.len(), None)])
        {
            if end > start
                && let Some(kind) =
                    self.stack.as_slice().iter().rev().find_map(|&s| {
                        RULES
                            .iter()
                            .find(|(prefix, _)| prefix.is_prefix_of(s))
                            .map(|rule| rule.1)
                    })
            {
                if let Some((last, previous)) = tokens.last_mut()
                    && *previous == kind
                    && last.end == offset + start
                    && last.start >= offset
                {
                    last.end = offset + end;
                } else {
                    if tokens.len() >= TOKEN_LIMIT {
                        return None;
                    }
                    tokens.push((offset + start..offset + end, kind));
                }
            }
            if let Some(op) = op {
                self.stack.apply(op).ok()?;
            }
            start = end;
        }
        Some(())
    }
}

struct Snapshot {
    tag: String,
    text: String,
    tokens: Tokens,
    stable: usize,
}

impl Snapshot {
    fn parse(
        tag: String,
        text: String,
        old: Option<(&Self, &Cursor)>,
    ) -> (Self, Option<Cursor>) {
        let mut result = Self {
            tag,
            text,
            tokens: Vec::new(),
            stable: 0,
        };
        let Some(syntax) = SYNTAXES.find_syntax_by_token(language(&result.tag))
        else {
            return (result, None);
        };
        let fresh = |offset| Cursor {
            parser: ParseState::new(syntax),
            stack: ScopeStack::new(),
            offset,
        };
        let mut cursor = fresh(0);
        if let Some((old, state)) = old
            && old.tag == result.tag
            && result.text.starts_with(&old.text[..state.offset])
        {
            cursor = state.clone();
            result.tokens.extend(
                old.tokens
                    .iter()
                    .take_while(|(r, _)| r.end <= cursor.offset)
                    .cloned(),
            );
        }
        for line in result.text[cursor.offset..].split_inclusive('\n') {
            let complete = line.ends_with('\n');
            let checkpoint = (!complete).then(|| cursor.clone());
            let before = result.tokens.len();
            if cursor.line(line, &mut result.tokens).is_none() {
                let exhausted = result.tokens.len() >= TOKEN_LIMIT;
                result.tokens.truncate(before);
                if exhausted {
                    result.stable = cursor.offset - line.len();
                    return (result, None);
                }
                cursor = fresh(cursor.offset);
            }
            if let Some(state) = checkpoint {
                result.stable = state.offset;
                return (result, Some(state));
            }
        }
        result.stable = cursor.offset;
        (result, Some(cursor))
    }
}

struct Request {
    tag: String,
    text: String,
    old: Option<Arc<Snapshot>>,
    reply: async_channel::Sender<Arc<Snapshot>>,
}

// Oniguruma capture regions are thread-affine. Only classifications cross
// the channel. Weak keys let unmounted messages release their source text.
fn worker(queue: async_channel::Receiver<Request>) {
    let mut states: VecDeque<(Weak<Snapshot>, Cursor)> = VecDeque::new();
    while let Ok(request) = queue.recv_blocking() {
        if request.reply.is_closed() {
            continue;
        }
        states.retain(|(key, _)| key.strong_count() > 0);
        let previous = request.old.as_deref().and_then(|old| {
            states
                .iter()
                .find(|(key, _)| std::ptr::eq(key.as_ptr(), old))
                .map(|(_, cursor)| (old, cursor))
        });
        let (snapshot, state) =
            Snapshot::parse(request.tag, request.text, previous);
        let ready = Arc::new(snapshot);
        if let Some(cursor) = state {
            if states.len() == 16 {
                states.pop_front();
            }
            states.push_back((Arc::downgrade(&ready), cursor));
        }
        let _ = request.reply.try_send(ready);
    }
}

static QUEUE: LazyLock<Option<async_channel::Sender<Request>>> =
    LazyLock::new(|| {
        let (tx, rx) = async_channel::bounded(16);
        std::thread::Builder::new()
            .name("markdown-syntax".into())
            .spawn(move || worker(rx))
            .ok()?;
        Some(tx)
    });

#[derive(Default)]
struct Cache {
    ready: Option<Arc<Snapshot>>,
    pending: Option<gpui::Task<()>>,
}

#[derive(IntoElement)]
pub(super) struct Code {
    pub scope: Scope,
    pub id: usize,
    pub text: String,
    pub language: String,
}

impl RenderOnce for Code {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut run = Run {
            scope: self.scope,
            id: self.id,
            text: self.text,
            styles: Vec::new(),
        };
        if self.language.is_empty()
            || run.text.is_empty()
            || run.text.len() > BLOCK_LIMIT
        {
            return run;
        }
        let tag = self.language.to_ascii_lowercase();
        let state =
            window.use_keyed_state(("code-syntax", self.id), cx, |_, _| {
                Cache::default()
            });
        let cache = state.read(cx);
        let previous = cache.ready.as_ref().filter(|s| s.tag == tag);
        let exact = previous.is_some_and(|s| s.text == run.text);
        if let Some(snapshot) = previous {
            let end = if exact {
                run.text.len()
            } else if run.text.starts_with(&snapshot.text[..snapshot.stable]) {
                snapshot.stable
            } else {
                0
            };
            run.styles = snapshot
                .tokens
                .iter()
                .take_while(|(range, _)| range.end <= end)
                .map(|(range, kind)| {
                    (range.clone(), kind.style(run.scope.theme))
                })
                .collect();
        }
        // Coalesce updates: one job per mounted block, then redraw with the
        // latest source. Stale snapshots can only paint a byte-identical prefix.
        if !exact && cache.pending.is_none() && !run.scope.frozen {
            let old = previous.cloned();
            let text = run.text.clone();
            let view = window.current_view();
            state.update(cx, |cache, cx| {
                cache.pending = Some(cx.spawn(async move |weak, cx| {
                    let Some(queue) = QUEUE.as_ref() else { return };
                    let (reply, response) = async_channel::bounded(1);
                    let request = Request {
                        tag,
                        text,
                        old,
                        reply,
                    };
                    // GPUI's deterministic test scheduler rejects external
                    // wakes. Exercise the same worker and wait on its channel
                    // before advancing the simulated UI clock in tests.
                    let ready = if cx.is_test() {
                        queue
                            .send_blocking(request)
                            .ok()
                            .and_then(|()| response.recv_blocking().ok())
                    } else if queue.send(request).await.is_ok() {
                        response.recv().await.ok()
                    } else {
                        None
                    };
                    let Some(ready) = ready else { return };
                    let _ = weak.update(cx, |cache, cx| {
                        cache.ready = Some(ready);
                        cache.pending = None;
                        App::notify(cx, view);
                    });
                }));
            });
        }
        run
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_ui::{ThemeMode, ThemeOptions};

    #[test]
    fn aliases_and_unknown_language() {
        for (tag, source) in [
            ("rust", "fn example() {}"),
            ("python", "print(42)"),
            ("typescript", "const n: number = 42"),
            ("tsx", "const v = <b>{42}</b>"),
            ("powershell", "$value = 42 # test"),
            ("pwsh", "$value = 42"),
            ("shell", "echo \"ok\""),
            ("json", "{\"value\":42}"),
        ] {
            let parsed = Snapshot::parse(tag.into(), source.into(), None).0;
            assert!(!parsed.tokens.is_empty(), "{tag}");
        }
        let (unknown, _) =
            Snapshot::parse("no-such-tag".into(), "fn f() {}".into(), None);
        assert_eq!(unknown.tokens, Tokens::new());
    }

    #[test]
    fn incremental_matches_full_after_append_tail_edit_and_rewrite() {
        let mut old = None;
        for text in [
            "/* 中文\ncon",
            "/* 中文\ncontinued */ let s = \"😀",
            "/* 中文\ncontinued */ let s = \"😀\";\n",
            "fn f() { let x = 42; }",
        ] {
            let (next, state) = Snapshot::parse(
                "rs".into(),
                text.to_owned(),
                old.as_ref().map(|(s, c)| (s, c)),
            );
            let full = Snapshot::parse("rs".into(), text.to_owned(), None).0;
            assert_eq!(next.tokens, full.tokens);
            for (range, _) in &next.tokens {
                assert!(text.get(range.clone()).is_some());
            }
            old = Some((next, state.unwrap()));
        }
    }

    #[test]
    fn long_line_is_plain_and_following_line_recovers() {
        let text =
            format!("/*\n{} */\nfn after() {{}}", "x".repeat(LINE_LIMIT));
        let parsed = Snapshot::parse("rs".into(), text.clone(), None).0;
        assert!(
            parsed
                .tokens
                .iter()
                .all(|(r, _)| r.end <= 3 || r.start > LINE_LIMIT)
        );
        assert!(
            parsed
                .tokens
                .iter()
                .any(|(r, k)| *k == Kind::Function
                    && &text[r.clone()] == "after")
        );
    }

    #[test]
    fn same_categories_resolve_both_themes() {
        let theme = |mode| {
            ResolvedTheme::resolve(
                ThemeOptions {
                    mode,
                    ..ThemeOptions::default()
                },
                false,
            )
        };
        let text = "fn greet() { let n = 42; let s = \"hello\"; } // test";
        let parsed = Snapshot::parse("rs".into(), text.into(), None).0;
        for kind in [
            Kind::Keyword,
            Kind::Function,
            Kind::Constant,
            Kind::String,
            Kind::Comment,
        ] {
            assert!(parsed.tokens.iter().any(|(_, k)| *k == kind));
            assert_ne!(
                kind.style(theme(ThemeMode::Light)),
                kind.style(theme(ThemeMode::Dark))
            );
        }
    }
}
