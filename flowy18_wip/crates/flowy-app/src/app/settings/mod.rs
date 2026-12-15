//! Settings, Appearance, and Invite controller and stateless modal views.

mod account;
mod appearance_view;
mod controller;
mod invite_view;
mod local_engine_view;
mod modal;
#[cfg(test)]
mod tests;

pub(in crate::app) use appearance_view::render_activity_floater;
pub(in crate::app) use controller::{
    Page, Picker, PrefToggle, SettingsController, SettingsEvent,
};
pub(in crate::app) use invite_view::render_invite_layer;
pub(in crate::app) use modal::{
    SettingsLayerProps, render_picker_menu, render_settings_layer,
};
