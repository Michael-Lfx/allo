//! Debug-only dynamic linking for flowy-desktop. Run via Cargo so the
//! loader can find the Rust standard library and all development libraries.
//!
//! Windows limits each DLL to 65,535 exports. Each layer names its predecessor
//! with `use ... as _` so rustc reuses shared dependencies instead of embedding
//! duplicate copies. Keep this a chain, not independent sibling dylibs:
//! net -> ai -> tools -> gpui -> base -> ui -> pdf -> drawing -> office -> here.
//! The final layer includes the document preview and Arrow kernels. The
//! formula evaluator and SQLite consumers stay statically linked on Windows.

#[cfg(windows)]
use flowy_dylib_office as _;
#[cfg(windows)]
pub use {arrow_arith, arrow_cast, arrow_string, flowy_library};

#[cfg(not(windows))]
pub use {
    flowy_agent, flowy_agent_core, flowy_agent_store, flowy_auth,
    flowy_automation, flowy_board, flowy_composer, flowy_core, flowy_i18n,
    flowy_library, flowy_mcp, flowy_net, flowy_obs, flowy_ota, flowy_shell,
    flowy_skills, flowy_studio, flowy_studio_ports, flowy_ui,
};
