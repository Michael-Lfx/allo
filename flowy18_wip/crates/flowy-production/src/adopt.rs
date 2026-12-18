//! Bind manuscript files that already live in the opus folder.
//!
//! The studio ledger starts empty even when `小说/` or `剧本/` has text.
//! Opening a project should list those files. This module does not rewrite them,
//! and it does not turn the untouched blank draft into another episode.

use flowy_creation::{is_scene_id, manuscript_pages, parse_chapter};

use crate::error::StoreError;
use crate::store::ProductionStore;

/// The draft `ensure_episode` writes before the user has typed anything.
#[must_use]
pub fn is_placeholder_screenplay(text: &str) -> bool {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(heading) = lines.next() else {
        return false;
    };
    let Some(rest) = heading.strip_prefix("## 开场 {#") else {
        return false;
    };
    let Some(scene_id) = rest.strip_suffix('}') else {
        return false;
    };
    if !is_scene_id(scene_id) {
        return false;
    }
    lines.next() == Some("地点：未命名") && lines.next().is_none()
}

/// A manuscript the script step can show. The blank opening draft is not one.
#[must_use]
pub fn manuscript_is_usable(text: &str) -> bool {
    !text.trim().is_empty() && !is_placeholder_screenplay(text)
}

/// First readable line of a chapter or screenplay, for the episode card.
#[must_use]
pub fn prose_preview(text: &str) -> Option<String> {
    let body = parse_chapter(text).body;
    let line = body.lines().map(str::trim).find(|line| !line.is_empty())?;
    let cleaned = line.trim_matches(['*', '#']).trim();
    if cleaned.is_empty() {
        return None;
    }
    let mut shortened = String::new();
    for (index, ch) in cleaned.chars().enumerate() {
        if index == 42 {
            shortened.push('…');
            break;
        }
        shortened.push(ch);
    }
    Some(shortened)
}

impl ProductionStore {
    /// Add one episode per novel chapter or screenplay that is not linked yet.
    pub fn adopt_manuscripts(&self) -> Result<usize, StoreError> {
        let mut added = 0_usize;
        for page in manuscript_pages(self.opus_root()) {
            if !is_manuscript_rel(&page.relative)
                || !rel_is_safe(&page.relative)
            {
                continue;
            }
            let Ok(text) = flowy_core::fs::read_to_string(&page.path) else {
                continue;
            };
            if !manuscript_is_usable(&text) {
                continue;
            }
            let trimmed = page.title.trim();
            let title = if trimmed.is_empty() {
                "未命名"
            } else {
                trimmed
            };
            if self.bind_manuscript(title, &page.relative)? {
                added = added.saturating_add(1);
            }
        }
        Ok(added)
    }
}

fn is_manuscript_rel(rel: &str) -> bool {
    rel.starts_with("小说/") || rel.starts_with("剧本/")
}

fn rel_is_safe(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with(['/', '\\'])
        && !rel.contains(':')
        && !rel
            .split(['/', '\\'])
            .any(|part| part.is_empty() || part == "." || part == "..")
}
