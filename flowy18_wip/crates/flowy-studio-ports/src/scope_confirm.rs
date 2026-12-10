//! Zero-UI read model for write-before-execution scope confirmation cards.
//!
//! Surfaces the pinned workspace root directory, reversibility action tier,
//! and explicit target file inventory so the user can approve or cancel before
//! a write-scoped task acquires locks or mutates local files.

use flowy_agent::ActionReversibility;
use serde::{Deserialize, Serialize};

use crate::{basename, display_path_str};

/// Five-tier reversibility badge mapped 1:1 from [`ActionReversibility`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeReversibilityBadge {
    ReadOnly,
    ManagedWrite,
    ReversibleLocalWrite,
    IrreversibleLocal,
    ExternalSideEffect,
}

impl ScopeReversibilityBadge {
    /// Maps a persisted host [`ActionReversibility`] tier into a UI badge.
    #[must_use]
    pub const fn from_reversibility(level: ActionReversibility) -> Self {
        match level {
            ActionReversibility::ReadOnly => Self::ReadOnly,
            ActionReversibility::ManagedWrite => Self::ManagedWrite,
            ActionReversibility::ReversibleLocalWrite => {
                Self::ReversibleLocalWrite
            }
            ActionReversibility::IrreversibleLocal => Self::IrreversibleLocal,
            ActionReversibility::ExternalSideEffect => Self::ExternalSideEffect,
        }
    }

    /// Translation key identifying this reversibility tier in locale bundles.
    #[must_use]
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::ReadOnly => "scope.tier.read_only",
            Self::ManagedWrite => "scope.tier.managed_write",
            Self::ReversibleLocalWrite => "scope.tier.reversible_local_write",
            Self::IrreversibleLocal => "scope.tier.irreversible_local",
            Self::ExternalSideEffect => "scope.tier.external_side_effect",
        }
    }

    /// Returns `true` for high-risk tiers that cannot be undone by local CAS
    /// rollback alone.
    #[must_use]
    pub const fn is_high_risk(self) -> bool {
        matches!(self, Self::IrreversibleLocal | Self::ExternalSideEffect)
    }
}

/// One scoped file target included in a scope confirmation request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeConfirmTarget {
    pub relative_path: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_size: Option<u64>,
    pub exists_on_disk: bool,
}

impl ScopeConfirmTarget {
    /// Builds a target entry deriving `display_name` from `relative_path`.
    #[must_use]
    pub fn new(
        relative_path: impl Into<String>,
        byte_size: Option<u64>,
        exists_on_disk: bool,
    ) -> Self {
        let relative = relative_path.into();
        let display_name = basename(&relative);
        Self {
            relative_path: relative,
            display_name,
            byte_size,
            exists_on_disk,
        }
    }
}

/// Pure read model rendered by the write-before-execution scope confirmation
/// card above the Studio composer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeConfirmProjection {
    pub ticket_id: String,
    pub task_id: String,
    pub root_dir: String,
    pub summary: String,
    pub reversibility: ScopeReversibilityBadge,
    pub targets: Vec<ScopeConfirmTarget>,
    pub is_frozen_inventory: bool,
}

impl ScopeConfirmProjection {
    /// Constructs a scope confirmation projection with a cleaned local root
    /// directory string (stripping Windows verbatim `\\?\` prefixes).
    #[must_use]
    pub fn new(
        ticket_id: impl Into<String>,
        task_id: impl Into<String>,
        root_dir: &str,
        summary: impl Into<String>,
        reversibility: ScopeReversibilityBadge,
        targets: Vec<ScopeConfirmTarget>,
        is_frozen_inventory: bool,
    ) -> Self {
        Self {
            ticket_id: ticket_id.into(),
            task_id: task_id.into(),
            root_dir: display_path_str(root_dir),
            summary: summary.into(),
            reversibility,
            targets,
            is_frozen_inventory,
        }
    }

    /// Number of target files covered by this confirmation ticket.
    #[must_use]
    pub const fn target_count(&self) -> usize {
        self.targets.len()
    }

    /// Returns `true` when the tier demands explicit user approval prior to
    /// execution.
    #[must_use]
    pub const fn requires_explicit_confirm(&self) -> bool {
        self.reversibility.is_high_risk()
            || matches!(
                self.reversibility,
                ScopeReversibilityBadge::ReversibleLocalWrite
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversibility_badge_maps_all_five_tiers_with_distinct_keys() {
        let cases = [
            (
                ActionReversibility::ReadOnly,
                ScopeReversibilityBadge::ReadOnly,
                "scope.tier.read_only",
                false,
            ),
            (
                ActionReversibility::ManagedWrite,
                ScopeReversibilityBadge::ManagedWrite,
                "scope.tier.managed_write",
                false,
            ),
            (
                ActionReversibility::ReversibleLocalWrite,
                ScopeReversibilityBadge::ReversibleLocalWrite,
                "scope.tier.reversible_local_write",
                false,
            ),
            (
                ActionReversibility::IrreversibleLocal,
                ScopeReversibilityBadge::IrreversibleLocal,
                "scope.tier.irreversible_local",
                true,
            ),
            (
                ActionReversibility::ExternalSideEffect,
                ScopeReversibilityBadge::ExternalSideEffect,
                "scope.tier.external_side_effect",
                true,
            ),
        ];

        for (raw, expected_badge, expected_key, high_risk) in cases {
            let badge = ScopeReversibilityBadge::from_reversibility(raw);
            assert_eq!(badge, expected_badge);
            assert_eq!(badge.label_key(), expected_key);
            assert_eq!(badge.is_high_risk(), high_risk);
        }
    }

    #[test]
    fn projection_normalizes_root_dir_and_tracks_targets() {
        let projection = ScopeConfirmProjection::new(
            "ticket-42",
            "task-42",
            r"\\?\D:\Projects\Finance",
            "Update Q3 revenue workbook",
            ScopeReversibilityBadge::ReversibleLocalWrite,
            vec![
                ScopeConfirmTarget::new("reports/q3.xlsx", Some(12_400), true),
                ScopeConfirmTarget::new("reports/summary.docx", None, false),
            ],
            true,
        );

        assert_eq!(projection.root_dir, r"D:\Projects\Finance");
        assert_eq!(projection.target_count(), 2);
        assert_eq!(projection.targets[0].display_name, "q3.xlsx");
        assert_eq!(projection.targets[1].display_name, "summary.docx");
        assert!(projection.requires_explicit_confirm());

        let roundtrip: ScopeConfirmProjection = serde_json::from_str(
            &serde_json::to_string(&projection).expect("serialize"),
        )
        .expect("deserialize");
        assert_eq!(roundtrip, projection);
    }
}
