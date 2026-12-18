//! Catalog lookups used by the tools and by the host session switch.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use flowy_agent_core::ToolExecutionResult;
use flowy_creation::{
    BRIEF_CHAR_BUDGET, BindFault, CatalogFault, CatalogGuard, OpusWork,
    load_brief_sources, load_catalog, render_brief,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpusBinding {
    pub opus_id: String,
    pub folder: String,
    pub session_id: Option<String>,
}

#[must_use]
pub fn catalog_path(data_root: &Path) -> PathBuf {
    data_root.join("creation").join("catalog.json")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MentionSwitch {
    Stay,
    Open,
    Occupied,
}

#[must_use]
pub fn mention_switch(bound: Option<&str>, requested: &str) -> MentionSwitch {
    match bound {
        Some(current) if current == requested => MentionSwitch::Stay,
        Some(_) => MentionSwitch::Occupied,
        None => MentionSwitch::Open,
    }
}

pub fn session_opus(
    catalog_path: &Path,
    session_id: &str,
) -> Result<Option<String>, &'static str> {
    let catalog = load_catalog(catalog_path).map_err(storage_key)?;
    Ok(catalog
        .bound_to(session_id)
        .map(|work| work.opus_id().to_string()))
}

pub fn lookup_opus(
    catalog_path: &Path,
    opus_id: &str,
) -> Result<Option<OpusBinding>, &'static str> {
    let catalog = load_catalog(catalog_path).map_err(storage_key)?;
    Ok(catalog
        .works()
        .iter()
        .find(|work| work.opus_id() == opus_id)
        .map(binding_from))
}

pub fn bind_session(
    catalog_path: &Path,
    opus_id: &str,
    session_id: &str,
) -> Result<(), &'static str> {
    let mut guard = CatalogGuard::open(catalog_path).map_err(storage_key)?;
    guard
        .catalog_mut()
        .bind_session(opus_id, session_id)
        .map_err(bind_key)?;
    guard.commit().map_err(storage_key)
}

pub fn unbind_deleted_session(
    catalog_path: &Path,
    session_id: &str,
) -> Result<bool, CatalogFault> {
    if !flowy_core::fs::metadata(catalog_path).is_ok_and(|meta| meta.is_file())
    {
        return Ok(false);
    }
    let mut guard = CatalogGuard::open(catalog_path)?;
    let cleared = guard.catalog_mut().unbind_session(session_id);
    if cleared {
        guard.commit()?;
    }
    Ok(cleared)
}

#[must_use]
pub fn bound_session_brief(
    catalog_path: &Path,
    session_id: &str,
) -> Option<String> {
    let catalog = load_catalog(catalog_path).ok()?;
    let work = catalog.bound_to(session_id)?;
    let folder = PathBuf::from(work.folder());
    let body = if flowy_core::fs::metadata(&folder).is_err() {
        "目录缺失".to_string()
    } else {
        let sources = load_brief_sources(&folder);
        render_brief(&sources, BRIEF_CHAR_BUDGET)
    };
    let mut brief = format!("[OpusBrief]\n{body}");
    let db = flowy_production::studios_dir(catalog_path)
        .join(format!("{}.sqlite", work.opus_id()));
    if let Ok(store) = flowy_production::ProductionStore::open(&db, &folder)
        && let Ok(wakes) = store.pending_wakes()
        && !wakes.is_empty()
    {
        brief.push_str("\n[ProductionWake]\n");
        for wake in wakes {
            let _ = writeln!(
                brief,
                "ready={} attention={}",
                wake.ready, wake.attention
            );
        }
    }
    Some(brief)
}

pub fn require_session(
    session_id: Option<&str>,
) -> Result<&str, Box<ToolExecutionResult>> {
    session_id.ok_or_else(|| {
        Box::new(ToolExecutionResult::error(
            "missing_session",
            "the tool has no session id",
        ))
    })
}

pub fn bound_folder(
    catalog_path: &Path,
    session_id: &str,
) -> Result<PathBuf, Box<ToolExecutionResult>> {
    let catalog = load_catalog(catalog_path).map_err(|error| {
        Box::new(ToolExecutionResult::error("catalog", error.to_string()))
    })?;
    let Some(work) = catalog.bound_to(session_id) else {
        return Err(Box::new(ToolExecutionResult::error(
            "unbound",
            "this session has no opus",
        )));
    };
    let folder = PathBuf::from(work.folder());
    if flowy_core::fs::metadata(&folder).is_err() {
        return Err(Box::new(ToolExecutionResult::error(
            "missing_folder",
            "the opus folder is missing",
        )));
    }
    Ok(folder)
}

fn binding_from(work: &OpusWork) -> OpusBinding {
    OpusBinding {
        opus_id: work.opus_id().to_string(),
        folder: work.folder().to_string(),
        session_id: work.session_id().map(str::to_string),
    }
}

fn storage_key(_error: CatalogFault) -> &'static str {
    "notice.session_storage_failed"
}

const fn bind_key(error: BindFault) -> &'static str {
    match error {
        BindFault::SessionOccupied => "creation.session_has_opus",
        BindFault::OpusOccupied => "creation.opus_occupied",
        BindFault::UnknownOpus => "creation.opus_missing",
        BindFault::Empty => "notice.agent_failed",
    }
}
