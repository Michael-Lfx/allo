//! Email OTP authentication state controller (`Entity<AuthController>`).

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use flowy_auth::{
    AuthClient, AuthError, EMAIL_OTP_COOLDOWN_SECS, EMAIL_OTP_LENGTH,
    normalize_otp,
};
use gpui::{
    Context, Entity, EventEmitter, Subscription, Task, Window, prelude::*,
};
use gpui_kit::base::input::{InputEvent, InputState};

use crate::app::runtime::background_worker;
use crate::app::state::{LoginPhase, LoginStep, PendingInputQueue};
use crate::session::{Session, SessionStore};

/// Host-level side effects emitted by [`AuthController`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum AuthEvent {
    SignedIn(Session),
    ProfileReady,
}

/// Owns email OTP login state, persisted session storage, and auth tasks.
pub(in crate::app) struct AuthController {
    session: Option<Session>,
    email: Entity<InputState>,
    code: Entity<InputState>,
    step: LoginStep,
    phase: LoginPhase,
    message: Option<&'static str>,
    pending_req_no: Option<String>,
    attempted_code: String,
    cooldown_left: u64,
    generation: u64,
    cooldown_generation: u64,
    task: Option<Task<()>>,
    cooldown_task: Option<Task<()>>,
    store: SessionStore,
    pending_inputs: PendingInputQueue,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for AuthController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthController")
            .field("signed_in", &self.session.is_some())
            .field("step", &self.step)
            .field("phase", &self.phase)
            .field("message", &self.message)
            .field("cooldown_left", &self.cooldown_left)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<AuthEvent> for AuthController {}

impl AuthController {
    pub(in crate::app) fn new(
        store_root: PathBuf,
        initial_session: Option<Session>,
        pending_inputs: PendingInputQueue,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let email = cx.new(|cx| InputState::new(window, cx));
        let code = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe(&email, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&code, |this, _, _: &InputEvent, cx| {
                this.on_otp_changed(cx);
            }),
        ];
        let mut controller = Self {
            session: initial_session,
            email,
            code,
            step: LoginStep::Email,
            phase: LoginPhase::Idle,
            message: None,
            pending_req_no: None,
            attempted_code: String::new(),
            cooldown_left: 0,
            generation: 0,
            cooldown_generation: 0,
            task: None,
            cooldown_task: None,
            store: SessionStore::new(store_root),
            pending_inputs,
            _subscriptions: subscriptions,
        };
        controller.schedule_profile(1, cx);
        controller
    }

