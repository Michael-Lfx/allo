//! Host policy shared by Office registration and delivery tracking.
mod catalog;
mod policy;
pub(crate) mod registry;
#[cfg(test)]
mod tests;
pub(crate) use catalog::{Kind, lookup, tracked_writer};
pub(crate) use policy::OfficeAccess;
