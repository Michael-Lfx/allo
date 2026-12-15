//! Host policy shared by Office registration and delivery tracking.
mod catalog;
mod effects;
pub use effects::mutation_name;
mod policy;
pub mod registry;
#[cfg(test)]
mod tests;
pub use catalog::{Kind, lookup, tracked_writer};
pub use policy::OfficeAccess;
