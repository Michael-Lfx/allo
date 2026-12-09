//! Application crate: assembles all domain crates into an Axum server with DI and middleware.
//!
//! This file is a public façade — it only re-exports symbols defined in
//! submodules. All logic lives in the modules below.

mod config;
pub mod app_server_catalog;
pub mod app_server_connector_call;
pub mod app_server_credentials;
pub mod app_server_delegate;
pub mod app_server_display;
pub mod app_server_entry_assets;
pub mod app_server_expert_export;
pub mod app_server_importer;
pub mod app_server_installer;
pub mod app_server_resource_manifest;
pub mod app_server_skill_files;
pub mod app_server_snapshot_assets;
pub mod app_server_marketplace;
pub mod app_server_categories;
pub mod app_server_store;
pub mod market_fetch;
pub mod market_source;
// Spec D2 delivery-notify observer (public so integration tests can drive
// the full receipt loop without the whole app harness).
pub mod delivery_notify;
#[cfg(feature = "browser-use")]
mod browser_mcp_server;
#[cfg(feature = "browser-use")]
mod browser_lane_provider;
// Public only for `BUNDLED_CHROME_DIR_ENV`: the desktop shell resolves the
// Tauri resource dir and publishes it through that env seam (F48).
#[cfg(feature = "browser-use")]
pub mod browser_resource;
mod browser_inventory_events;
mod provider_deletion;
#[cfg(feature = "runtime")]
mod robot_wiring;
mod meeting_notes_wiring;
mod router;
mod services;
mod workshop_bridge;
mod channel_asset_resolver;
mod eval_quality_sink;
mod expert_package_install;
mod observation_telemetry;

// Promoted from the `nomicore` bin so in-process hosts (Tauri desktop, web)
// can boot the backend as a library — no spawned binary.
pub mod bootstrap;
pub mod channel;
pub mod cli;
pub mod commands;
pub mod desktop;
pub mod meeting_tray;
#[cfg(feature = "runtime")]
pub mod voice_companion_manager;
#[cfg(feature = "runtime")]
pub(crate) mod voice_tasks;
#[cfg(feature = "runtime")]
pub(crate) mod voice_task_runtime;
#[cfg(feature = "runtime")]
pub mod voice_dialogue;
// Public because a non-desktop host (`nomifun-web`) has to publish its own
// LAN-reachable address to the robot endpoint advertiser.
pub mod lan_endpoint;

pub use config::{AppConfig, derive_encryption_key, load_or_create_data_encryption_key};
pub use desktop::{
    DesktopKeepAlive, DesktopServer, DesktopStartError, LanRestoreOutcome,
    StartupCleanupDisposition, WebUiAsset, WebUiAssetSource, WebUiStatus,
};
pub use meeting_tray::{MeetingTrayPhase, MeetingTrayStatus};
pub use nomifun_auth::AuthPolicy;
// Re-export so the desktop shell can implement / attach without depending on
// the notify crate directly beyond what AppServices already exposes.
pub use nomifun_notify::{
    NotifyError, SystemNotification, SystemTaskNotifier,
};
pub use router::{
    ChannelMessageLoopComponents, ModuleStates, build_preset_state, build_conversation_state,
    build_extension_states, build_module_states, build_ws_state, create_router, create_router_with_all_state,
    create_router_with_states,
};
pub use services::{AppHostCapabilities, AppServices};

/// In-process server entry used by embedded hosts (Tauri desktop, `nomifun-web`)
/// and by the `nomicore` bin's default path. Builds environment → data layer →
/// services, then serves until shutdown. For a host that also serves static
/// assets (the web SPA), compose `create_router` + your fallback instead.
pub async fn run_embedded_server(cli: &cli::Cli, merged_path: &str) -> anyhow::Result<std::process::ExitCode> {
    let env = bootstrap::init_environment(cli, merged_path)?;
    let database = bootstrap::init_data_layer(&env.config).await?;
    let services = AppServices::from_config(database, &env.config)
        .await?
        .with_boot_reconciliation_authority(
            env.boot_reconciliation_authority(),
            &env.config,
        )
        .await?;
    if let Err(error) = bootstrap::finalize_data_layer(&env.config) {
        return Err(services.cleanup_after_startup_failure(error).await);
    }
    commands::run_server(env, services).await
}