    pub(in crate::app) const fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }
    pub(in crate::app) const fn email(&self) -> &Entity<InputState> {
        &self.email
    }
    pub(in crate::app) const fn code(&self) -> &Entity<InputState> {
        &self.code
    }
    pub(in crate::app) const fn step(&self) -> LoginStep {
        self.step
    }
    pub(in crate::app) const fn phase(&self) -> LoginPhase {
        self.phase
    }
    pub(in crate::app) const fn message(&self) -> Option<&'static str> {
        self.message
    }
    pub(in crate::app) const fn cooldown_left(&self) -> u64 {
        self.cooldown_left
    }

    pub(in crate::app) fn submit_login(&mut self, cx: &mut Context<'_, Self>) {
        match self.step {
            LoginStep::Email => self.send_login_code(cx),
            LoginStep::Otp => self.verify_login_code(cx),
        }
    }

    pub(in crate::app) fn send_login_code(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.is_busy() || self.cooldown_left > 0 {
            return;
        }
        let email = self.email.read(cx).value().to_string();
        let generation = self.bump_generation();
        self.phase = LoginPhase::Sending;
        self.message = None;
        self.attempted_code.clear();
        self.pending_inputs.set_input(&self.code, "", cx);
        cx.notify();

        let client = AuthClient::from_env();
        self.task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-auth-otp",
            move || client.send_email_code(&email),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |ctrl, result, cx| {
                if ctrl.generation != generation {
                    return;
                }
                match result {
                    Ok(req_no) => {
                        ctrl.pending_req_no = Some(req_no);
                        ctrl.step = LoginStep::Otp;
                        ctrl.phase = LoginPhase::Idle;
                        ctrl.message = Some("login.code_sent");
                        ctrl.start_login_cooldown(cx);
                    }
                    Err(error) => {
                        ctrl.phase = LoginPhase::Idle;
                        ctrl.message = Some(error.key());
                    }
                }
                cx.notify();
            },
        ) {
            self.task = Some(task);
        }
    }

    fn verify_login_code(&mut self, cx: &mut Context<'_, Self>) {
        if self.is_busy() {
            return;
        }
        let Some(req_no) = self.pending_req_no.clone() else {
            self.message = Some("login.send_first");
            cx.notify();
            return;
        };
        let email = self.email.read(cx).value().to_string();
        let code = normalize_otp(self.code.read(cx).value().as_ref());
        if code.len() != EMAIL_OTP_LENGTH {
            self.message = Some(AuthError::OtpRequired.key());
            cx.notify();
            return;
        }
        self.attempted_code.clone_from(&code);
        let generation = self.bump_generation();
        self.phase = LoginPhase::Verifying;
        self.message = Some("login.verifying");
        cx.notify();

        let client = AuthClient::from_env();
        self.task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-auth-vfy",
            move || client.complete_login(&email, &code, &req_no),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |ctrl, result, cx| {
                if ctrl.generation != generation {
                    return;
                }
                match result {
                    Ok(session) => {
                        if let Err(error) = ctrl.store.save(&session) {
                            ctrl.phase = LoginPhase::Idle;
                            ctrl.message = Some(error.key());
                            cx.notify();
                            return;
                        }
                        ctrl.attempted_code.clear();
                        ctrl.pending_inputs.set_input(&ctrl.code, "", cx);
                        ctrl.session = Some(session.clone());
                        ctrl.phase = LoginPhase::Success;
                        ctrl.message = Some("login.success");
                        ctrl.pending_req_no = None;
                        ctrl.cancel_cooldown();
                        ctrl.schedule_profile(1, cx);
                        cx.emit(AuthEvent::SignedIn(session));
                    }
                    Err(AuthError::InvalidCode) => {
                        ctrl.phase = LoginPhase::Idle;
                        ctrl.attempted_code.clear();
                        ctrl.pending_inputs.set_input(&ctrl.code, "", cx);
                        ctrl.message = Some(AuthError::InvalidCode.key());
                    }
                    Err(AuthError::SessionExpired) => {
                        ctrl.phase = LoginPhase::Idle;
                        ctrl.pending_req_no = None;
                        ctrl.attempted_code.clear();
                        ctrl.pending_inputs.set_input(&ctrl.code, "", cx);
                        ctrl.cancel_cooldown();
                        ctrl.message = Some(AuthError::SessionExpired.key());
                    }
                    Err(error) => {
                        ctrl.phase = LoginPhase::Idle;
                        ctrl.message = Some(error.key());
                    }
                }
                cx.notify();
            },
        ) {
            self.task = Some(task);
        }
    }

    pub(in crate::app) fn on_otp_changed(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.phase != LoginPhase::Idle {
            return;
        }
        if self.session.is_some() || self.step != LoginStep::Otp {
            cx.notify();
            return;
        }
        let raw = self.code.read(cx).value().to_string();
        let normalized = normalize_otp(&raw);
        if normalized != raw {
            self.pending_inputs
                .set_input(&self.code, normalized.clone(), cx);
        }
        cx.notify();
        if normalized.len() == EMAIL_OTP_LENGTH
            && normalized != self.attempted_code
            && self.phase == LoginPhase::Idle
        {
            self.verify_login_code(cx);
        }
    }

    pub(in crate::app) fn reset_login_to_email(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let _ = self.bump_generation();
        self.cancel_cooldown();
        self.step = LoginStep::Email;
        self.phase = LoginPhase::Idle;
        self.message = None;
        self.pending_req_no = None;
        self.attempted_code.clear();
        self.task = None;
        self.pending_inputs.set_input(&self.code, "", cx);
        cx.notify();
    }

    pub(in crate::app) fn run_login_diagnose(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if matches!(self.phase, LoginPhase::Sending | LoginPhase::Verifying) {
            return;
        }
        let generation = self.bump_generation();
        self.message = Some("login.diagnose_running");
        cx.notify();

        let client = AuthClient::from_env();
        self.task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-auth-net",
            move || client.diagnose_network(),
            |_| false,
            move |ctrl, ok, cx| {
                if ctrl.generation != generation {
                    return;
                }
                ctrl.message = Some(if ok {
                    "login.diagnose_ok"
                } else {
                    "login.diagnose_failed"
                });
                cx.notify();
            },
        ) {
            self.task = Some(task);
        }
    }

    // A successful OTP exchange may precede the first successful /user/me.
    // Reuse the login task slot so signing out cancels both timers and polling.
    fn schedule_profile(&mut self, delay: u64, cx: &Context<'_, Self>) {
        if self.session.as_ref().is_none_or(|s| s.user_id.is_some()) {
            return;
        }
        let generation = self.generation;
        self.task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(delay))
                .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.generation == generation {
                    ctrl.fetch_profile(delay, cx);
                }
            });
        }));
    }

    fn fetch_profile(&mut self, delay: u64, cx: &mut Context<'_, Self>) {
        let Some(original) =
            self.session.clone().filter(|s| s.user_id.is_none())
        else {
            return;
        };
        let generation = self.generation;
        let token = original.access_token.clone();
        let client = AuthClient::from_env();
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-auth-me",
            move || client.fetch_me(&token),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |ctrl, result, cx| {
                if ctrl.generation != generation
                    || ctrl.session.as_ref() != Some(&original)
                {
                    return;
                }
                match result {
                    Ok(profile) => {
                        let session = Session {
                            user_id: Some(profile.id),
                            ..original
                        };
                        if ctrl.store.save(&session).is_ok() {
                            ctrl.session = Some(session);
                            cx.emit(AuthEvent::ProfileReady);
                            cx.notify();
                            return;
                        }
                    }
                    Err(
                        AuthError::SessionExpired | AuthError::AuthRequired,
                    ) => return,
                    Err(_) => {}
                }
                ctrl.schedule_profile((delay * 2).min(60), cx);
            },
        ) {
            self.task = Some(task);
        }
    }

    fn start_login_cooldown(&mut self, cx: &Context<'_, Self>) {
        self.cooldown_generation = self.cooldown_generation.saturating_add(1);
        let cooldown_generation = self.cooldown_generation;
        self.cooldown_left = EMAIL_OTP_COOLDOWN_SECS;
        self.cooldown_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let cont = weak
                    .update(cx, |ctrl, cx| {
                        if ctrl.cooldown_generation != cooldown_generation
                            || ctrl.cooldown_left == 0
                        {
                            return false;
                        }
                        ctrl.cooldown_left =
                            ctrl.cooldown_left.saturating_sub(1);
                        cx.notify();
                        ctrl.cooldown_left > 0
                    })
                    .unwrap_or(false);
                if !cont {
                    break;
                }
            }
        }));
    }

    /// Cancels all in-flight auth work, clears persisted session storage, and
    /// resets login form fields for sign-out.
    pub(in crate::app) fn reset_for_sign_out(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let _ = self.bump_generation();
        self.cancel_cooldown();
        self.task = None;
        self.store.clear();
        self.session = None;
        self.step = LoginStep::Email;
        self.phase = LoginPhase::Idle;
        self.message = None;
        self.pending_req_no = None;
        self.attempted_code.clear();
        self.pending_inputs.set_input(&self.email, "", cx);
        self.pending_inputs.set_input(&self.code, "", cx);
        cx.notify();
    }

    const fn is_busy(&self) -> bool {
        matches!(
            self.phase,
            LoginPhase::Sending | LoginPhase::Verifying | LoginPhase::Success
        )
    }

    const fn bump_generation(&mut self) -> u64 {
        self.generation = self.generation.saturating_add(1);
        self.generation
    }

    fn cancel_cooldown(&mut self) {
        self.cooldown_generation = self.cooldown_generation.saturating_add(1);
        self.cooldown_left = 0;
        self.cooldown_task = None;
    }

    #[cfg(test)]
    pub(in crate::app) fn set_session_for_test(
        &mut self,
        session: Option<Session>,
    ) {
        self.session = session;
    }

    #[cfg(test)]
    pub(in crate::app) const fn has_task_for_test(&self) -> bool {
        self.task.is_some()
    }

    #[cfg(test)]
    pub(in crate::app) const fn generation_for_test(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    pub(in crate::app) fn attempted_code_for_test(&self) -> &str {
        &self.attempted_code
    }

    #[cfg(test)]
    pub(in crate::app) fn set_otp_state_for_test(
        &mut self,
        step: LoginStep,
        phase: LoginPhase,
        cooldown_left: u64,
        pending_req_no: Option<String>,
        attempted_code: String,
    ) {
        self.step = step;
        self.phase = phase;
        self.cooldown_left = cooldown_left;
        self.pending_req_no = pending_req_no;
        self.attempted_code = attempted_code;
    }

    #[cfg(test)]
    pub(in crate::app) const fn set_phase_for_test(
        &mut self,
        phase: LoginPhase,
    ) {
        self.phase = phase;
    }
}
