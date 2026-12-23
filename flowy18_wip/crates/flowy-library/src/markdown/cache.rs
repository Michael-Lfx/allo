//! Parsed documents only. A streaming lease is scoped to the GPUI message
//! element, which includes the host session, work ID and message row.
use super::{
    ast::{self, OwnedCodeBlockKind, OwnedNode, OwnedTag},
    document::{Block, parse_suffix},
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

const STREAMS: usize = 16;
const BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Lease(Rc<()>);
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = STREAMING.try_with(|cache| cache.borrow_mut().remove(&self.0));
    }
}
thread_local! {
    static STREAMING: RefCell<Cache> = RefCell::default();
    static SETTLED: RefCell<Cache> = RefCell::default();
}

// Charge vector capacity as well as the heap allocations owned by each
// populated node. Shared nodes are charged independently in each cache.
pub(super) fn retained(nodes: &[OwnedNode]) -> usize {
    std::mem::size_of_val(nodes) + nodes.iter().map(heap_bytes).sum::<usize>()
}

fn heap_bytes(node: &OwnedNode) -> usize {
    match node {
        OwnedNode::Text(text) | OwnedNode::InlineCode(text) => text.capacity(),
        OwnedNode::Element(tag, children) => {
            let extra = match tag {
                OwnedTag::Table(alignments) => {
                    alignments.capacity()
                        * size_of::<pulldown_cmark::Alignment>()
                }
                OwnedTag::Link { dest_url: text }
                | OwnedTag::CodeBlock(OwnedCodeBlockKind::Fenced(text)) => {
                    text.capacity()
                }
                _ => 0,
            };
            extra
                + retained(children)
                + (children.capacity() - children.len())
                    * size_of::<OwnedNode>()
        }
        _ => 0,
    }
}
struct Entry {
    owner: Rc<()>,
    hash: u64,
    options: pulldown_cmark::Options,
    source: String,
    blocks: Rc<[Block]>,
    bytes: usize,
}
#[derive(Default)]
struct Cache(VecDeque<Entry>);

impl Cache {
    fn remove(&mut self, owner: &Rc<()>) -> Option<Entry> {
        let pos = self.0.iter().position(|e| Rc::ptr_eq(&e.owner, owner))?;
        self.0.remove(pos)
    }
    fn insert(&mut self, entry: Entry, limit: usize) {
        if entry.bytes > BYTES {
            return;
        }
        let mut total =
            self.0.iter().map(|e| e.bytes).sum::<usize>() + entry.bytes;
        while self.0.len() >= limit || total > BYTES {
            let Some(last) = self.0.pop_back() else { break };
            total -= last.bytes;
        }
        self.0.push_front(entry);
    }
    fn get(
        &mut self,
        owner: &Rc<()>,
        source: &str,
        streaming: bool,
    ) -> Rc<[Block]> {
        let options = ast::options();
        // Live entries are identified by their lease, never by a content hash.
        let hash = if streaming {
            0
        } else {
            ast::AstCache::hash_source(source)
        };
        let limit = if streaming {
            STREAMS
        } else {
            ast::MAX_CACHED_DOCS
        };
        let old = if streaming {
            self.remove(owner)
        } else {
            self.0
                .iter()
                .position(|e| {
                    e.hash == hash && e.source == source && e.options == options
                })
                .and_then(|i| self.0.remove(i))
        };
        let mut blocks = Vec::new();
        let mut offset = 0;
        if let Some(mut entry) = old.filter(|e| e.options == options) {
            if entry.source == source {
                let result = entry.blocks.clone();
                self.0.push_front(entry);
                return result;
            }
            let append = source.len() <= super::document::MAX_DOCUMENT
                && source.starts_with(&entry.source);
            if append && append_code(&mut entry, source) {
                let result = entry.blocks.clone();
                self.insert(entry, limit);
                return result;
            }
            // Definitions can change earlier links. Revisit the last two nodes:
            // the final line can still become a list, Setext heading or table.
            let reuse = append && !source.contains('[');
            if reuse && let Some(updated) = append_table(&mut entry, source) {
                blocks = updated;
                offset = source.len();
            } else if reuse && entry.blocks.len() >= 3 {
                let keep = entry.blocks.len() - 2;
                offset = entry.blocks[keep].range.start;
                if source[..offset].ends_with('\n') {
                    blocks.extend_from_slice(&entry.blocks[..keep]);
                } else {
                    offset = 0;
                }
            }
        }
        if offset < source.len() {
            parse_suffix(source, offset, &mut blocks);
        }
        let blocks: Rc<[Block]> = blocks.into();
        let bytes = source.len()
            + size_of::<Entry>()
            + std::mem::size_of_val(&*blocks)
            + blocks.iter().map(|b| b.bytes).sum::<usize>();
        self.insert(
            Entry {
                owner: owner.clone(),
                hash,
                options,
                source: source.to_owned(),
                blocks: blocks.clone(),
                bytes,
            },
            limit,
        );
        blocks
    }
}

