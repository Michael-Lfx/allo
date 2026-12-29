//! Local workspace and cloud account binding for Flowy PA.
mod client;
pub mod gateway;
pub use client::{Client, Update, account_client};
#[cfg(test)]
mod fixture;
