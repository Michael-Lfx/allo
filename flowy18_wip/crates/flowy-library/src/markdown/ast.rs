//! Owned Markdown AST types and bounded thread-local LRU parse cache.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use pulldown_cmark::{
    Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag,
};

pub(super) const MAX_BYTES: usize = 64 * 1024;
pub(super) const MAX_EVENTS: usize = 4096;
const MAX_DEPTH: usize = 32;
pub(super) const MAX_CACHED_DOCS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OwnedCodeBlockKind {
    Indented,
    Fenced(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum OwnedTag {
    Paragraph,
    Heading { level: HeadingLevel },
    BlockQuote,
    CodeBlock(OwnedCodeBlockKind),
    List(Option<u64>),
    Item,
    Table(Vec<Alignment>),
    TableHead,
    TableRow,
    TableCell,
    Emphasis,
    Strong,
    Strikethrough,
    Link { dest_url: String },
    Image,
    Other,
}

impl OwnedTag {
    pub(super) fn from_tag(tag: Tag<'_>) -> Self {
        match tag {
            Tag::Paragraph => Self::Paragraph,
            Tag::Heading { level, .. } => Self::Heading { level },
            Tag::BlockQuote(_) => Self::BlockQuote,
            Tag::CodeBlock(kind) => Self::CodeBlock(match kind {
                CodeBlockKind::Indented => OwnedCodeBlockKind::Indented,
                CodeBlockKind::Fenced(info) => {
                    OwnedCodeBlockKind::Fenced(info.into_string())
                }
            }),
            Tag::List(start) => Self::List(start),
            Tag::Item => Self::Item,
            Tag::Table(alignments) => Self::Table(alignments),
            Tag::TableHead => Self::TableHead,
            Tag::TableRow => Self::TableRow,
            Tag::TableCell => Self::TableCell,
            Tag::Emphasis => Self::Emphasis,
            Tag::Strong => Self::Strong,
            Tag::Strikethrough => Self::Strikethrough,
            Tag::Link { dest_url, .. } => Self::Link {
                dest_url: dest_url.into_string(),
            },
            Tag::Image { .. } => Self::Image,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum OwnedNode {
    Element(OwnedTag, Vec<Self>),
    Text(String),
    InlineCode(String),
    TaskMarker(bool),
    Break,
    Rule,
}

#[derive(Clone)]
pub(super) struct CachedDoc {
    pub(super) hash: u64,
    options: Options,
    bytes: usize,
    pub(super) source: Arc<str>,
    ast: Option<Arc<[OwnedNode]>>,
}

#[derive(Default)]
pub(super) struct AstCache {
    pub(super) entries: VecDeque<CachedDoc>,
}

impl AstCache {
    pub(super) fn hash_source(source: &str) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        source.hash(&mut hasher);
        hasher.finish()
    }

    pub(super) fn get_or_parse(
        &mut self,
        source: &str,
    ) -> Option<Arc<[OwnedNode]>> {
        if source.len() > MAX_BYTES {
            return None;
        }
        let hash = Self::hash_source(source);
        if let Some(pos) = self.entries.iter().position(|entry| {
            entry.options == options()
                && entry.hash == hash
                && entry.source.as_ref() == source
        }) {
            if pos != 0 {
                let entry = self.entries.remove(pos)?;
                self.entries.push_front(entry);
            }
            return self.entries.front()?.ast.clone();
        }
        let ast: Option<Arc<[OwnedNode]>> = parse(source).map(Arc::from);
        const CACHE_BYTES: usize = 16 * 1024 * 1024;
        let bytes =
            source.len() + ast.as_deref().map_or(0, super::cache::retained);
        if bytes > CACHE_BYTES {
            return ast;
        }
        let mut total =
            bytes + self.entries.iter().map(|entry| entry.bytes).sum::<usize>();
        while self.entries.len() >= MAX_CACHED_DOCS || total > CACHE_BYTES {
            let Some(old) = self.entries.pop_back() else {
                break;
            };
            total -= old.bytes;
        }
        self.entries.push_front(CachedDoc {
            hash,
            options: options(),
            bytes,
            source: Arc::from(source),
            ast: ast.clone(),
        });
        ast
    }
}

thread_local! {
    static AST_CACHE: RefCell<AstCache> = RefCell::new(AstCache::default());
}

pub(super) fn parse_cached(source: &str) -> Option<Arc<[OwnedNode]>> {
    AST_CACHE.with(|cache| cache.borrow_mut().get_or_parse(source))
}

pub(super) fn parse(source: &str) -> Option<Vec<OwnedNode>> {
    if source.len() > MAX_BYTES {
        return None;
    }
    parse_events(Parser::new_ext(source, options()))
}

pub(super) fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
}

pub(super) fn parse_events<'a>(
    events: impl Iterator<Item = Event<'a>>,
) -> Option<Vec<OwnedNode>> {
    let mut nodes = Vec::new();
    let mut stack: Vec<(OwnedTag, Vec<OwnedNode>)> = Vec::new();
    for (index, event) in events.enumerate() {
        if index >= MAX_EVENTS {
            return None;
        }
        let node = match event {
            Event::Start(tag) => {
                if stack.len() == MAX_DEPTH {
                    return None;
                }
                stack.push((OwnedTag::from_tag(tag), Vec::new()));
                continue;
            }
            Event::End(_) => {
                let (tag, children) = stack.pop()?;
                OwnedNode::Element(tag, children)
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                OwnedNode::Text(text.into_string())
            }
            Event::Code(code) => OwnedNode::InlineCode(code.into_string()),
            Event::SoftBreak => OwnedNode::Text(" ".to_owned()),
            Event::HardBreak => OwnedNode::Break,
            Event::Rule => OwnedNode::Rule,
            Event::TaskListMarker(checked) => OwnedNode::TaskMarker(checked),
            _ => continue,
        };
        stack
            .last_mut()
            .map_or(&mut nodes, |(_, inside)| inside)
            .push(node);
    }
    stack.is_empty().then_some(nodes)
}
