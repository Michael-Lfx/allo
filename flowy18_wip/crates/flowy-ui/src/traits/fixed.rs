//! Unified width-sizing builder trait for controls without full `Styled`.
use gpui::Pixels;

pub trait FixedWidth: Sized {
    #[must_use]
    fn full_width(self) -> Self;

    #[must_use]
    fn min_width(self, width: Pixels) -> Self;
}
