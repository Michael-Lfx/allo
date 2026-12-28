//! Account binding and GPUI surface for the personal assistant.
#[cfg(feature = "desktop")]
mod client;
pub mod gateway;
#[cfg(all(test, feature = "desktop"))]
use client::client;
#[cfg(feature = "desktop")]
pub use client::{Client, Update, account_client, reopen_client};
#[cfg(all(any(test, feature = "test-support"), feature = "desktop"))]
mod fixture;

#[cfg(all(feature = "test-support", feature = "desktop"))]
pub fn synthetic_client(
    root: &std::path::Path,
    handle: tokio::runtime::Handle,
) -> Result<Client, String> {
    let (model, stream) = fixture::sample();
    let harness = {
        let _context = handle.enter();
        flowy_pa_harness::Harness::open(root, "window-test", model, stream)?
    };
    Ok(client::client(harness, handle))
}
#[cfg(feature = "desktop")]
pub mod window;

// Same Windows root as the unbranded development executable.
// Never search other installations when this profile is signed out.
pub fn desktop_root() -> Result<std::path::PathBuf, String> {
    Ok(directories::BaseDirs::new()
        .ok_or("desktop data directory unavailable")?
        .data_dir()
        .join("FlowyStudio")
        .join("data"))
}