// Only extend a literal, unindented open fence. The previous parser output
// must exactly cover the raw body. Reparse on a potential closing fence,
// including a delimiter split between chunks, or on newline normalization.
fn append_code(entry: &mut Entry, source: &str) -> bool {
    let Some(last) = entry.blocks.last() else {
        return false;
    };
    let [
        OwnedNode::Element(
            OwnedTag::CodeBlock(OwnedCodeBlockKind::Fenced(_)),
            children,
        ),
    ] = last.nodes.as_ref()
    else {
        return false;
    };
    let [OwnedNode::Text(code)] = children.as_slice() else {
        return false;
    };
    let raw = &entry.source[last.range.clone()];
    let Some((header, body)) = raw.split_once('\n') else {
        return false;
    };
    let Some(marker @ (b'`' | b'~')) = header.bytes().next() else {
        return false;
    };
    let tail = &source[entry.source.len()..];
    if (last.range.start > 0
        && !entry.source[..last.range.start].ends_with('\n'))
        || last.range.end != entry.source.len()
        || body != code
        || entry.source.ends_with('\r')
        || tail.contains(['\r', '\0'])
        || body
            .rsplit_once('\n')
            .map_or(body, |(_, line)| line)
            .trim_start()
            .starts_with(char::from(marker))
        || tail.contains(char::from(marker))
    {
        return false;
    }
    let Some(blocks) = Rc::get_mut(&mut entry.blocks) else {
        return false;
    };
    let Some(block) = blocks.last_mut() else {
        return false;
    };
    let Some([OwnedNode::Element(_, nodes)]) = Rc::get_mut(&mut block.nodes)
    else {
        return false;
    };
    let [OwnedNode::Text(text)] = nodes.as_mut_slice() else {
        return false;
    };
    let old = text.capacity();
    text.push_str(tail);
    let added = text.capacity() - old;
    block.range.end = source.len();
    block.bytes += added;
    let old = entry.source.capacity();
    entry.source.push_str(tail);
    entry.bytes += added + (entry.source.capacity() - old);
    true
}

// Reparse the original two-line header with only the appended rows. Fall
// back to the normal parser for partial lines or a structural transition.
fn append_table(entry: &mut Entry, source: &str) -> Option<Vec<Block>> {
    let tail = source.strip_prefix(&entry.source)?;
    if !entry.source.ends_with('\n')
        || !tail.starts_with('|')
        || source.len() > super::document::MAX_DOCUMENT
    {
        return None;
    }
    let last = entry.blocks.last()?;
    if last.range.end != entry.source.len() || last.widths.is_empty() {
        return None;
    }
    let mut header = source[last.range.start..].split_inclusive('\n');
    let fragment = [header.next()?, header.next()?, tail].concat();
    let mut parsed = Vec::new();
    parse_suffix(&fragment, 0, &mut parsed);
    let [extra] = parsed.as_slice() else {
        return None;
    };
    let [OwnedNode::Element(OwnedTag::Table(_), fresh)] = extra.nodes.as_ref()
    else {
        return None;
    };
    if fresh.len() < 2 {
        return None;
    }
    let mut blocks = entry.blocks.to_vec();
    entry.blocks = Rc::default();
    let block = blocks.last_mut()?;
    let [OwnedNode::Element(OwnedTag::Table(columns), rows)] =
        Rc::make_mut(&mut block.nodes)
    else {
        return None;
    };
    let count = rows.len() + fresh.len() - 1;
    if count > 8192 || count.saturating_mul(columns.len()) > 65536 {
        return None;
    }
    let old_capacity = rows.capacity();
    rows.extend_from_slice(&fresh[1..]);
    block.bytes += retained(&fresh[1..])
        + (rows.capacity() - old_capacity) * size_of::<OwnedNode>();
    for (w, added) in block.widths.iter_mut().zip(&extra.widths) {
        *w = w.max(*added);
    }
    block.range.end = source.len();
    Some(blocks)
}

