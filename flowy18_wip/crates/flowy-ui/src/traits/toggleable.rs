//! Unified toggle-state builder trait for `flowy-ui` controls.
//!
//! Per `docs/gpui-pre-and-kit.md`, implementations must never attach
//! `.aria_toggled(...)` or `.aria_selected(...)` to clickable buttons or menu
//! items, as `accesskit_consumer` strips Windows UIA `InvokePattern`.
pub trait Toggleable: Sized {
    #[must_use]
    fn toggled(self, toggled: bool) -> Self;
}
