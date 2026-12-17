//! Strict deliverable scope isolation (`D06`) and preview-retention matching
//! for the right-hand [`crate::drawer::WorkbenchDrawer`].
//!
//! Work-scoped deliverables and related materials match strictly by stable
//! `artifact_id` or owning `work_id`, never by filename or basename.

use std::collections::HashSet;

use flowy_i18n::I18n;

use crate::feed::DeliverableItem;
use crate::library::LibraryItem;

/// Payload describing a single child Work deliverable scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkDrawerScope {
    pub root_session_id: String,
    pub work_id: String,
    pub title: String,
    pub delivered_artifact_ids: HashSet<String>,
    pub authorized_artifact_ids: HashSet<String>,
    pub workspace_files: Vec<DeliverableItem>,
}

/// Active deliverable scope rendered inside the right-hand workbench drawer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DrawerScope {
    /// Main Router conversation: displays recent deliverables plus the
    /// "Go to library" jump action.
    #[default]
    Router,
    /// Dedicated child Work session: displays strictly that work's deliverables
    /// and explicitly authorized related materials (boxed to keep `DrawerScope`
    /// compact in the default `Router` state).
    Work(Box<WorkDrawerScope>),
}

impl DrawerScope {
    #[must_use]
    pub fn as_work(&self) -> Option<&WorkDrawerScope> {
        match self {
            Self::Router => None,
            Self::Work(work) => Some(work.as_ref()),
        }
    }

    #[must_use]
    pub fn work_id(&self) -> Option<&str> {
        self.as_work().map(|work| work.work_id.as_str())
    }

    #[must_use]
    pub fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Router, Self::Router) => true,
            (Self::Work(left), Self::Work(right)) => {
                left.root_session_id == right.root_session_id
                    && left.work_id == right.work_id
            }
            _ => false,
        }
    }

    /// Guards against stale Work scope after sign-out, `clear_active`, or an
    /// external Router session switch that did not pass through
    /// `StudioPanel::open_work_in_main_stage`.
    #[must_use]
    pub fn matches_active_session(&self, active_session: Option<&str>) -> bool {
        match self {
            Self::Router => true,
            Self::Work(work) => {
                active_session.is_some_and(|sid| sid == work.root_session_id)
            }
        }
    }
}

/// Optional provenance attached to an open inline file preview so the user can
/// explicitly jump into revising that file's source work.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviewSourceMeta {
    pub artifact_id: Option<String>,
    pub source_root_session_id: Option<String>,
    pub source_work_id: Option<String>,
    pub source_work_title: Option<String>,
}

/// One-shot retention token armed strictly by an explicit "Continue editing"
/// click so a wide-mode switch to the source work keeps the exact same preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewKeepTarget {
    pub root_session_id: String,
    pub work_id: String,
    pub artifact_id: Option<String>,
    pub path: Option<String>,
}

/// Returns `true` only when `target` matches the destination work **and** the
/// currently open preview identity strictly by `artifact_id` (when either side
/// carries one) or by canonicalized full path when neither side has an
/// `artifact_id`. Never falls back to comparing basenames/filenames.
#[must_use]
pub fn matches_preview_for_keep(
    target: &PreviewKeepTarget,
    next_root_session_id: &str,
    next_work_id: &str,
    current_artifact_id: Option<&str>,
    current_path: Option<&str>,
) -> bool {
    if target.root_session_id != next_root_session_id
        || target.work_id != next_work_id
    {
        return false;
    }
    match (target.artifact_id.as_deref(), current_artifact_id) {
        (Some(expected_id), Some(actual_id)) => {
            !expected_id.trim().is_empty() && expected_id == actual_id
        }
        (Some(_), None) | (None, Some(_)) => false,
        (None, None) => {
            let (Some(expected_path), Some(actual_path)) =
                (target.path.as_deref(), current_path)
            else {
                return false;
            };
            let expected_key = crate::ports::canonical_path_key(expected_path);
            let actual_key = crate::ports::canonical_path_key(actual_path);
            !expected_key.is_empty() && expected_key == actual_key
        }
    }
}

