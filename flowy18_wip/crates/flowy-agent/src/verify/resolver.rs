//! Multi-object work-contract resolution facade, proposal/record isolation,
//! and deterministic disambiguation (`最终方案.md` §12.5 A2).

mod anchor_locator;
mod table_extractor;

#[cfg(test)]
mod llm_probe_tests;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_agent_core::{
    DisambiguationOption, FactEntry, FactStatus, ObjectVerifyState,
    PendingCard, TrackedObject, TrackedObjectKind, WorkContract,
};

use self::anchor_locator::{
    format_anchor_summary, is_proposal_or_record_prompt,
    refresh_anchor_summaries,
};
use self::table_extractor::{
    apply_scoped_facts_or_disambiguate, evolve_deliverable_structure,
};
use super::contract::{BriefContract, extract_date_fact, extract_quote_fact};

/// Output of resolving a user prompt against an optional existing [`WorkContract`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveOutcome {
    /// Unambiguous contract update ready to freeze & dispatch.
    Resolved {
        contract: BriefContract,
        target_object_ids: Vec<String>,
        used_llm: bool,
    },
    /// Ambiguous multi-object mutation requiring user disambiguation before starting a worker.
    Ambiguous { card: PendingCard, used_llm: bool },
}

/// Populate initial [`TrackedObject`] entries for a fresh [`BriefContract`].
pub(in crate::verify) fn build_initial_objects(
    contract: &BriefContract,
) -> Vec<TrackedObject> {
    let mut objects = Vec::with_capacity(contract.required_items.len());
    for (idx, item) in contract.required_items.iter().enumerate() {
        let object_id = format!("obj-{}-{}", item.extension, idx + 1);
        let mut obj = TrackedObject {
            object_id,
            kind: TrackedObjectKind::Deliverable,
            filename: item.filename.clone(),
            extension: item.extension.clone(),
            anchor_summary: String::new(),
            overrides: BTreeMap::new(),
            verify_state: ObjectVerifyState::Unverified,
        };
        obj.anchor_summary =
            format_anchor_summary(&obj, &contract.pinned_facts);
        objects.push(obj);
    }
    objects
}

fn ensure_objects_seeded(prev: &WorkContract) -> Vec<TrackedObject> {
    if !prev.objects.is_empty() {
        return prev.objects.clone();
    }
    let synthetic = BriefContract::from_work_contract(prev);
    build_initial_objects(&synthetic)
}

fn next_object_id(objects: &[TrackedObject], prefix: &str) -> String {
    let mut seq = objects.len() + 1;
    loop {
        let candidate = format!("{prefix}-{seq}");
        if !objects.iter().any(|obj| obj.object_id == candidate) {
            return candidate;
        }
        seq += 1;
    }
}

fn next_card_id(now_ms: u64) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("card-{now_ms}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn record_object_ids(objects: &[TrackedObject]) -> Vec<String> {
    objects
        .iter()
        .filter(|o| o.kind == TrackedObjectKind::Record)
        .map(|o| o.object_id.clone())
        .collect()
}

fn write_confirmed_overrides(
    obj: &mut TrackedObject,
    quote: Option<&str>,
    date: Option<&str>,
    now_ms: u64,
) {
    if let Some(quote) = quote {
        obj.overrides.insert(
            "quote".to_owned(),
            FactEntry {
                value: quote.to_owned(),
                status: FactStatus::Confirmed,
                updated_at_ms: now_ms,
            },
        );
    }
    if let Some(date) = date {
        obj.overrides.insert(
            "date".to_owned(),
            FactEntry {
                value: date.to_owned(),
                status: FactStatus::Confirmed,
                updated_at_ms: now_ms,
            },
        );
    }
}

/// Build a [`PendingCard::Disambiguation`] strictly from host-owned writable
/// deliverables (filtering out [`TrackedObjectKind::Record`]).
#[must_use]
pub fn build_disambiguation_card(
    contract: &WorkContract,
    prompt: &str,
    now_ms: u64,
) -> PendingCard {
    let options: Vec<DisambiguationOption> = contract
        .writable_deliverables()
        .into_iter()
        .map(|obj| {
            let summary = if obj.anchor_summary.is_empty() {
                format_anchor_summary(obj, &contract.pinned_facts)
            } else {
                obj.anchor_summary.clone()
            };
            DisambiguationOption {
                object_id: obj.object_id.clone(),
                label: obj.display_label(),
                anchor_summary: summary,
                extension: obj.extension.clone(),
            }
        })
        .collect();
    let preserved = contract
        .pinned_facts
        .get("quote")
        .map_or_default(|q| format!("（如 {q}）"));
    PendingCard::Disambiguation {
        card_id: next_card_id(now_ms),
        created_at_ms: now_ms,
        prompt: prompt.to_owned(),
        impact_boundary: format!("只改所选对象，其余保持原值{preserved}"),
        options,
        allow_multi: true,
        dispatch_receipt_id: None,
        submission: None,
    }
}

