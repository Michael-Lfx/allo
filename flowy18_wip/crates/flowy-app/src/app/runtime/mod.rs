//! Background worker primitives, cloud account/billing sync, OTA updates,
//! automation runtime, and the developer local inference engine.

pub(in crate::app) mod automation_runtime;
pub(in crate::app) mod background_worker;
pub(in crate::app) mod cloud_sync;
pub(in crate::app) mod herdsman;
pub(in crate::app) mod local_engine;
pub(in crate::app) mod ota;
pub(in crate::app) mod setup;
