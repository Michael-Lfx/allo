//! Local personalization profile, knowledge base, local memory management,
//! and import/knowledge/memory modals.

mod controller;
mod memory;
mod memory_view;
mod modals;
mod page_view;
mod profile_view;
#[cfg(test)]
mod tests;

pub(in crate::app) use controller::{
    PersonalizationController, PersonalizationEvent,
};
pub(in crate::app) use memory::{MemoryPicker, render_memory_picker_menu};
pub(in crate::app) use modals::render_modal_layers;
pub(in crate::app) use page_view::{
    PersonalizationPageProps, render_personalization_page,
};
