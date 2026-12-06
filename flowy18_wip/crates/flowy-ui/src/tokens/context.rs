//! Window-owned UI services. Never store these entities in preferences.

use crate::{
    GlobalTheme, OverlayHost, ResolvedTheme, ThemeOptions, ThemeState,
};
use gpui::{App, AppContext, Entity};

#[derive(Clone, Debug)]
pub struct UiContext {
    pub theme: Entity<ThemeState>,
    pub overlays: Entity<OverlayHost>,
}

impl UiContext {
    pub fn new(options: ThemeOptions, system_dark: bool, cx: &mut App) -> Self {
        let theme = cx.new(|_| ThemeState::new(options, system_dark));
        GlobalTheme::install(&theme, cx);
        let overlays = cx.new(OverlayHost::new);
        OverlayHost::install(&overlays, cx);
        let theme_weak = theme.downgrade();
        overlays.update(cx, |host, _| host.attach_theme(theme_weak));
        Self { theme, overlays }
    }

    pub fn snapshot(&self, cx: &App) -> ResolvedTheme {
        self.theme.read(cx).resolved()
    }
}
