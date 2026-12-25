//! Pure UI state types, validation rules, and formatting helpers for local memory management.

use std::fmt;

use chrono::{Local, TimeZone as _};
use flowy_memory::{
    MAX_CONTACT_ORG_CHARS, MAX_ITEM_BODY_CHARS, MAX_ITEM_TITLE_CHARS,
    MAX_SOURCE_EXCERPT_CHARS, MAX_SUBJECT_NAME_CHARS, ManageScope,
    MemoryCategory, MemoryError, MemoryHistoryEntry, MemoryItem, MemorySubject,
    MemoryUsageOutcome, MemoryUsageRecord, SubjectKind,
};

use crate::i18n::I18n;

/// Container width breakpoint (in logical px via `PrepaintBounds`) below which
/// Matters and Contacts switch from side-by-side split view to single-column step-in.
pub(super) const NARROW_LAYOUT_BREAKPOINT: f32 = 700.0;

/// Active top-level flat view inside Memory Management.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MemoryTab {
    #[default]
    SelfTab,
    Matters,
    Contacts,
}

/// Active dropdown menu anchored to a `SelectField` inside Memory Management or its modals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) enum MemoryPicker {
    #[default]
    None,
    ContactScope,
    EditorSubject,
    EditorScope,
}

impl MemoryPicker {
    #[must_use]
    pub(in crate::app) const fn scope(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::ContactScope => Some("memory-contact-scope-menu"),
            Self::EditorSubject => Some("memory-editor-subject-menu"),
            Self::EditorScope => Some("memory-editor-scope-menu"),
        }
    }

    #[must_use]
    pub(in crate::app) const fn anchor_id(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::ContactScope => Some("memory-contact-scope-select"),
            Self::EditorSubject => Some("memory-editor-subject-select"),
            Self::EditorScope => Some("memory-editor-scope-select"),
        }
    }
}

/// Classified storage/query error for honest user feedback and retry guidance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemoryLoadErrorKind {
    IncompatibleDb,
    Busy,
    Generic,
}

impl MemoryLoadErrorKind {
    #[must_use]
    pub(super) const fn from_error(err: &MemoryError) -> Self {
        match err {
            MemoryError::UnsupportedSchemaVersion { .. }
            | MemoryError::InvalidSchema { .. }
            | MemoryError::InvalidDatabaseFile { .. } => Self::IncompatibleDb,
            MemoryError::BusyTimeout => Self::Busy,
            MemoryError::Validation { .. }
            | MemoryError::InvalidScope { .. }
            | MemoryError::NotFound
            | MemoryError::Conflict { .. }
            | MemoryError::ServiceClosed
            | MemoryError::Io(_)
            | MemoryError::Sqlite(_) => Self::Generic,
        }
    }

    #[must_use]
    pub(super) const fn message_key(self) -> &'static str {
        match self {
            Self::IncompatibleDb => "memory.load_error_incompatible",
            Self::Busy => "memory.load_error_busy",
            Self::Generic => "memory.load_error_generic",
        }
    }
}

/// Explicit loading / ready / error state for the active memory list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MemoryLoadState {
    #[default]
    Idle,
    Loading,
    /// Reopening the same scope while its previous list is still visible.
    Refreshing,
    Ready,
    Error(MemoryLoadErrorKind),
}

/// Transient feedback banner shown at the top of the Memory Management page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MemoryPageBanner {
    SubjectConflict { current_rev: i64 },
    NotFoundRefreshed,
    CleanupCompleted,
    Error(&'static str),
}

/// Form validation or save error displayed inside memory item / subject modals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemoryFormError {
    TitleEmpty,
    TitleTooLong,
    BodyEmpty,
    BodyTooLong,
    NulForbidden,
    SubjectRequired,
    GlobalConfirmRequired,
    NameEmpty,
    NameTooLong,
    OrgTooLong,
    SourceMatterUnavailable,
    SourceContextChanged,
    ExcerptTooLong,
    SaveFailed,
}

