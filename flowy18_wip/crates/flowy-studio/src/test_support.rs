//! Shared test-only temp-path and `StudioConfig` helpers for `flowy-studio`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_agent::{LlmConfig, Model, Plan};
use flowy_i18n::I18n;

use crate::panel::StudioConfig;

/// Returns a collision-free temporary directory path under `std::env::temp_dir()`.
///
/// The directory itself is not created so tests can choose whether to rely on
/// lazy creation or pre-populate fixtures via `create_dir_all`.
pub fn temp_test_path(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "flowy-studio-{tag}-{}-{stamp}-{seq}",
        std::process::id(),
    ))
}

/// Default offline `StudioConfig` (`Flowy` / `Lite` / `Free` / default drawer width).
pub fn test_studio_config(store_root: PathBuf) -> StudioConfig {
    StudioConfig {
        product: "Flowy",
        i18n: I18n::embedded("Flowy"),
        model: Model::Lite,
        plan: Plan::Free,
        model_info_version: String::new(),
        model_info_open: false,
        store_root,
        drawer_width: crate::drawer::DRAWER_DEFAULT_W,
        llm: LlmConfig::default(),
    }
}
