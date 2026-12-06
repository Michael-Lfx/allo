//! Flex layout constructors and `Styled` convenience helpers.
use gpui::{Div, Styled, div};

/// Horizontal flex row (`div().flex().flex_row().items_center()`).
#[must_use]
pub fn h_flex() -> Div {
    div().flex().flex_row().items_center()
}

/// Vertical flex column (`div().flex().flex_col()`).
#[must_use]
pub fn v_flex() -> Div {
    div().flex().flex_col()
}

/// Layout extensions for any GPUI [`Styled`] element.
pub trait StyledExt: Styled + Sized {
    #[must_use]
    fn h_flex(self) -> Self {
        self.flex().flex_row().items_center()
    }

    #[must_use]
    fn v_flex(self) -> Self {
        self.flex().flex_col()
    }

    /// Safe flex fill inside centered rows (avoids `w_full()` collapse trap).
    #[must_use]
    fn flex_fill(self) -> Self {
        self.flex_1().min_w_0()
    }
}

impl<E: Styled> StyledExt for E {}