impl MemoryFormError {
    #[must_use]
    pub(super) fn message(self, i18n: &I18n) -> String {
        match self {
            Self::TitleEmpty => i18n.t("memory.validation_title_empty"),
            Self::TitleTooLong => {
                let max = MAX_ITEM_TITLE_CHARS.to_string();
                i18n.tf("memory.validation_title_too_long", &[("max", &max)])
            }
            Self::BodyEmpty => i18n.t("memory.validation_body_empty"),
            Self::BodyTooLong => {
                let max = MAX_ITEM_BODY_CHARS.to_string();
                i18n.tf("memory.validation_body_too_long", &[("max", &max)])
            }
            Self::NulForbidden => i18n.t("memory.validation_nul_forbidden"),
            Self::SubjectRequired => {
                i18n.t("memory.validation_subject_required")
            }
            Self::GlobalConfirmRequired => {
                i18n.t("memory.validation_global_confirm_required")
            }
            Self::NameEmpty => i18n.t("memory.validation_name_empty"),
            Self::NameTooLong => {
                let max = MAX_SUBJECT_NAME_CHARS.to_string();
                i18n.tf("memory.validation_name_too_long", &[("max", &max)])
            }
            Self::OrgTooLong => {
                let max = MAX_CONTACT_ORG_CHARS.to_string();
                i18n.tf("memory.validation_org_too_long", &[("max", &max)])
            }
            Self::SourceMatterUnavailable => {
                i18n.t("memory.source_matter_unavailable")
            }
            Self::SourceContextChanged => {
                i18n.t("memory.source_context_changed")
            }
            Self::ExcerptTooLong => {
                let max = MAX_SOURCE_EXCERPT_CHARS.to_string();
                i18n.tf("memory.excerpt_too_long", &[("max", &max)])
            }
            Self::SaveFailed => i18n.t("memory.save_failed"),
        }
    }
}

/// Target owner kind selected in Add Memory modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemoryEditorTargetKind {
    SelfSubject,
    Matter,
    Contact,
}

/// Create vs immutable-scope Edit mode for the Memory Item modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MemoryEditorMode {
    Create,
    Edit {
        item_id: String,
        scope: ManageScope,
        expected_rev: i64,
        subject_kind: SubjectKind,
        subject_name: String,
        matter_id: Option<String>,
    },
}

/// Load state for fetching the latest database item after an optimistic-lock edit collision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ConflictLatestState {
    Loading,
    Loaded(MemoryItem),
    Deleted,
    Error,
}

/// Preserved draft conflict banner state when an optimistic-lock edit collides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConflictResolutionState {
    pub(super) expected_rev: i64,
    pub(super) current_rev: i64,
    pub(super) latest: ConflictLatestState,
}

/// Verified direct plain-text chat message attached to an open Create modal (in-memory only).
#[derive(Clone)]
pub(super) struct EditorChatSource {
    pub(super) agent: flowy_agent::AgentHandle,
    pub(super) session_id: String,
    pub(super) message_id: String,
    pub(super) raw_text: String,
    pub(super) sha256: [u8; 32],
    pub(super) service_epoch: u64,
    pub(super) bound_matter_id: Option<String>,
    pub(super) keep_source_excerpt: bool,
    pub(super) source_matter_unavailable: bool,
}

impl EditorChatSource {
    pub(super) fn check_excerpt_eligible(&self) -> Result<(), MemoryFormError> {
        if self.raw_text.contains('\0') {
            return Err(MemoryFormError::NulForbidden);
        }
        if self.raw_text.trim().is_empty() {
            return Err(MemoryFormError::BodyEmpty);
        }
        if self.raw_text.chars().count() > MAX_SOURCE_EXCERPT_CHARS {
            return Err(MemoryFormError::ExcerptTooLong);
        }
        Ok(())
    }
}

impl fmt::Debug for EditorChatSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorChatSource")
            .field("session_id", &self.session_id)
            .field("message_id", &self.message_id)
            .field("raw_text_len", &self.raw_text.len())
            .field("service_epoch", &self.service_epoch)
            .field("bound_matter_id", &self.bound_matter_id)
            .field("keep_source_excerpt", &self.keep_source_excerpt)
            .field("source_matter_unavailable", &self.source_matter_unavailable)
            .finish_non_exhaustive()
    }
}

/// Active state for the Add / Edit Memory Item modal.
#[derive(Clone)]
pub(super) struct MemoryEditorState {
    pub(super) mode: MemoryEditorMode,
    pub(super) target_kind: MemoryEditorTargetKind,
    pub(super) subject_id: Option<String>,
    pub(super) matter_id: Option<String>,
    pub(super) category: MemoryCategory,
    pub(super) global_contact_confirmed: bool,
    pub(super) chat_source: Option<EditorChatSource>,
    pub(super) verifying_scope: bool,
    pub(super) initial_title: String,
    pub(super) initial_body: String,
    pub(super) initial_category: MemoryCategory,
    pub(super) initial_target_kind: MemoryEditorTargetKind,
    pub(super) initial_subject_id: Option<String>,
    pub(super) initial_matter_id: Option<String>,
    pub(super) inputs_touched: bool,
    pub(super) saving: bool,
    pub(super) error: Option<MemoryFormError>,
    pub(super) conflict: Option<ConflictResolutionState>,
}

