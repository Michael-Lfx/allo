//! Deliverable table synchronization, structural evolution, and per-clause fact scoping.

use std::collections::{BTreeMap, BTreeSet};

use flowy_agent_core::{
    ObjectVerifyState, RequiredDeliverable, TrackedObject, TrackedObjectKind,
    WorkContract,
};

use super::super::contract::{
    BriefContract, extract_date_fact, extract_quote_fact, is_rename_prompt,
};
use super::anchor_locator::{
    clause_is_untouched_marker, has_all_objects_scope_cue,
    has_demonstrative_ambiguity_cue, match_clause_deliverables,
    refresh_anchor_summaries, split_clauses,
};
use super::{
    ResolveOutcome, build_disambiguation_card, ensure_objects_seeded,
    next_object_id, write_confirmed_overrides,
};

pub(super) struct EvolvedStructure {
    pub(super) required_items: Vec<RequiredDeliverable>,
    pub(super) inherited_min_slides: Option<usize>,
    pub(super) pinned_facts: BTreeMap<String, String>,
}

fn sync_objects_with_required_items(
    objects: &mut Vec<TrackedObject>,
    required_items: &[RequiredDeliverable],
    pinned_facts: &BTreeMap<String, String>,
) {
    // Drop deliverable objects whose item was explicitly revoked.
    objects.retain(|obj| {
        if obj.kind == TrackedObjectKind::Record {
            return true;
        }
        required_items.iter().any(|req| {
            req.extension.eq_ignore_ascii_case(&obj.extension)
                && match (&req.filename, &obj.filename) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    (None | Some(_), None) => true,
                    (None, Some(_)) => false,
                }
        })
    });
    // Upgrade generic objects or append newly introduced deliverables.
    for req in required_items {
        let exists = objects.iter().any(|obj| {
            obj.kind == TrackedObjectKind::Deliverable
                && obj.extension.eq_ignore_ascii_case(&req.extension)
                && match (&obj.filename, &req.filename) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    (None, None) => true,
                    _ => false,
                }
        });
        if exists {
            continue;
        }
        if let Some(new_name) = req.filename.as_deref()
            && let Some(generic) = objects.iter_mut().find(|obj| {
                obj.kind == TrackedObjectKind::Deliverable
                    && obj.filename.is_none()
                    && obj.extension.eq_ignore_ascii_case(&req.extension)
            })
        {
            generic.filename = Some(new_name.to_owned());
            continue;
        }
        let id = next_object_id(objects, &format!("obj-{}", req.extension));
        objects.push(TrackedObject {
            object_id: id,
            kind: TrackedObjectKind::Deliverable,
            filename: req.filename.clone(),
            extension: req.extension.clone(),
            anchor_summary: String::new(),
            overrides: BTreeMap::new(),
            verify_state: ObjectVerifyState::Unverified,
        });
    }
    refresh_anchor_summaries(objects, pinned_facts);
}

