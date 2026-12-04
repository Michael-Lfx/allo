//! Skill marketplace, local library, detail dialogs, and background install workflows.

mod catalog;
mod detail_dialogs;
mod jobs;
mod mine;
mod shelf_dialog;
mod shelf_loader;
mod shelf_view;
#[cfg(test)]
mod tests;

use super::FlowyApp;
use catalog::InstallPhase;
pub(super) use catalog::{InstallUi, ShelfCard};
use shelf_loader::unix_now;
