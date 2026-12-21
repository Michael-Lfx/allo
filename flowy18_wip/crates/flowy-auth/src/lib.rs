//! Cloud email-OTP auth for Flowy.
//!
//! UI binds view-model state only. HTTP and token persistence live here;
//! callers never talk to Flowy envelopes directly.

mod client;
mod config;
mod credits_api;
mod error;
mod model_catalog;
mod session;

pub use client::{
    AuthClient, AuthorizedBody, UserProfile, display_name_from_email,
    normalize_email, normalize_otp, valid_email,
};
pub use config::{
    Config, DEFAULT_APP, DEFAULT_BASE_URL, DEFAULT_CHANNEL,
    EMAIL_OTP_COOLDOWN_SECS, EMAIL_OTP_LENGTH, MEDIA_REQUEST_TIMEOUT_SECS,
    REQUEST_TIMEOUT_SECS,
};
pub use credits_api::{
    ConsumptionDim, CreditConsumptionPoint, CreditConsumptionStats,
    CreditLedgerItem, CreditLedgerPage, CreditUsageBucket, CreditUsageByType,
    CreditUsageTypeItem, DailyCheckinRecord, DailyCheckinRecords,
    DailyCheckinResult, MAX_TURN_ID_LEN, ModelCallItem, ModelCallsPage,
    SpendableUsagePartition, TurnCreditUsage, TurnCreditUsageCall,
    spendable_usage_items,
};
pub use error::AuthError;
pub use model_catalog::{AvailableModels, CloudModel, parse_available_models};
pub use session::{Session, SessionStore};