impl fmt::Debug for MemoryEditorState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryEditorState")
            .field("mode", &self.mode)
            .field("target_kind", &self.target_kind)
            .field("subject_id", &self.subject_id)
            .field("matter_id", &self.matter_id)
            .field("category", &self.category)
            .field("chat_source", &self.chat_source)
            .field("verifying_scope", &self.verifying_scope)
            .field("initial_title_len", &self.initial_title.len())
            .field("initial_body_len", &self.initial_body.len())
            .field("inputs_touched", &self.inputs_touched)
            .field("saving", &self.saving)
            .field("error", &self.error)
            .field("conflict", &self.conflict)
            .finish_non_exhaustive()
    }
}

/// Active state for the Create / Rename Matter or Contact modal.
#[derive(Clone, Debug)]
pub(super) struct MemorySubjectEditorState {
    pub(super) kind: SubjectKind,
    pub(super) editing: Option<(String, i64)>,
    pub(super) initial_name: String,
    pub(super) initial_org: String,
    pub(super) inputs_touched: bool,
    pub(super) saving: bool,
    pub(super) error: Option<MemoryFormError>,
    pub(super) conflict_rev: Option<i64>,
}

/// Expandable read-only revision history load state inside Memory Detail modal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum HistoryLoadState {
    #[default]
    Collapsed,
    Loading,
    Loaded(Vec<MemoryHistoryEntry>),
    Error,
}

/// Expandable read-only local `memory_usage` load state inside Memory Detail modal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum UsageLoadState {
    #[default]
    Collapsed,
    Loading,
    Loaded(Vec<MemoryUsageRecord>),
    Error,
}

#[must_use]
pub(super) fn usage_outcome_label(
    outcome: MemoryUsageOutcome,
    i18n: &I18n,
) -> String {
    match outcome {
        MemoryUsageOutcome::Unknown => i18n.t("memory.usage_outcome_unknown"),
        MemoryUsageOutcome::NotSent => i18n.t("memory.usage_outcome_not_sent"),
        MemoryUsageOutcome::Rejected => i18n.t("memory.usage_outcome_rejected"),
        MemoryUsageOutcome::Answered => i18n.t("memory.usage_outcome_answered"),
    }
}

/// Active state for the Memory Detail modal.
#[derive(Clone)]
pub(super) struct MemoryDetailState {
    pub(super) scope: ManageScope,
    pub(super) item_id: String,
    pub(super) include_archived: bool,
    pub(super) subject_archived: bool,
    pub(super) loading: bool,
    pub(super) item: Option<MemoryItem>,
    pub(super) source_excerpt: Option<String>,
    pub(super) not_found: bool,
    pub(super) error: Option<&'static str>,
    pub(super) status_busy: bool,
    pub(super) history: HistoryLoadState,
    pub(super) usage: UsageLoadState,
}

impl fmt::Debug for MemoryDetailState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryDetailState")
            .field("scope", &self.scope)
            .field("item_id", &self.item_id)
            .field("include_archived", &self.include_archived)
            .field("subject_archived", &self.subject_archived)
            .field("loading", &self.loading)
            .field("has_item", &self.item.is_some())
            .field(
                "source_excerpt_len",
                &self.source_excerpt.as_ref().map(String::len),
            )
            .field("not_found", &self.not_found)
            .field("error", &self.error)
            .field("status_busy", &self.status_busy)
            .finish_non_exhaustive()
    }
}

/// Active state for the stacked Forget Confirmation modal.
#[derive(Clone, Debug)]
pub(super) struct MemoryForgetState {
    pub(super) scope: ManageScope,
    pub(super) item_id: String,
    pub(super) title: String,
    pub(super) expected_rev: i64,
    pub(super) include_archived: bool,
    pub(super) has_source_excerpt: bool,
    pub(super) busy: bool,
    pub(super) error: Option<&'static str>,
}

/// Editor modal underneath the stacked Unsaved-Changes Discard confirmation modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiscardReturnTarget {
    ItemEditor,
    SubjectEditor,
}

#[must_use]
pub(super) fn category_label(category: MemoryCategory, i18n: &I18n) -> String {
    match category {
        MemoryCategory::Redline => i18n.t("memory.cat_redline"),
        MemoryCategory::Preference => i18n.t("memory.cat_preference"),
        MemoryCategory::Fact => i18n.t("memory.cat_fact"),
        MemoryCategory::Note => i18n.t("memory.cat_note"),
    }
}

#[must_use]
pub(super) fn format_timestamp_ms(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map_or_else(String::new, |dt| dt.format("%Y-%m-%d %H:%M").to_string())
}

