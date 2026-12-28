//! Account binding and GPUI surface for the personal assistant.
#[cfg(feature = "desktop")]
mod client;
pub mod gateway;
#[cfg(all(test, feature = "desktop"))]
use client::client;
#[cfg(feature = "desktop")]
pub use client::{Client, Update, account_client, reopen_client};
#[cfg(all(test, feature = "desktop"))]
mod fixture;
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
