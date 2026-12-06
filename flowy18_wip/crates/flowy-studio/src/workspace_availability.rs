//! Dirty-cached local workspace folder availability probes so render frames
//! never perform filesystem I/O for top-bar pills or the workspace picker.

use std::collections::HashSet;
use std::path::Path;

use flowy_agent::AgentHandle;

use crate::workspaces::RecentWorkspace;

/// Cached availability status for the active session's bound external
/// workspace and recent MRU workspace folders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceAvailabilityCache {
    pub active_status: Option<(String, bool)>,
    pub recent_unavailable: HashSet<String>,
}

impl WorkspaceAvailabilityCache {
    /// Probes the active session's bound external workspace once outside
    /// `Render::render` and caches the result for header pill display.
    pub fn refresh_active(&mut self, agent: &AgentHandle) {
        self.active_status = agent.active_bound_workspace().map(|root| {
            let key = crate::workspaces::lexical_path_key(&root);
            let ok = crate::workspaces::root_available(&root);
            (key, ok)
        });
    }

    /// Reads the cached availability for `root` without touching disk.
    #[must_use]
    pub fn is_bound_available(&self, root: &Path) -> bool {
        let key = crate::workspaces::lexical_path_key(root);
        self.active_status
            .as_ref()
            .filter(|(cached_key, _)| cached_key == &key)
            .is_none_or(|(_, ok)| *ok)
    }

    /// Updates the cached availability status for `root` from an already
    /// completed folder probe.
    pub fn set_active_status(&mut self, root: &Path, available: bool) {
        let key = crate::workspaces::lexical_path_key(root);
        self.active_status = Some((key, available));
    }

    /// Probes MRU workspace folders once on popover open or workspace mutation
    /// so `WorkspacePickerPopover` renders with zero per-frame filesystem I/O.
    pub fn refresh_recent(&mut self, recent: &[RecentWorkspace]) {
        self.recent_unavailable = recent
            .iter()
            .filter(|ws| !crate::workspaces::root_available(&ws.root))
            .map(|ws| crate::workspaces::lexical_path_key(&ws.root))
            .collect();
    }

    /// Clears all cached active and recent availability entries.
    pub fn clear(&mut self) {
        self.active_status = None;
        self.recent_unavailable.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::WorkspaceAvailabilityCache;
    use crate::workspaces::RecentWorkspace;

    #[test]
    fn caches_active_status_and_unavailable_recent_workspaces() {
        let root =
            crate::test_support::temp_test_path("workspace_availability_cache");
        let existing = root.join("existing");
        let missing = root.join("missing");
        std::fs::create_dir_all(&existing).expect("create existing workspace");

        let mut cache = WorkspaceAvailabilityCache::default();
        assert!(cache.is_bound_available(&missing));

        cache.set_active_status(&missing, false);
        assert!(!cache.is_bound_available(&missing));
        assert!(cache.is_bound_available(&existing));

        cache.refresh_recent(&[
            RecentWorkspace {
                root: existing.clone(),
                pinned: false,
                last_used_at: 1,
            },
            RecentWorkspace {
                root: missing.clone(),
                pinned: false,
                last_used_at: 2,
            },
        ]);
        assert!(
            cache
                .recent_unavailable
                .contains(&crate::workspaces::lexical_path_key(&missing))
        );
        assert!(
            !cache
                .recent_unavailable
                .contains(&crate::workspaces::lexical_path_key(&existing))
        );

        cache.clear();
        assert!(cache.active_status.is_none());
        assert!(cache.recent_unavailable.is_empty());

        let _ = std::fs::remove_dir_all(root);
    }
}