fn apply_record_proposal(
    prev: &WorkContract,
    prompt: &str,
    now_ms: u64,
) -> BriefContract {
    let mut objects = ensure_objects_seeded(prev);
    let mut proposal_overrides = BTreeMap::new();
    if let Some(quote) = extract_quote_fact(prompt) {
        proposal_overrides.insert(
            "quote".to_owned(),
            FactEntry {
                value: quote,
                status: FactStatus::PendingProposal,
                updated_at_ms: now_ms,
            },
        );
    }
    if let Some(date) = extract_date_fact(prompt) {
        proposal_overrides.insert(
            "date".to_owned(),
            FactEntry {
                value: date,
                status: FactStatus::PendingProposal,
                updated_at_ms: now_ms,
            },
        );
    }
    let summary: String = prompt.trim().chars().take(48).collect();
    if let Some(record) = objects
        .iter_mut()
        .find(|obj| obj.kind == TrackedObjectKind::Record)
    {
        record.overrides.extend(proposal_overrides);
        if !summary.is_empty() {
            record.anchor_summary = summary;
        }
    } else {
        let record_id = next_object_id(&objects, "record");
        objects.push(TrackedObject {
            object_id: record_id,
            kind: TrackedObjectKind::Record,
            filename: None,
            extension: "md".to_owned(),
            anchor_summary: if summary.is_empty() {
                "会议记录归档".to_owned()
            } else {
                summary
            },
            overrides: proposal_overrides,
            verify_state: ObjectVerifyState::Unverified,
        });
    }
    let mut contract = BriefContract::from_work_contract(prev);
    contract.objects = objects;
    contract
}

/// Deterministic contract evolution with multi-object isolation, proposal
/// guarding, and ambiguity detection (0ms fast-path).
#[must_use]
pub fn resolve_contract_sync(
    previous: Option<&WorkContract>,
    prompt: &str,
    reply_to_object_id: Option<&str>,
    now_ms: u64,
) -> ResolveOutcome {
    // 1. Meeting notes / pending proposals NEVER overwrite confirmed facts,
    // including when they arrive on the very first turn.
    if is_proposal_or_record_prompt(prompt) {
        let empty = WorkContract::default();
        let base = previous.unwrap_or(&empty);
        let contract = apply_record_proposal(base, prompt, now_ms);
        let record_ids = record_object_ids(&contract.objects);
        return ResolveOutcome::Resolved {
            contract,
            target_object_ids: record_ids,
            used_llm: false,
        };
    }

    let Some(prev) = previous else {
        let contract = BriefContract::from_brief(prompt);
        let targets: Vec<String> = contract
            .objects
            .iter()
            .filter(|o| o.kind == TrackedObjectKind::Deliverable)
            .map(|o| o.object_id.clone())
            .collect();
        return ResolveOutcome::Resolved {
            contract,
            target_object_ids: targets,
            used_llm: false,
        };
    };

    let mut objects = ensure_objects_seeded(prev);

    // 2. Explicit `reply_to_object_id` fast-path (0ms, fail-closed on invalid/Record ID).
    if let Some(target_id) = reply_to_object_id {
        let valid = objects.iter().any(|obj| {
            obj.object_id == target_id
                && obj.kind == TrackedObjectKind::Deliverable
        });
        let mut prev_seeded = prev.clone();
        prev_seeded.objects.clone_from(&objects);
        if !valid {
            refresh_anchor_summaries(
                &mut prev_seeded.objects,
                &prev_seeded.pinned_facts,
            );
            return ResolveOutcome::Ambiguous {
                card: build_disambiguation_card(&prev_seeded, prompt, now_ms),
                used_llm: false,
            };
        }
        if let Ok(contract) = apply_disambiguation_selection(
            &prev_seeded,
            prompt,
            &[target_id.to_owned()],
            now_ms,
        ) {
            return ResolveOutcome::Resolved {
                contract,
                target_object_ids: vec![target_id.to_owned()],
                used_llm: false,
            };
        }
    }

    // 3. Evolve structural deliverables, then apply per-object facts or park ambiguity.
    let delta = BriefContract::from_brief(prompt);
    let structure =
        evolve_deliverable_structure(prev, prompt, &delta, &mut objects);
    apply_scoped_facts_or_disambiguate(
        prev, prompt, delta, structure, objects, now_ms,
    )
}

/// Apply a user's explicit [`DisambiguationOption`] selection to `previous`,
/// mutating ONLY the selected `object_id`(s) and leaving every other object at
/// its original confirmed value.
pub fn apply_disambiguation_selection(
    previous: &WorkContract,
    prompt: &str,
    selected_object_ids: &[String],
    now_ms: u64,
) -> Result<BriefContract, &'static str> {
    apply_object_fact_updates(
        previous,
        selected_object_ids,
        extract_quote_fact(prompt),
        extract_date_fact(prompt),
        now_ms,
    )
}

fn apply_object_fact_updates(
    previous: &WorkContract,
    selected_object_ids: &[String],
    quote: Option<String>,
    date: Option<String>,
    now_ms: u64,
) -> Result<BriefContract, &'static str> {
    if selected_object_ids.is_empty() {
        return Err("notice.card_selection_empty");
    }
    let mut objects = ensure_objects_seeded(previous);
    for id in selected_object_ids {
        let valid = objects.iter().any(|obj| {
            obj.object_id == *id && obj.kind == TrackedObjectKind::Deliverable
        });
        if !valid {
            return Err("notice.card_selection_invalid");
        }
    }
    for target_id in selected_object_ids {
        if let Some(obj) =
            objects.iter_mut().find(|o| o.object_id == *target_id)
        {
            write_confirmed_overrides(
                obj,
                quote.as_deref(),
                date.as_deref(),
                now_ms,
            );
        }
    }
    refresh_anchor_summaries(&mut objects, &previous.pinned_facts);
    let work = WorkContract {
        revision: previous.revision.saturating_add(1).max(1),
        min_slides: previous.min_slides,
        required_items: previous.required_items.clone(),
        pinned_facts: previous.pinned_facts.clone(),
        objects,
        goal_capability: previous.goal_capability.clone(),
    };
    Ok(BriefContract::from_work_contract(&work))
}
