//! Host policy shared by Office registration and delivery tracking.
mod catalog;
pub(crate) use catalog::{Kind, lookup, tracked_writer};