pub(super) fn load(
    lease: &Lease,
    source: &str,
    streaming: bool,
) -> Rc<[Block]> {
    if streaming {
        STREAMING.with(|cache| cache.borrow_mut().get(&lease.0, source, true))
    } else {
        STREAMING.with(|cache| cache.borrow_mut().remove(&lease.0));
        SETTLED.with(|cache| cache.borrow_mut().get(&lease.0, source, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streaming_partial_markdown_matches_fresh_parse_after_every_chunk() {
        let lease = Lease::default();
        let mut source = String::new();
        for chunk in [
            "# 标",
            "题\n\n**重",
            "点** 和 [行程](https://example.",
            "com)\n\n",
            "> 一段",
            "话\n\n- 第一点\n",
            "  - 第二点\n\n",
            "| 城市 | 价格 |\n",
            "|---|---|\n",
            "| 大理 |",
            " 500 |\n",
            "\n",
            "~~~rust\n",
            "let title = ",
            "\"行程\";\n",
            "~~",
            "~\n",
        ] {
            source.push_str(chunk);
            let live = load(&lease, &source, true);
            let mut reference = Vec::new();
            parse_suffix(&source, 0, &mut reference);
            assert_eq!(live.len(), reference.len(), "{source:?}");
            for (block, expected) in live.iter().zip(reference) {
                assert_eq!(block.range, expected.range);
                assert_eq!(block.nodes, expected.nodes, "{source:?}");
            }
        }
        // A closing fence excludes its trailing newline from the AST range.
        let live = load(&lease, &source, true);
        let settled = load(&lease, &source, false);
        assert_eq!(live.len(), settled.len());
        for (before, after) in live.iter().zip(settled.iter()) {
            assert_eq!(before.range, after.range);
            assert_eq!(before.nodes, after.nodes);
        }
        assert_eq!(&source[settled.last().unwrap().range.end..], "\n");
    }

    #[test]
    fn open_code_appends_in_place_and_reparses_closing_fences() {
        for fence in ["```", "~~~"] {
            let lease = Lease::default();
            let mut source =
                format!("# heading\n\n{fence}rust\nlet x = [1];\n");
            let initial = load(&lease, &source, true);
            let ptr = initial.last().unwrap().nodes.as_ptr();
            drop(initial);
            for (i, chunk) in
                ["let y = ", "2;\n", &fence[..1], &fence[1..], "\n# done"]
                    .iter()
                    .enumerate()
            {
                source.push_str(chunk);
                let live = load(&lease, &source, true);
                if i < 2 {
                    assert_eq!(ptr, live.last().unwrap().nodes.as_ptr());
                }
                let mut fresh = Vec::new();
                parse_suffix(&source, 0, &mut fresh);
                assert_eq!(live.len(), fresh.len());
                for (a, b) in live.iter().zip(fresh) {
                    assert_eq!(a.range, b.range);
                    assert_eq!(a.nodes, b.nodes);
                }
            }
        }
    }

    #[test]
    fn open_code_preserves_snapshots_and_normalizes_newlines() {
        let lease = Lease::default();
        let mut source = String::from("```\na\n");
        let snapshot = load(&lease, &source, true);
        for part in ["b", "\r", "\nc", "\n```\n", "text"] {
            source.push_str(part);
            let live = load(&lease, &source, true);
            let mut fresh = Vec::new();
            parse_suffix(&source, 0, &mut fresh);
            assert_eq!(live.len(), fresh.len());
            assert_eq!(live[0].nodes, fresh[0].nodes);
        }
        assert_eq!(snapshot[0].range.end, "```\na\n".len());
    }

    #[test]
    fn appended_rows_match_a_fresh_parse() {
        let owner = Lease::default();
        let header = "|a|b|\n|---|---|\n|1|2|\n";
        load(&owner, header, true);
        let text = format!("{header}|123456789012345|4|\n");
        let live = load(&owner, &text, true);
        let settled = load(&owner, &text, false);
        assert_eq!(live[0].nodes, settled[0].nodes);
        assert_eq!(live[0].widths, settled[0].widths);
    }
    #[test]
    fn byte_limit_evicts_before_count_and_skips_oversized_entries() {
        let mut cache = Cache::default();
        let owner = Rc::new(());
        let sample = |bytes| Entry {
            owner: owner.clone(),
            hash: 0,
            options: ast::options(),
            source: String::new(),
            blocks: Rc::default(),
            bytes,
        };
        cache.insert(sample(BYTES - 1), STREAMS);
        cache.insert(sample(2), STREAMS);
        assert_eq!(cache.0.len(), 1);
        assert_eq!(cache.0[0].bytes, 2);
        cache.insert(sample(BYTES + 1), STREAMS);
        assert_eq!(cache.0.len(), 1);
    }
    #[test]
    fn reuse_evict_rebuild_and_isolate() {
        let owner = Lease::default();
        let first = load(&owner, "# title\n\na\n\nb\n\nc", true);
        let second = load(&owner, "# title\n\na\n\nb\n\nchanged", true);
        assert!(Rc::ptr_eq(&first[0].nodes, &second[0].nodes));
        let other = Lease::default();
        let independent = load(&other, "# title\n\na\n\nb\n\nchanged", true);
        assert!(!Rc::ptr_eq(&independent[0].nodes, &second[0].nodes));
        let leases: Vec<_> =
            (0..STREAMS + 2).map(|_| Lease::default()).collect();
        for lease in &leases {
            load(lease, "x", true);
        }
        STREAMING.with(|c| assert_eq!(c.borrow().0.len(), STREAMS));
        let rebuilt = load(&owner, "# title\n\na\n\nb\n\nchanged", true);
        assert_eq!(second[0].nodes, rebuilt[0].nodes);
        assert!(!Rc::ptr_eq(&second[0].nodes, &rebuilt[0].nodes));
        let shorter = load(&owner, "# new", true);
        assert_eq!(shorter.len(), 1);
        assert_ne!(shorter[0].nodes, rebuilt[0].nodes);
        load(&owner, "# new", false);
        drop(leases);
        STREAMING.with(|c| assert!(c.borrow().0.is_empty()));
    }
}
