//! Curated minimal prelude for declarative `flowy-ui` component authoring.
//!
//! Only exports shared props traits, [`ActiveTheme`], and flex layout
//! constructors (`h_flex` / `v_flex`). Allowed alongside `gpui::prelude::*`
//! by `scripts/check-ui-contracts.mjs`.
pub use crate::traits::{
    ActiveTheme, Clickable, Disableable, FixedWidth, StyledExt, Toggleable,
    h_flex, v_flex,
};
