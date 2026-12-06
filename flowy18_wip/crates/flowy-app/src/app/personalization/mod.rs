//! Local personalization profile, knowledge base, and import/knowledge modals.

mod controller;
mod memory_view;
mod modals;
mod page_view;
mod profile_view;
#[cfg(test)]
mod tests;

pub(in crate::app) use controller::{
    PersonalizationController, PersonalizationEvent,
};
pub(in crate::app) use modals::render_modal_layer;
pub(in crate::app) use page_view::{
    PersonalizationPageProps, render_personalization_page,
};
