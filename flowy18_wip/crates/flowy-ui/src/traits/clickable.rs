//! Unified click-handler builder trait for interactive `flowy-ui` components.
use gpui::{App, ClickEvent, Window};

pub trait Clickable: Sized {
    #[must_use]
    fn on_click(
        self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self;
}
