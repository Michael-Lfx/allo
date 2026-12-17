//! Local memory management submodule (controller, state, views, modals, and
//! GPUI regression tests). Excludes storage, `SQLite`, and dialogue routing.

mod controller;
mod detail_actions;
mod detail_modal;
mod editor;
mod editor_modal;
mod picker_menu;
mod state;
mod subject_editor;
mod subject_modal;
mod subjects_pane;
#[cfg(test)]
mod tests;
mod view;

pub(in crate::app) use picker_menu::render_memory_picker_menu;
pub(in crate::app) use state::MemoryPicker;

pub(super) use controller::{LocalMemoryController, LocalMemoryEvent};
pub(super) use detail_modal::{
    render_memory_detail_modal, render_memory_discard_confirm_modal,
    render_memory_forget_confirm_modal,
};
pub(super) use editor_modal::render_memory_editor_modal;
pub(super) use subject_modal::render_memory_subject_editor_modal;
pub(super) use view::render_local_memory_page;
