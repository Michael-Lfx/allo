//! Work contract, tracked objects, facts, and deliverable fulfillment matching.
//!
//! Owns session deliverable/object contract structs and matching logic; does
//! not touch disk persistence or session index state.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Classification of one tracked object inside a [`WorkContract`].
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TrackedObjectKind {
    #[default]
    Deliverable,
    Record,
}

/// Confirmation status of a fact bound to a tracked object.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum FactStatus {
    #[default]
    Confirmed,
    PendingProposal,
}

/// One factual entry attached to a tracked object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactEntry {
    pub value: String,
    #[serde(default)]
    pub status: FactStatus,
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// Verification status tracked per object inside a [`WorkContract`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ObjectVerifyState {
    #[default]
    Unverified,
    Passed {
        report_id: String,
        revision: u32,
    },
    Failed {
        report_id: String,
    },
    Overridden {
        report_id: String,
    },
}

/// One addressable object tracked within a session's [`WorkContract`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedObject {
    pub object_id: String,
    #[serde(default)]
    pub kind: TrackedObjectKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    pub extension: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anchor_summary: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, FactEntry>,
    #[serde(default)]
    pub verify_state: ObjectVerifyState,
}

impl TrackedObject {
    #[must_use]
    pub fn display_label(&self) -> String {
        self.filename
            .clone()
            .unwrap_or_else(|| format!("*.{}", self.extension))
    }
}

/// One required deliverable item expected by a work revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredDeliverable {
    /// Explicit filename when requested (e.g. `sample.pptx`), matched case-insensitively.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// Lowercase extension without leading dot (e.g. `pptx`, `xlsx`, `docx`, `pdf`, `csv`).
    pub extension: String,
}

impl RequiredDeliverable {
    #[must_use]
    pub fn label(&self) -> String {
        self.filename
            .clone()
            .unwrap_or_else(|| format!("*.{}", self.extension))
    }

    fn matches_receipt(&self, name: &str, key: &str) -> bool {
        let ext = Path::new(name).extension().and_then(|e| e.to_str());
        let Some(expected) = self.filename.as_deref() else {
            return ext
                .is_some_and(|e| e.eq_ignore_ascii_case(&self.extension));
        };
        if name.eq_ignore_ascii_case(expected) {
            return true;
        }
        if key.is_empty()
            || ext.map(str::to_ascii_lowercase).as_deref()
                != Some(self.extension.as_str())
        {
            return false;
        }
        let suffix = format!(".{}", self.extension);
        if key.to_ascii_lowercase().ends_with(&suffix) {
            key.eq_ignore_ascii_case(expected)
        } else {
            format!("{key}{suffix}").eq_ignore_ascii_case(expected)
        }
    }

    fn assign_receipt<'a>(
        &'a self,
        receipts: &[(&str, &str)],
        owners: &mut [Option<&'a Self>],
    ) -> bool {
        // Search for a free receipt before moving any earlier assignment.
        // Each visited receipt records who wants it and which slot they free.
        let mut pending = VecDeque::from([(self, None)]);
        let mut path = vec![None; receipts.len()];
        while let Some((req, from)) = pending.pop_front() {
            for (i, &(name, key)) in receipts.iter().enumerate() {
                if path[i].is_some() || !req.matches_receipt(name, key) {
                    continue;
                }
                path[i] = Some((req, from));
                if let Some(owner) = owners[i] {
                    pending.push_back((owner, Some(i)));
                    continue;
                }
                let mut slot = i;
                while let Some((claim, previous)) = path[slot] {
                    owners[slot] = Some(claim);
                    let Some(prev) = previous else { break };
                    slot = prev;
                }
                return true;
            }
        }
        false
    }
}

/// Host-owned, versioned work contract persisted on a session.
///
/// Inherited across follow-up revisions so narrow edits (such as "only update
/// the date") retain prior slide-count, required-deliverable, and pinned-fact
/// constraints until explicitly changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkContract {
    #[serde(default)]
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_items: Vec<RequiredDeliverable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_slides: Option<usize>,
    /// Factual values pinned from user briefs (e.g. `"quote"`, `"date"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pinned_facts: BTreeMap<String, String>,
    /// Multi-object deliverables and lightweight records with isolated overrides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<TrackedObject>,
    /// Tool whose successful result completes this task. A filename that
    /// appears only in the task instructions is not this predicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_capability: Option<String>,
}