pub(super) fn evolve_deliverable_structure(
    prev: &WorkContract,
    prompt: &str,
    delta: &BriefContract,
    objects: &mut Vec<TrackedObject>,
) -> EvolvedStructure {
    let mut required_items = prev.required_items.clone();
    let is_rename = is_rename_prompt(prompt);
    let prompt_lower = prompt.to_ascii_lowercase();
    let mut inherited_min_slides = prev.min_slides;

    let revoke_xlsx = [
        "不用做报价表",
        "不需要报价表",
        "不要报价表",
        "去掉报价表",
        "删除报价表",
        "不用做excel",
        "不需要excel",
        "不需要xlsx",
        "去掉excel",
        "去掉表格",
        "只做ppt",
        "只要ppt",
        "only ppt",
    ]
    .iter()
    .any(|cue| prompt_lower.contains(cue));
    let revoke_pptx =
        ["不用做ppt", "不需要ppt", "去掉ppt", "no ppt", "no slides"]
            .iter()
            .any(|cue| prompt_lower.contains(cue));
    let revoke_docx = ["不用做word", "不需要word", "不需要docx", "去掉word"]
        .iter()
        .any(|cue| prompt_lower.contains(cue));

    for item in &delta.required_items {
        if is_rename && let Some(new_name) = item.filename.as_deref() {
            if let Some(slot) = required_items.iter_mut().find(|existing| {
                existing.extension.eq_ignore_ascii_case(&item.extension)
                    && existing.filename.as_deref().is_some_and(|old| {
                        !old.eq_ignore_ascii_case(new_name)
                            && prompt_lower.contains(&old.to_ascii_lowercase())
                    })
            }) {
                let old_name = slot.filename.clone();
                *slot = item.clone();
                if let Some(old_name) = old_name
                    && let Some(obj) = objects.iter_mut().find(|o| {
                        o.kind == TrackedObjectKind::Deliverable
                            && o.filename.as_deref().is_some_and(|f| {
                                f.eq_ignore_ascii_case(&old_name)
                            })
                    })
                {
                    obj.filename.clone_from(&item.filename);
                }
                continue;
            }
            let same_ext_indices: Vec<usize> = required_items
                .iter()
                .enumerate()
                .filter_map(|(idx, existing)| {
                    existing
                        .extension
                        .eq_ignore_ascii_case(&item.extension)
                        .then_some(idx)
                })
                .collect();
            if same_ext_indices.len() == 1 {
                let old_name =
                    required_items[same_ext_indices[0]].filename.clone();
                required_items[same_ext_indices[0]] = item.clone();
                if let Some(obj) = objects.iter_mut().find(|o| {
                    o.kind == TrackedObjectKind::Deliverable
                        && o.extension.eq_ignore_ascii_case(&item.extension)
                        && (old_name.is_none() || o.filename == old_name)
                }) {
                    obj.filename.clone_from(&item.filename);
                }
                continue;
            }
        }
        let duplicate = required_items.iter().any(|existing| {
            existing.extension.eq_ignore_ascii_case(&item.extension)
                && match (&existing.filename, &item.filename) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    (None, None) => true,
                    _ => false,
                }
        });
        if !duplicate {
            if item.filename.is_some()
                && let Some(slot) = required_items.iter_mut().find(|e| {
                    e.filename.is_none()
                        && e.extension.eq_ignore_ascii_case(&item.extension)
                })
            {
                *slot = item.clone();
            } else {
                required_items.push(item.clone());
            }
        }
    }
    if revoke_xlsx {
        required_items.retain(|existing| {
            !existing.extension.eq_ignore_ascii_case("xlsx")
                && !existing.extension.eq_ignore_ascii_case("csv")
        });
    }
    if revoke_pptx {
        required_items.retain(|existing| {
            !existing.extension.eq_ignore_ascii_case("pptx")
        });
        inherited_min_slides = None;
    }
    if revoke_docx {
        required_items.retain(|existing| {
            !existing.extension.eq_ignore_ascii_case("docx")
        });
    }

    let mut pinned_facts = prev.pinned_facts.clone();
    if [
        "去掉日期",
        "去掉具体日期",
        "删除日期",
        "不需要日期",
        "不用日期",
        "不要日期",
        "remove date",
        "no date",
    ]
    .iter()
    .any(|cue| prompt_lower.contains(cue))
    {
        pinned_facts.remove("date");
        for obj in objects.iter_mut() {
            if obj.kind == TrackedObjectKind::Deliverable {
                obj.overrides.remove("date");
            }
        }
    }
    if [
        "去掉报价",
        "删除报价",
        "不需要报价",
        "不要报价",
        "remove quote",
        "no price",
    ]
    .iter()
    .any(|cue| prompt_lower.contains(cue))
    {
        pinned_facts.remove("quote");
        for obj in objects.iter_mut() {
            if obj.kind == TrackedObjectKind::Deliverable {
                obj.overrides.remove("quote");
            }
        }
    }

    sync_objects_with_required_items(objects, &required_items, &pinned_facts);
    EvolvedStructure {
        required_items,
        inherited_min_slides,
        pinned_facts,
    }
}

