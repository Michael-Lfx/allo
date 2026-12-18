//! Studio job executor.
//!
//! The interface and the agent enqueue rows. This crate is the only place
//! that submits them, polls them, downloads bytes, and starts ffmpeg.

mod export;
mod port;
mod pump;

pub use export::{aspect_pixels, run_export, timeline_for};
pub use port::{HttpPort, MediaPort, PortFault, PortResponse};
pub use pump::{PumpReport, cancel_task, pump_all};
