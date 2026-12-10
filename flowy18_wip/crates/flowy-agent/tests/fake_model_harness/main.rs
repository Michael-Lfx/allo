//! Offline real-engine P0 trust-chain and concurrency contention test suite.
//!
//! Replaces only the outermost Wave 0 [`flowy_agent_core::ModelProvider`] with
//! a scripted provider while driving 100% real `flowy-core`,
//! `flowy-agent-store` (SQLite WAL + CAS + rollback), `flowy-agent-core`
//! (`run_turn` + `Engine` + `CycleGuard` + `PromptCacheFence` +
//! `RetryBoundaryController`), and `flowy-agent` (`scope` + `delivery` +
//! OOXML 4-state verifier).

mod contention_matrix;
mod fixture;
mod live_agent_handle_e2e;
mod p0_trust_chain;