/// Returns the trailing 8-char stable id suffix only when another subject of
/// the same kind in `pool` collides on visible name (and optional non-empty org
/// for contacts).
#[must_use]
pub(super) fn subject_disambiguation_suffix(
    subject: &MemorySubject,
    pool: &[&MemorySubject],
) -> Option<String> {
    let org = subject.contact_org.as_deref().filter(|o| !o.is_empty());
    let duplicated = pool.iter().any(|other| {
        other.id != subject.id
            && other.kind == subject.kind
            && other.name == subject.name
            && (subject.kind != SubjectKind::Contact
                || other.contact_org.as_deref().filter(|o| !o.is_empty())
                    == org)
    });
    duplicated
        .then(|| flowy_studio::ports::short_id(&subject.id))
        .filter(|suffix| !suffix.is_empty())
}

#[must_use]
pub(super) fn subject_subtitle(
    subject: &MemorySubject,
    disambiguation_suffix: Option<&str>,
) -> Option<String> {
    let org = subject.contact_org.as_deref().filter(|o| !o.is_empty());
    match (org, disambiguation_suffix) {
        (Some(org), Some(suffix)) => Some(format!("{org} · {suffix}")),
        (Some(org), None) => Some(org.to_owned()),
        (None, Some(suffix)) => Some(suffix.to_owned()),
        (None, None) => None,
    }
}

#[must_use]
pub(super) fn disambiguated_matter_name_by_id(
    matters: &[MemorySubject],
    matter_id: &str,
) -> Option<String> {
    let target = matters.iter().find(|subject| subject.id == matter_id)?;
    let pool: Vec<&MemorySubject> = matters
        .iter()
        .filter(|m| !m.archived || m.id == matter_id)
        .collect();
    Some(match subject_disambiguation_suffix(target, &pool) {
        Some(suffix) => format!("{} · {suffix}", target.name),
        None => target.name.clone(),
    })
}

#[must_use]
pub(super) fn scope_label_for_item(
    subject_kind: SubjectKind,
    subject_name: &str,
    matter_id: Option<&str>,
    matters: &[MemorySubject],
    i18n: &I18n,
) -> String {
    match subject_kind {
        SubjectKind::SelfSubject => i18n.t("memory.scope_self_global"),
        SubjectKind::Matter => {
            let name = matter_id
                .and_then(|id| disambiguated_matter_name_by_id(matters, id))
                .unwrap_or_else(|| subject_name.to_owned());
            i18n.tf("memory.scope_matter_named", &[("name", name.as_str())])
        }
        SubjectKind::Contact => match matter_id {
            None => i18n
                .tf("memory.scope_contact_global", &[("name", subject_name)]),
            Some(mid) => {
                let matter = disambiguated_matter_name_by_id(matters, mid)
                    .unwrap_or_else(|| mid.to_owned());
                i18n.tf(
                    "memory.scope_contact_in_matter",
                    &[("matter", matter.as_str()), ("contact", subject_name)],
                )
            }
        },
    }
}

pub(super) fn validate_item_draft(
    title: &str,
    body: &str,
) -> Result<(String, String), MemoryFormError> {
    if title.contains('\0') || body.contains('\0') {
        return Err(MemoryFormError::NulForbidden);
    }
    let trimmed_title = title.trim();
    if trimmed_title.is_empty() {
        return Err(MemoryFormError::TitleEmpty);
    }
    if trimmed_title.chars().count() > MAX_ITEM_TITLE_CHARS {
        return Err(MemoryFormError::TitleTooLong);
    }
    let trimmed_body = body.trim();
    if trimmed_body.is_empty() {
        return Err(MemoryFormError::BodyEmpty);
    }
    if body.chars().count() > MAX_ITEM_BODY_CHARS {
        return Err(MemoryFormError::BodyTooLong);
    }
    Ok((trimmed_title.to_owned(), body.to_owned()))
}

pub(super) fn validate_subject_draft(
    kind: SubjectKind,
    name: &str,
    org: &str,
) -> Result<(String, Option<String>), MemoryFormError> {
    if name.contains('\0') || org.contains('\0') {
        return Err(MemoryFormError::NulForbidden);
    }
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err(MemoryFormError::NameEmpty);
    }
    if trimmed_name.chars().count() > MAX_SUBJECT_NAME_CHARS {
        return Err(MemoryFormError::NameTooLong);
    }
    let contact_org = if kind == SubjectKind::Contact {
        let trimmed_org = org.trim();
        if trimmed_org.is_empty() {
            None
        } else if trimmed_org.chars().count() > MAX_CONTACT_ORG_CHARS {
            return Err(MemoryFormError::OrgTooLong);
        } else {
            Some(trimmed_org.to_owned())
        }
    } else {
        None
    };
    Ok((trimmed_name.to_owned(), contact_org))
}
