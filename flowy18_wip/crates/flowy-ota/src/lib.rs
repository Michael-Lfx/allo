//! Desktop over-the-air updates.
//!
//! Callers use [`Updater`] for network/install work and
//! [`DownloadedUpdateCache`] to keep download separate from install.

#![allow(clippy::missing_const_for_fn)]
#![allow(clippy::case_sensitive_file_extension_comparisons)]

mod cache;
mod channel;
mod error;
mod hosts;
#[cfg(any(test, target_os = "macos"))]
mod install_gate;
#[cfg(target_os = "linux")]
mod linux_install;
#[cfg(target_os = "macos")]
mod macos_swap;
mod manifest;
mod mirrors;
mod package;
mod rollout;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod unix_relaunch;
mod updater;
mod verify;
#[cfg(target_os = "windows")]
mod windows_install;

pub use cache::{
    BeginUpdateDownload, DownloadProgressCounters, DownloadedUpdateCache,
    PackageStatus, TakeReadyError, UpdatePackageCache,
};
pub use channel::ChannelConfig;
pub use error::UpdateError;
pub use updater::{
    AvailableUpdate, DownloadProgress, PreparedInstall, ReadyPackage, Updater,
};