fn is_work_owned_deliverable(
    item: &LibraryItem,
    root_session_id: &str,
    work_id: &str,
    delivered_artifact_ids: &HashSet<String>,
) -> bool {
    delivered_artifact_ids.contains(&item.id)
        || (!work_id.is_empty()
            && work_id != root_session_id
            && item.source_session_id == work_id)
}

/// Counts distinct delivered artifacts belonging to a single Work without
/// cloning [`LibraryItem`] payloads.
#[must_use]
pub fn count_work_delivered_artifacts(
    all_artifacts: &[LibraryItem],
    root_session_id: &str,
    work_id: &str,
    delivered_artifact_ids: &HashSet<String>,
) -> usize {
    let mut seen_ids: HashSet<&str> = HashSet::new();
    let mut count = 0_usize;
    for item in all_artifacts {
        if item.id.trim().is_empty() || !seen_ids.insert(item.id.as_str()) {
            continue;
        }
        if is_work_owned_deliverable(
            item,
            root_session_id,
            work_id,
            delivered_artifact_ids,
        ) {
            count += 1;
        }
    }
    count
}

/// Splits `all_artifacts` into `(deliverables, related_materials)` for a single
/// Work, matching strictly by `artifact_id` or `source_session_id == work_id`.
///
/// Never matches by `title`, `original_name`, or basename so two works with
/// identically named files (e.g. `quote.xlsx`) stay strictly isolated.
#[must_use]
pub fn filter_work_artifacts(
    all_artifacts: &[LibraryItem],
    root_session_id: &str,
    work_id: &str,
    delivered_artifact_ids: &HashSet<String>,
    authorized_artifact_ids: &HashSet<String>,
) -> (Vec<LibraryItem>, Vec<LibraryItem>) {
    let mut deliverables = Vec::new();
    let mut related = Vec::new();
    let mut seen_ids: HashSet<&str> = HashSet::new();

    for item in all_artifacts {
        if item.id.trim().is_empty() || !seen_ids.insert(item.id.as_str()) {
            continue;
        }
        if is_work_owned_deliverable(
            item,
            root_session_id,
            work_id,
            delivered_artifact_ids,
        ) {
            deliverables.push(item.clone());
        } else if authorized_artifact_ids.contains(&item.id) {
            related.push(item.clone());
        }
    }

    (deliverables, related)
}

/// Localized copy for A2 drawer actions/empty states so the host can inject
/// dedicated `flowy-i18n` strings once registered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawerHubLabels {
    pub go_to_library: String,
    pub work_empty_deliverables: String,
    pub continue_editing: String,
    pub related_materials: String,
}

