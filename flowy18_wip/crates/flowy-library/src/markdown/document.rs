//! Split only at parser-confirmed top-level boundaries. Keep one parser for
//! the suffix so reference definitions and container continuation still work.
use super::ast::{self, OwnedNode, OwnedTag};
use super::inline::table_col_widths;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::{ops::Range, rc::Rc};

pub(super) const BLOCK_BYTES: usize = 16 * 1024;
pub(super) const MAX_DOCUMENT: usize = 4 * 1024 * 1024;
const MAX_BLOCKS: usize = 8192;

#[derive(Clone)]
pub(super) struct Block {
    pub range: Range<usize>,
    pub nodes: Rc<[OwnedNode]>,
    pub widths: Vec<f32>,
    pub bytes: usize,
}

impl Block {
    fn new(range: Range<usize>, nodes: Option<Vec<OwnedNode>>) -> Self {
        let nodes = nodes.unwrap_or_default();
        let widths = match nodes.as_slice() {
            [OwnedNode::Element(OwnedTag::Table(cols), rows)] => {
                table_col_widths(rows, cols.len())
            }
            _ => Vec::new(),
        };
        Self {
            bytes: super::cache::retained(&nodes)
                + widths.capacity() * size_of::<f32>(),
            range,
            nodes: nodes.into(),
            widths,
        }
    }
}

type Events<'a> = pulldown_cmark::OffsetIter<'a>;

/// Oversized containers fail locally. Drain to the matching end even after
/// exhausting the event budget, so nested markup never leaks into siblings.
fn collect_node<'a>(
    first: Event<'a>,
    events: &mut Events<'a>,
) -> Option<Vec<OwnedNode>> {
    let mut depth = usize::from(matches!(first, Event::Start(_)));
    let mut batch = vec![first];
    while depth > 0 {
        let (event, _) = events.next()?;
        match &event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        if batch.len() <= ast::MAX_EVENTS {
            batch.push(event);
        }
    }
    ast::parse_events(batch.into_iter())
}

/// A table can exceed the document event limit even with tiny cells.
/// Charge the event budget per row and preserve the original alignments.
fn table(
    cols: Vec<pulldown_cmark::Alignment>,
    events: &mut Events<'_>,
) -> Option<Vec<OwnedNode>> {
    let mut rows = Vec::new();
    let mut valid = true;
    loop {
        let (event, _) = events.next()?;
        if matches!(event, Event::End(TagEnd::Table)) {
            return valid.then(|| {
                vec![OwnedNode::Element(OwnedTag::Table(cols), rows)]
            });
        }
        let row = collect_node(event, events);
        if valid
            && rows.len() < MAX_BLOCKS
            && rows.len().saturating_mul(cols.len()) < 65536
            && let Some(row) = row
        {
            rows.extend(row);
        } else {
            valid = false;
        }
    }
}

pub(super) fn parse_suffix(
    source: &str,
    offset: usize,
    blocks: &mut Vec<Block>,
) {
    if source.len() > MAX_DOCUMENT {
        // Keep complete structures before the budget boundary. The final
        // parsed block may continue beyond the cut, so include it in the
        // selectable tail instead of guessing its closing delimiter.
        let end = source.floor_char_boundary(MAX_DOCUMENT);
        parse_suffix(&source[..end], offset, blocks);
        let start = blocks.pop().map_or(offset, |last| last.range.start);
        blocks.push(Block::new(start..source.len(), None));
        return;
    }
    let mut events =
        Parser::new_ext(&source[offset..], ast::options()).into_offset_iter();
    while let Some((event, range)) = events.next() {
        let start = offset + range.start;
        let end = offset + range.end;
        if blocks.len() >= MAX_BLOCKS {
            blocks.push(Block::new(start..source.len(), None));
            break;
        }
        let nodes = match event {
            Event::Start(Tag::Table(cols)) => table(cols, &mut events),
            Event::Start(Tag::CodeBlock(kind)) => {
                // Coalesce parser text events without keeping an event per code line.
                let mut code = String::new();
                for (part, _) in events.by_ref() {
                    match part {
                        Event::Text(text) => code.push_str(&text),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                Some(vec![OwnedNode::Element(
                    OwnedTag::from_tag(Tag::CodeBlock(kind)),
                    vec![OwnedNode::Text(code)],
                )])
            }
            other => collect_node(other, &mut events),
        };
        blocks.push(Block::new(start..end, nodes));
    }
}
