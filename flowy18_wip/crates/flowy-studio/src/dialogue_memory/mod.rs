//! Local dialogue memory binding (root-session `matter_id`) and in-memory
//! preview picker controller + stateless `RenderOnce` views for `StudioPanel`.
//!
//! All state and async `MemoryService` calls live inside
//! [`DialogueMemoryController`] to keep `StudioPanel` core files minimal and
//! guarantee strict `(session_id, matter_id, service_epoch, route_revision,
//! query_gen)` fencing.

mod async_ops;
mod controller;
mod isolated_qa;
mod matter_selector_view;
mod memory_picker_view;
mod selection_queue;
mod state;

pub use async_ops::{
    DialogueMemoryHostAction, apply_dialogue_memory_event,
    trigger_composer_revalidation,
};
pub use controller::DialogueMemoryController;
pub use isolated_qa::ISOLATED_QA_CONFIRM_SCOPE;
pub use state::{
    DialogueMemoryEvent, MATTER_SELECTOR_ANCHOR_ID, MATTER_SELECTOR_POPOVER_ID,
    MATTER_SWITCH_CONFIRM_SCOPE, MEMORY_PICKER_ANCHOR_ID,
    MEMORY_PICKER_POPOVER_ID,
};
