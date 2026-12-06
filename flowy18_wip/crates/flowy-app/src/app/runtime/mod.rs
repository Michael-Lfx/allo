//! Background worker primitives, cloud account/billing sync, OTA updates, and automation runtime.

pub(in crate::app) mod automation_runtime;
pub(in crate::app) mod background_worker;
pub(in crate::app) mod cloud_sync;
pub(in crate::app) mod ota;