/// Checks whether a deliverable name or key designates an internal scratch note.
///
/// Scratch artifacts (`_scratch_note.txt`, `_scratch*`) must never count
/// toward fulfilling a user deliverable contract or briefing report.
#[must_use]
pub fn is_scratch_deliverable_name(name: &str, key: &str) -> bool {
    let base = Path::new(name.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_else(|| name.trim())
        .to_ascii_lowercase();
    let key_lower = key.trim().to_ascii_lowercase();
    base.starts_with("_scratch")
        || base == "scratch_note.txt"
        || key_lower.starts_with("_scratch")
        || key_lower.starts_with("scratch-note")
        || key_lower.starts_with("scratch_note")
}

impl WorkContract {
    #[must_use]
    pub fn find_object(&self, object_id: &str) -> Option<&TrackedObject> {
        self.objects.iter().find(|obj| obj.object_id == object_id)
    }

    /// Writable deliverable objects (excludes read-only/archival [`TrackedObjectKind::Record`]).
    #[must_use]
    pub fn writable_deliverables(&self) -> Vec<&TrackedObject> {
        self.objects
            .iter()
            .filter(|obj| obj.kind == TrackedObjectKind::Deliverable)
            .collect()
    }

    /// Resolve effective confirmed facts for `object_id`: starts from session
    /// defaults (`pinned_facts`) and applies only [`FactStatus::Confirmed`]
    /// overrides from that object, ignoring [`FactStatus::PendingProposal`].
    #[must_use]
    pub fn confirmed_facts_for(
        &self,
        object_id: &str,
    ) -> BTreeMap<String, String> {
        let mut facts = self.pinned_facts.clone();
        if let Some(obj) = self.find_object(object_id) {
            for (key, entry) in &obj.overrides {
                if entry.status == FactStatus::Confirmed {
                    facts.insert(key.clone(), entry.value.clone());
                }
            }
        }
        facts
    }

    /// Resolve the best-matching writable deliverable for `artifact_path` and
    /// return its effective confirmed facts (falling back to session defaults).
    #[must_use]
    pub fn confirmed_facts_for_artifact(
        &self,
        artifact_path: &Path,
    ) -> BTreeMap<String, String> {
        let file_name = artifact_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !file_name.is_empty()
            && let Some(obj) = self.objects.iter().find(|obj| {
                obj.kind == TrackedObjectKind::Deliverable
                    && obj
                        .filename
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case(file_name))
            })
        {
            return self.confirmed_facts_for(&obj.object_id);
        }
        if let Some(ext) = artifact_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
        {
            let same_ext: Vec<&TrackedObject> = self
                .objects
                .iter()
                .filter(|obj| {
                    obj.kind == TrackedObjectKind::Deliverable
                        && obj.extension.eq_ignore_ascii_case(&ext)
                })
                .collect();
            if same_ext.len() == 1 {
                return self.confirmed_facts_for(&same_ext[0].object_id);
            }
        }
        self.pinned_facts.clone()
    }

    /// Return labels of required deliverables that are not satisfied by any
    /// distinct `(display_name, delivery_key)` pair in `delivered`.
    #[must_use]
    pub fn missing_deliverables(
        &self,
        delivered: &[(&str, &str)],
    ) -> Vec<String> {
        if self.required_items.is_empty() {
            return Vec::new();
        }
        let mut receipts: Vec<_> = delivered
            .iter()
            .copied()
            .filter(|(name, key)| !is_scratch_deliverable_name(name, key))
            .collect();
        receipts.sort_unstable();
        receipts.dedup();

        // Prefer exact names on ties, but allow later claims to reassign them.
        let mut owners = vec![None; receipts.len()];
        let mut pending = Vec::new();
        for req in &self.required_items {
            let Some(expected) = req.filename.as_deref() else {
                continue;
            };
            if let Some(i) =
                receipts.iter().zip(&owners).position(|((name, _), owner)| {
                    owner.is_none() && name.eq_ignore_ascii_case(expected)
                })
            {
                owners[i] = Some(req);
            } else {
                pending.push(req);
            }
        }
        pending.extend(
            self.required_items.iter().filter(|r| r.filename.is_none()),
        );
        pending
            .into_iter()
            .filter(|&req| !req.assign_receipt(&receipts, &mut owners))
            .map(RequiredDeliverable::label)
            .collect()
    }
}

#[cfg(test)]
#[path = "work_contract_tests.rs"]
mod tests;
