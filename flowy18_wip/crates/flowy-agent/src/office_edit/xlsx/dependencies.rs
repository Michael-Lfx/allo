//! Only build a reverse index for workbooks needing preservation. A bounded
//! expansion also covers empty cells, including future append destinations.
use std::collections::{BTreeMap, BTreeSet};

use super::{Cell, Failure, Pos, Sheets, address, position};
use crate::verify::ooxml_spreadsheet_checks::static_refs::{
    EDGE_BUDGET, is_median, references,
};
use serde_json::json;

type Key = (usize, Pos);
#[derive(Default)]
pub(super) struct Graph {
    readers: BTreeMap<Key, Vec<Key>>,
    preserved: BTreeSet<Key>,
}

fn failure(code: &str, sheet: &str, pos: Pos) -> Failure {
    let mut f = Failure::blocked(code, "report_limitation");
    if let Failure::Blocked(v) = &mut f {
        v["issues"][0]["sheet"] = json!(sheet);
        v["issues"][0]["cell"] = json!(address(pos));
    }
    f
}

pub(super) fn required(sheets: &Sheets) -> bool {
    sheets.values().any(|s| {
        s.cells
            .values()
            .any(|c| matches!(c,Cell::Formula(expr,_) if is_median(expr)))
    })
}

impl Graph {
    pub(super) fn source(
        sheets: &Sheets,
        computed: &[(String, String, super::Scalar)],
    ) -> Result<Self, Failure> {
        // Never start from a stale or missing cache, even on a precedent.
        for (sheet, cell, n) in computed {
            let p = position(cell)?;
            if !matches!(sheets[sheet].cells.get(&p),Some(Cell::Formula(_,Some(c))) if c==n)
            {
                return Err(failure("UNVERIFIED_SOURCE_CACHE", sheet, p));
            }
        }
        let mut graph = Self::default();
        graph.index(sheets, true)?;
        Ok(graph)
    }

    fn index(&mut self, sheets: &Sheets, source: bool) -> Result<(), Failure> {
        // Edits cannot rename, add or remove sheets. IDs are stable across both views.
        let ids: BTreeMap<_, _> = sheets
            .keys()
            .enumerate()
            .map(|(i, n)| (n.to_ascii_lowercase(), i))
            .collect();
        let mut remaining = EDGE_BUDGET;
        for (id, (name, s)) in sheets.iter().enumerate() {
            for (&pos, cell) in &s.cells {
                let Cell::Formula(expr, _) = cell else {
                    continue;
                };
                let invalid =
                    || failure("INCOMPLETE_FORMULA_DEPENDENCIES", name, pos);
                let refs = references(name, expr, &mut remaining)
                    .ok_or_else(invalid)?;
                let key = (id, pos);
                if refs.preserve {
                    if source {
                        self.preserved.insert(key);
                    } else if !self.preserved.contains(&key)
                        || s.changes.contains(&pos)
                    {
                        return Err(failure(
                            "PRESERVE_ONLY_FORMULA",
                            name,
                            pos,
                        ));
                    }
                }
                for area in refs.areas {
                    let sheet = *ids.get(&area.sheet).ok_or_else(invalid)?;
                    for pos in area.positions() {
                        self.readers.entry((sheet, pos)).or_default().push(key);
                    }
                }
            }
        }
        Ok(())
    }

    fn closure(&self, mut reached: BTreeSet<Key>) -> BTreeSet<Key> {
        let mut queue: Vec<_> = reached.iter().copied().collect();
        while let Some(key) = queue.pop() {
            if let Some(readers) = self.readers.get(&key) {
                for &reader in readers {
                    if reached.insert(reader) {
                        queue.push(reader);
                    }
                }
            }
        }
        reached
    }

    pub(super) fn check(mut self, sheets: &Sheets) -> Result<usize, Failure> {
        // Add to the old graph so removing an old edge cannot hide an impact.
        self.index(sheets, false)?;
        let changed = sheets
            .values()
            .enumerate()
            .flat_map(|(id, s)| s.changes.iter().map(move |&p| (id, p)))
            .collect();
        let impacted = self.closure(changed);
        let protected = self.closure(self.preserved.clone());
        if let Some(&(id, p)) = protected.intersection(&impacted).next() {
            let name =
                sheets.keys().nth(id).ok_or("missing dependency sheet")?;
            return Err(failure("PRESERVED_FORMULA_AFFECTED", name, p));
        }
        Ok(self.preserved.len())
    }
}