pub(super) fn apply_scoped_facts_or_disambiguate(
    prev: &WorkContract,
    prompt: &str,
    delta: BriefContract,
    structure: EvolvedStructure,
    mut objects: Vec<TrackedObject>,
    now_ms: u64,
) -> ResolveOutcome {
    let EvolvedStructure {
        required_items,
        inherited_min_slides,
        mut pinned_facts,
    } = structure;
    let deliverable_count = objects
        .iter()
        .filter(|obj| obj.kind == TrackedObjectKind::Deliverable)
        .count();

    let clauses = split_clauses(prompt);
    let mut clause_targets: BTreeSet<String> = BTreeSet::new();
    let mut targeted_by_key: BTreeMap<&'static str, BTreeSet<String>> =
        BTreeMap::new();
    let mut unscoped_facts: BTreeMap<String, String> = BTreeMap::new();

    for clause in &clauses {
        if clause_is_untouched_marker(clause) {
            continue;
        }
        let clause_quote = extract_quote_fact(clause);
        let clause_date = extract_date_fact(clause);
        if clause_quote.is_none() && clause_date.is_none() {
            continue;
        }
        let targets = match_clause_deliverables(clause, &objects);
        if targets.is_empty() {
            if let Some(q) = clause_quote {
                unscoped_facts.insert("quote".to_owned(), q);
            }
            if let Some(d) = clause_date {
                unscoped_facts.insert("date".to_owned(), d);
            }
            continue;
        }
        for target_id in targets {
            clause_targets.insert(target_id.clone());
            if clause_quote.is_some() {
                targeted_by_key
                    .entry("quote")
                    .or_default()
                    .insert(target_id.clone());
            }
            if clause_date.is_some() {
                targeted_by_key
                    .entry("date")
                    .or_default()
                    .insert(target_id.clone());
            }
            if let Some(obj) =
                objects.iter_mut().find(|o| o.object_id == target_id)
            {
                write_confirmed_overrides(
                    obj,
                    clause_quote.as_deref(),
                    clause_date.as_deref(),
                    now_ms,
                );
            }
        }
    }

    for (key, value) in delta.pinned_facts {
        if !targeted_by_key.contains_key(key.as_str())
            && !unscoped_facts.contains_key(&key)
        {
            unscoped_facts.insert(key, value);
        }
    }

    let same_ext_duplicates = {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for obj in &objects {
            if obj.kind == TrackedObjectKind::Deliverable {
                *counts
                    .entry(obj.extension.to_ascii_lowercase())
                    .or_insert(0) += 1;
            }
        }
        counts.values().any(|&count| count >= 2)
    };
    let ambiguous = !unscoped_facts.is_empty()
        && deliverable_count >= 2
        && !has_all_objects_scope_cue(prompt)
        && (has_demonstrative_ambiguity_cue(prompt) || same_ext_duplicates);

    if ambiguous {
        let mut persisted_snapshot = prev.clone();
        persisted_snapshot.objects = ensure_objects_seeded(prev);
        refresh_anchor_summaries(
            &mut persisted_snapshot.objects,
            &persisted_snapshot.pinned_facts,
        );
        return ResolveOutcome::Ambiguous {
            card: build_disambiguation_card(
                &persisted_snapshot,
                prompt,
                now_ms,
            ),
            used_llm: false,
        };
    }

    let has_unscoped_facts = !unscoped_facts.is_empty();
    for (key, value) in unscoped_facts {
        let explicitly_targeted = targeted_by_key.get(key.as_str());
        pinned_facts.insert(key.clone(), value);
        for obj in &mut objects {
            if obj.kind == TrackedObjectKind::Deliverable
                && explicitly_targeted
                    .is_none_or(|ids| !ids.contains(&obj.object_id))
            {
                obj.overrides.remove(&key);
            }
        }
    }

    refresh_anchor_summaries(&mut objects, &pinned_facts);
    let target_object_ids: Vec<String> =
        if clause_targets.is_empty() || has_unscoped_facts {
            objects
                .iter()
                .filter(|o| o.kind == TrackedObjectKind::Deliverable)
                .map(|o| o.object_id.clone())
                .collect()
        } else {
            clause_targets.into_iter().collect()
        };

    let work = WorkContract {
        revision: prev.revision.saturating_add(1).max(1),
        min_slides: delta.min_slides.or(inherited_min_slides),
        required_items,
        pinned_facts,
        objects,
        goal_capability: prev.goal_capability.clone(),
    };
    ResolveOutcome::Resolved {
        contract: BriefContract::from_work_contract(&work),
        target_object_ids,
        used_llm: false,
    }
}
