//! Read-only global theme access (`cx.theme()`) mirroring `OverlayHost`.
use crate::{ResolvedTheme, ThemeState};
use gpui::{App, Entity, Global, WeakEntity};

#[derive(Clone, Debug)]
enum ThemeSource {
    Live(WeakEntity<ThemeState>),
    Static(ResolvedTheme),
}

/// App-wide active theme handle installed by [`crate::UiContext::new`].
///
/// Live windows read [`ThemeState::resolved`] on every render frame so accent,
/// density, and Light/Dark changes apply immediately without stale snapshots.
/// Isolated headless tests without a [`crate::UiContext`] fall back to
/// [`ResolvedTheme::default`], or may call [`Self::set_static`].
#[derive(Clone, Debug)]
pub struct GlobalTheme {
    source: ThemeSource,
}

impl Global for GlobalTheme {}

impl GlobalTheme {
    pub fn install(theme: &Entity<ThemeState>, cx: &mut App) {
        cx.set_global(Self {
            source: ThemeSource::Live(theme.downgrade()),
        });
    }

    pub fn set_static(theme: ResolvedTheme, cx: &mut App) {
        cx.set_global(Self {
            source: ThemeSource::Static(theme),
        });
    }

    #[must_use]
    pub fn resolve(&self, cx: &App) -> ResolvedTheme {
        match &self.source {
            ThemeSource::Live(weak) => weak
                .upgrade()
                .map_or_else(ResolvedTheme::default, |entity| {
                    entity.read(cx).resolved()
                }),
            ThemeSource::Static(theme) => *theme,
        }
    }
}

/// Read the active [`ResolvedTheme`] from any GPUI [`App`] or `Context`.
pub trait ActiveTheme {
    fn theme(&self) -> ResolvedTheme;
}

impl ActiveTheme for App {
    fn theme(&self) -> ResolvedTheme {
        self.try_global::<GlobalTheme>()
            .map_or_else(ResolvedTheme::default, |global| global.resolve(self))
    }
}

#[cfg(test)]
mod tests {
    use super::{ActiveTheme, GlobalTheme};
    use crate::{Accent, ResolvedTheme, ThemeMode, ThemeOptions, UiContext};
    use gpui::TestAppContext;

    #[gpui::test]
    fn active_theme_covers_default_live_dropped_and_static_modes(
        cx: &TestAppContext,
    ) {
        cx.update(|cx| {
            // 1. Uninstalled fallback returns default theme.
            assert_eq!(cx.theme(), ResolvedTheme::default());

            // 2. UiContext::new installs live ThemeState and tracks updates.
            let ui = UiContext::new(ThemeOptions::default(), false, cx);
            assert!(!cx.theme().dark);
            let dark_opts = ThemeOptions {
                mode: ThemeMode::Dark,
                accent: Accent::Blue,
                ..ThemeOptions::default()
            };
            ui.theme
                .update(cx, |state, cx| state.update(dark_opts, true, cx));
            assert!(cx.theme().dark);
            assert_eq!(cx.theme().options.accent, Accent::Blue);

            // 3. Dropping UiContext falls back cleanly after entity drop.
            drop(ui);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.theme(), ResolvedTheme::default());

            // 4. GlobalTheme::set_static overrides theme explicitly.
            let static_dark = ResolvedTheme::resolve(
                ThemeOptions {
                    mode: ThemeMode::Dark,
                    accent: Accent::Green,
                    ..ThemeOptions::default()
                },
                true,
            );
            GlobalTheme::set_static(static_dark, cx);
            assert_eq!(cx.theme(), static_dark);
        });
    }
}
