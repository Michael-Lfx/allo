//! Local personalization profile, knowledge base, local memory management,
//! and import/knowledge/memory modals.

mod controller;
mod local_memory_controller;
mod local_memory_detail_actions;
mod local_memory_detail_modal;
mod local_memory_editor;
mod local_memory_editor_modal;
mod local_memory_picker_menu;
mod local_memory_state;
mod local_memory_subject_editor;
mod local_memory_subject_modal;
mod local_memory_subjects_pane;
#[cfg(test)]
mod local_memory_tests;
mod local_memory_view;
mod memory_view;
mod modals;
mod page_view;
mod profile_view;
#[cfg(test)]
mod tests;

pub(in crate::app) use controller::{
    PersonalizationController, PersonalizationEvent,
};
pub(in crate::app) use local_memory_picker_menu::render_memory_picker_menu;
pub(in crate::app) use local_memory_state::MemoryPicker;
pub(in crate::app) use modals::render_modal_layers;
pub(in crate::app) use page_view::{
    PersonalizationPageProps, render_personalization_page,
};