impl DrawerHubLabels {
    /// Populates fallback labels using strictly existing `flowy-i18n` keys.
    #[must_use]
    pub fn from_i18n(i18n: &I18n) -> Self {
        Self {
            go_to_library: i18n.t("drawer.go_to_library"),
            work_empty_deliverables: i18n.t("drawer.work_empty_deliverables"),
            continue_editing: i18n.t("drawer.continue_editing"),
            related_materials: i18n.t("drawer.section_related_materials"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use flowy_library::{ArtifactAvailability, Category};

    use super::*;

    fn artifact(
        id: &str,
        filename: &str,
        source_session_id: &str,
        delivered_at_ms: u64,
    ) -> LibraryItem {
        LibraryItem {
            id: id.to_owned(),
            title: filename.to_owned(),
            original_name: filename.to_owned(),
            description: String::new(),
            category: Category::Table,
            date: String::new(),
            time: String::new(),
            pending: false,
            preview: None,
            size_bytes: Some(128),
            extension: "xlsx".to_owned(),
            media_type: None,
            delivered_at_ms,
            delivered_date: String::new(),
            delivered_time: String::new(),
            source_session_id: source_session_id.to_owned(),
            source_title: String::new(),
            source_deleted: false,
            source_unavailable: false,
            favorite: false,
            availability: ArtifactAvailability::Available,
            override_used: false,
        }
    }

    #[test]
    fn d06_filter_work_artifacts_never_matches_by_filename() {
        let all = vec![
            artifact("art-a", "quote.xlsx", "r-main", 300),
            artifact("art-b", "quote.xlsx", "r-main", 400),
            artifact("art-c", "quote.xlsx", "w-b", 500),
            artifact("art-ref", "brief.pdf", "r-main", 200),
            artifact("art-owned", "summary.md", "w-a", 100),
            // Duplicate artifact id must not be emitted twice.
            artifact("art-a", "quote.xlsx", "r-main", 300),
        ];
        let delivered = HashSet::from(["art-a".to_owned()]);
        let authorized =
            HashSet::from(["art-ref".to_owned(), "art-a".to_owned()]);

        let (deliv, related) = filter_work_artifacts(
            &all,
            "r-main",
            "w-a",
            &delivered,
            &authorized,
        );
        let deliv_ids: Vec<&str> =
            deliv.iter().map(|i| i.id.as_str()).collect();
        let related_ids: Vec<&str> =
            related.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(deliv_ids, vec!["art-a", "art-owned"]);
        assert_eq!(related_ids, vec!["art-ref"]);
        assert_eq!(
            count_work_delivered_artifacts(&all, "r-main", "w-a", &delivered),
            2
        );

        let (empty_deliv, empty_related) = filter_work_artifacts(
            &all,
            "r-main",
            "w-empty",
            &HashSet::new(),
            &HashSet::new(),
        );
        assert!(
            empty_deliv.is_empty(),
            "unexpected deliverables: {empty_deliv:?}"
        );
        assert!(
            empty_related.is_empty(),
            "unexpected related artifacts: {empty_related:?}"
        );
    }

    #[test]
    fn d06_keep_preview_requires_exact_artifact_id_or_full_path() {
        let with_id = PreviewKeepTarget {
            root_session_id: "r-main".to_owned(),
            work_id: "w-a".to_owned(),
            artifact_id: Some("art-a".to_owned()),
            path: Some("C:/ws/a/quote.xlsx".to_owned()),
        };
        assert!(matches_preview_for_keep(
            &with_id,
            "r-main",
            "w-a",
            Some("art-a"),
            Some("C:/ws/a/quote.xlsx"),
        ));
        // Same filename and even same path must fail when artifact_id differs.
        assert!(!matches_preview_for_keep(
            &with_id,
            "r-main",
            "w-a",
            Some("art-b"),
            Some("C:/ws/a/quote.xlsx"),
        ));
        assert!(!matches_preview_for_keep(
            &with_id,
            "r-main",
            "w-a",
            None,
            Some("C:/ws/a/quote.xlsx"),
        ));
        assert!(!matches_preview_for_keep(
            &with_id,
            "r-main",
            "w-b",
            Some("art-a"),
            Some("C:/ws/a/quote.xlsx"),
        ));

        let path_only = PreviewKeepTarget {
            root_session_id: "r-main".to_owned(),
            work_id: "w-a".to_owned(),
            artifact_id: None,
            path: Some("C:/ws/a/quote.xlsx".to_owned()),
        };
        assert!(matches_preview_for_keep(
            &path_only,
            "r-main",
            "w-a",
            None,
            Some("C:\\ws\\a\\quote.xlsx"),
        ));
        assert!(!matches_preview_for_keep(
            &path_only,
            "r-main",
            "w-a",
            None,
            Some("C:/ws/b/quote.xlsx"),
        ));
    }

    #[test]
    fn r6_work_scope_rejects_none_and_foreign_active_sessions() {
        let work_scope = DrawerScope::Work(Box::new(WorkDrawerScope {
            root_session_id: "r-main".to_owned(),
            work_id: "w-a".to_owned(),
            title: "Work A".to_owned(),
            delivered_artifact_ids: HashSet::new(),
            authorized_artifact_ids: HashSet::new(),
            workspace_files: Vec::new(),
        }));
        assert!(!work_scope.matches_active_session(None));
        assert!(!work_scope.matches_active_session(Some("r-other")));
        assert!(work_scope.matches_active_session(Some("r-main")));
        assert!(DrawerScope::Router.matches_active_session(None));
        assert!(DrawerScope::Router.matches_active_session(Some("r-main")));
    }
}
