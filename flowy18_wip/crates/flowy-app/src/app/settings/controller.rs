//! Settings and Invite modal state controller (`Entity<SettingsController>`).

use std::fmt;
use std::path::{Path, PathBuf};

use flowy_local_engine::LocalEngineSettings;
use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, Subscription, Window,
    WindowAppearance, prelude::*,
};
use gpui_kit::base::input::{InputEvent, InputState};

use super::invite_view::{self, InviteTab};
use super::local_engine_view::LocalEngineFields;
use crate::app::state::PendingInputQueue;
use crate::i18n::Locale;
use crate::prefs::{Accent, Density, ThemeMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum Page {
    Account,
    General,
    Appearance,
    Data,
    LocalEngine,
    About,
}

impl Page {
    pub(in crate::app) const fn key(self) -> &'static str {
        match self {
            Self::Account => "settings.account",
            Self::General => "settings.general",
            Self::Appearance => "settings.appearance",
            Self::Data => "settings.data",
            Self::LocalEngine => "settings.local_engine",
            Self::About => "settings.about",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum Picker {
    None,
    Language,
    Accent,
    Density,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum PrefToggle {
    Notify,
    Telemetry,
    Guardian,
    LaunchAtLogin,
    Activity,
    Creation,
}

/// Host-level side effects emitted by [`SettingsController`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum SettingsEvent {
    CloseSettingsDialog,
    CloseInviteDialog,
    LocaleChanged(Locale),
    TogglePref(PrefToggle),
    SetThemeMode(ThemeMode),
    SetAccent(Accent),
    SetDensity(Density),
    SetFontSize(u8),
    LocalEngineChanged(LocalEngineSettings),
    SignOutRequested,
    OpenEnvironment,
    OpenSection(crate::app::Section),
    Notice(&'static str),
    AboutPageOpened,
}

/// Owns Settings, Appearance, and Invite UI state plus field subscriptions.
pub(in crate::app) struct SettingsController {
    page: Page,
    picker: Picker,
    query: Entity<InputState>,
    appearance_known: bool,
    appearance_forced: Option<WindowAppearance>,
    font_size_field: Entity<InputState>,
    local_engine_fields: LocalEngineFields,
    invite_panel: InviteTab,
    invite_status: Option<&'static str>,
    invite_code: String,
    invite_inbound_code: Option<String>,
    invite_pending_open: bool,
    invite_emails: Vec<String>,
    invite_persist_blocked: bool,
    invite_email: Entity<InputState>,
    pending_inputs: PendingInputQueue,
    store_root: PathBuf,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for SettingsController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsController")
            .field("page", &self.page)
            .field("picker", &self.picker)
            .field("invite_panel", &self.invite_panel)
            .field("invite_status", &self.invite_status)
            .field("invite_pending_open", &self.invite_pending_open)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<SettingsEvent> for SettingsController {}

impl SettingsController {
    pub(in crate::app) fn new(
        store_root: PathBuf,
        initial_font_size: u8,
        initial_local_engine: &LocalEngineSettings,
        pending_inputs: PendingInputQueue,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx));
        let font_size_field = cx.new(|cx| InputState::new(window, cx));
        font_size_field.update(cx, |state, cx| {
            state.set_value(initial_font_size.to_string(), window, cx);
        });
        let invite_email = cx.new(|cx| InputState::new(window, cx));
        let invite_book = invite_view::load(&store_root);
        let (local_engine_fields, mut subscriptions) =
            LocalEngineFields::new(initial_local_engine, window, cx);
        subscriptions.extend([
            cx.subscribe(&query, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&invite_email, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(
                &font_size_field,
                |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.touch_font_size(cx);
                    }
                },
            ),
        ]);
        Self {
            page: Page::General,
            picker: Picker::None,
            query,
            appearance_known: false,
            appearance_forced: None,
            font_size_field,
            local_engine_fields,
            invite_panel: InviteTab::Share,
            invite_status: None,
            invite_code: invite_book.code,
            invite_inbound_code: None,
            invite_pending_open: false,
            invite_emails: invite_book.emails,
            invite_persist_blocked: invite_book.persist_blocked,
            invite_email,
            pending_inputs,
            store_root,
            _subscriptions: subscriptions,
        }
    }

    pub(in crate::app) const fn page(&self) -> Page {
        self.page
    }
    pub(in crate::app) const fn picker(&self) -> Picker {
        self.picker
    }
    pub(in crate::app) const fn query(&self) -> &Entity<InputState> {
        &self.query
    }
    pub(in crate::app) const fn font_size_field(&self) -> &Entity<InputState> {
        &self.font_size_field
    }
    pub(super) const fn local_engine_fields(&self) -> &LocalEngineFields {
        &self.local_engine_fields
    }
    pub(in crate::app) fn store_root(&self) -> &Path {
        &self.store_root
    }
    pub(super) const fn invite_panel(&self) -> InviteTab {
        self.invite_panel
    }
    pub(in crate::app) const fn invite_status(&self) -> Option<&'static str> {
        self.invite_status
    }
    pub(in crate::app) fn invite_inbound_code(&self) -> Option<&str> {
        self.invite_inbound_code.as_deref()
    }
    #[cfg(test)]
    pub(in crate::app) const fn invite_pending_open(&self) -> bool {
        self.invite_pending_open
    }
    pub(in crate::app) fn invite_emails(&self) -> &[String] {
        &self.invite_emails
    }
    pub(in crate::app) const fn invite_email(&self) -> &Entity<InputState> {
        &self.invite_email
    }
    fn invite_link(&self) -> String {
        invite_view::invite_link(&self.invite_code)
    }

    pub(in crate::app) fn emit_event(
        event: SettingsEvent,
        cx: &mut Context<'_, Self>,
    ) {
        cx.emit(event);
    }

    /// Selects `page` for an explicit host-driven Settings open without
    /// emitting dialog-open or about-page events (the host owns both
    /// synchronously).
    pub(in crate::app) fn open_page(
        &mut self,
        page: Page,
        cx: &mut Context<'_, Self>,
    ) {
        self.page = page;
        self.picker = Picker::None;
        cx.notify();
    }
    pub(in crate::app) fn select_page(
        &mut self,
        page: Page,
        cx: &mut Context<'_, Self>,
    ) {
        self.page = page;
        self.picker = Picker::None;
        if page == Page::About {
            cx.emit(SettingsEvent::AboutPageOpened);
        }
        cx.notify();
    }
    pub(in crate::app) fn close(&mut self, cx: &mut Context<'_, Self>) {
        self.pick_and_emit(SettingsEvent::CloseSettingsDialog, cx);
    }
    pub(in crate::app) fn close_picker(&mut self, cx: &mut Context<'_, Self>) {
        self.set_picker(Picker::None, cx);
    }
    fn set_picker(&mut self, picker: Picker, cx: &mut Context<'_, Self>) {
        if self.picker != picker {
            self.picker = picker;
            cx.notify();
        }
    }
    pub(in crate::app) fn toggle_picker(
        &mut self,
        picker: Picker,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = if self.picker == picker {
            Picker::None
        } else {
            picker
        };
        cx.notify();
    }
    pub(in crate::app) fn clear_query(&mut self, cx: &mut Context<'_, Self>) {
        self.pending_inputs.set_input(&self.query, "", cx);
    }
    pub(in crate::app) fn choose_locale(
        &mut self,
        locale: Locale,
        cx: &mut Context<'_, Self>,
    ) {
        self.pick_and_emit(SettingsEvent::LocaleChanged(locale), cx);
    }
    pub(in crate::app) fn set_theme_mode(
        &mut self,
        mode: ThemeMode,
        cx: &mut Context<'_, Self>,
    ) {
        self.pick_and_emit(SettingsEvent::SetThemeMode(mode), cx);
    }
    pub(in crate::app) fn set_accent(
        &mut self,
        accent: Accent,
        cx: &mut Context<'_, Self>,
    ) {
        self.pick_and_emit(SettingsEvent::SetAccent(accent), cx);
    }
    pub(in crate::app) fn set_density(
        &mut self,
        density: Density,
        cx: &mut Context<'_, Self>,
    ) {
        self.pick_and_emit(SettingsEvent::SetDensity(density), cx);
    }
    fn pick_and_emit(
        &mut self,
        event: SettingsEvent,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = Picker::None;
        cx.emit(event);
        cx.notify();
    }

    /// Synchronizes forced OS window appearance for `mode` and returns whether
    /// the resolved theme should render in dark mode.
    pub(in crate::app) fn sync_window_appearance(
        &mut self,
        mode: ThemeMode,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> bool {
        let forced = match mode {
            ThemeMode::Light => Some(WindowAppearance::Light),
            ThemeMode::Dark => Some(WindowAppearance::Dark),
            ThemeMode::Auto => None,
        };
        if !self.appearance_known || self.appearance_forced != forced {
            self.appearance_known = true;
            self.appearance_forced = forced;
            cx.set_window_appearance(forced);
        }
        let system_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        match mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => system_dark,
        }
    }

    fn touch_font_size(&self, cx: &mut Context<'_, Self>) {
        let raw = self.font_size_field.read(cx).value().to_string();
        let digits: String =
            raw.chars().filter(char::is_ascii_digit).take(2).collect();
        if digits != raw {
            self.pending_inputs
                .set_input(&self.font_size_field, digits, cx);
            return;
        }
        let Ok(value) = digits.parse::<u8>() else {
            return;
        };
        if digits.len() < 2 && value < 12 {
            return;
        }
        let clamped = value.clamp(12, 16);
        if clamped != value {
            self.pending_inputs.set_input(
                &self.font_size_field,
                clamped.to_string(),
                cx,
            );
        }
        cx.emit(SettingsEvent::SetFontSize(clamped));
        cx.notify();
    }

    pub(in crate::app) fn open_invite_with_status(
        &mut self,
        status: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        self.invite_panel = InviteTab::Share;
        self.invite_status = status;
        self.invite_pending_open = false;
        cx.notify();
    }
    pub(in crate::app) fn close_invite(&mut self, cx: &mut Context<'_, Self>) {
        self.invite_status = None;
        self.invite_pending_open = false;
        cx.emit(SettingsEvent::CloseInviteDialog);
        cx.notify();
    }
    pub(super) fn show_invite_panel(
        &mut self,
        panel: InviteTab,
        cx: &mut Context<'_, Self>,
    ) {
        self.invite_panel = panel;
        cx.notify();
    }
    pub(in crate::app) fn copy_invite(&mut self, cx: &mut Context<'_, Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.invite_link()));
        self.invite_status = Some("invite.copied");
        cx.notify();
    }
    pub(in crate::app) fn share_invite(&mut self, cx: &mut Context<'_, Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.invite_link()));
        self.invite_status = Some("invite.share_local");
        cx.notify();
    }
    pub(in crate::app) fn send_invite(&mut self, cx: &mut Context<'_, Self>) {
        let email = self.invite_email.read(cx).value();
        if !invite_view::remember(&mut self.invite_emails, &email) {
            self.invite_status = Some("invite.bad_email");
            cx.notify();
            return;
        }
        if !self.invite_persist_blocked {
            invite_view::save(
                &self.store_root,
                &self.invite_code,
                &self.invite_emails,
            );
        }
        self.pending_inputs.set_input(&self.invite_email, "", cx);
        self.invite_status = Some("invite.email_saved");
        cx.notify();
    }
    /// Records an inbound invite deep-link code. Returns `true` when the host
    /// should synchronously open the Invite modal (already signed in).
    pub(in crate::app) fn receive_invite_code(
        &mut self,
        code: String,
        signed_in: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        self.invite_inbound_code = Some(code);
        if signed_in {
            self.open_invite_with_status(Some("invite.deep_link_received"), cx);
            true
        } else {
            self.invite_pending_open = true;
            self.invite_status = Some("invite.deep_link_received");
            cx.notify();
            false
        }
    }

    /// Consumes a deferred invite deep-link once signed in. Returns `true`
    /// when the host should synchronously open the Invite modal.
    pub(in crate::app) fn flush_pending_invite(
        &mut self,
        signed_in: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if signed_in && self.invite_pending_open {
            self.open_invite_with_status(Some("invite.deep_link_received"), cx);
            true
        } else {
            false
        }
    }
    pub(in crate::app) fn reset_for_sign_out(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = Picker::None;
        self.invite_status = None;
        self.invite_pending_open = false;
        self.invite_inbound_code = None;
        cx.notify();
    }
}
