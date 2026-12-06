//! Unified disabled-state builder trait for `flowy-ui` controls.
pub trait Disableable: Sized {
    #[must_use]
    fn disabled(self, disabled: bool) -> Self;
}
