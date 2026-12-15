//! Development-only dynamic-linking facade, the same pattern as Bevy's
//! `bevy_dylib`.
//!
//! When `flowy-desktop` is built with `--features dynamic_linking`, rustc
//! finds every crate below (and all of their dependencies, including `gpui`)
//! inside this one shared library and stops linking them into the executable.
//! Editing `flowy-app`, `flowy-local-engine`, or `flowy-desktop` then relinks
//! only a small executable instead of the whole dependency graph.
//!
//! rustc loads an `--extern` crate only when it is named, so each one must be
//! re-exported here to end up inside the library.
//!
//! The resulting executable needs this library and Rust's `libstd` shared
//! library at runtime. `cargo run` puts both on the loader path; nothing else
//! does, so this must never reach a release or a `dx serve --hot-patch` build.

pub use flowy_agent;
pub use flowy_agent_core;
pub use flowy_agent_store;
pub use flowy_auth;
pub use flowy_automation;
pub use flowy_board;
pub use flowy_composer;
pub use flowy_core;
pub use flowy_i18n;
pub use flowy_library;
pub use flowy_mcp;
pub use flowy_net;
pub use flowy_obs;
pub use flowy_ota;
pub use flowy_shell;
pub use flowy_skills;
pub use flowy_studio;
pub use flowy_studio_ports;
pub use flowy_ui;
