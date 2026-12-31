use crate::{
    ipc::Failure,
    workspace::{Running, Workspace},
};
use flowy_account::{
    AuthClient, AuthError, EMAIL_OTP_LENGTH, Session, SessionStore,
    normalize_email,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::broadcast, time::Instant};
use uuid::Uuid;

struct Challenge {
    id: String,
    email: String,
    reference: String,
    issued: Instant,
}

struct State {
    running: Option<Arc<Running>>,
    login: Uuid,
    visible: bool,
    epoch: String,
    requests: HashSet<String>,
    active: Option<Session>,
    challenge: Option<Challenge>,
    checking: bool,
    denied_credential: Option<[u8; 32]>,
    pending_cleanup: bool,
}

impl State {
    fn view(&self, status: &str) -> Value {
        let profile = self.active.as_ref().map(
            |session| json!({"displayName":session.display_name,"plan":null}),
        );
        json!({"epoch":self.epoch,"state":status,"profile":profile})
    }

    fn signed_out(&self) -> Result<(), Failure> {
        if self.active.is_some() {
            return Err(Failure::Forbidden);
        }
        if self.pending_cleanup {
            return Err(Failure::Unavailable);
        }
        Ok(())
    }
}

pub(crate) struct SessionGate {
    pub(crate) workspace: Workspace,
    pub(crate) store: SessionStore,
    pub(crate) auth: AuthClient,
    pub(crate) events: broadcast::Sender<Value>,
    state: Mutex<State>,
    // Only identity exchanges serialize. Logout can invalidate a blocked exchange.
    exchange: Mutex<()>,
}

impl SessionGate {
    pub(crate) fn new(root: PathBuf, auth: AuthClient) -> Self {
        Self {
            store: SessionStore::for_config(root.clone(), auth.config()),
            workspace: Workspace::new(&root),
            auth,
            events: broadcast::channel(32).0,
            state: Mutex::new(State {
                visible: false,
                running: None,
                login: Uuid::now_v7(),
                epoch: Uuid::now_v7().to_string(),
                requests: HashSet::new(),
                active: None,
                challenge: None,
                checking: false,
                denied_credential: None,
                pending_cleanup: false,
            }),
            exchange: Mutex::new(()),
        }
    }

    fn lock(
        &self,
        epoch: Option<&str>,
    ) -> Result<MutexGuard<'_, State>, Failure> {
        let guard = self.state.lock().map_err(|_| Failure::Unavailable)?;
        if epoch.is_some_and(|e| e != guard.epoch) {
            return Err(Failure::StaleEpoch);
        }
        Ok(guard)
    }

    pub(crate) fn register(&self, request: &str) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "window unavailable".to_owned())?;
        if !state.requests.insert(request.to_owned()) {
            return Err("duplicate request id".to_owned());
        }
        Ok(())
    }

    pub(crate) fn window_closed(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.visible = false;
            self.workspace.clear_sources();
            self.workspace.files.forget(&state.epoch);
            state.epoch = Uuid::now_v7().to_string();
            state.requests.clear();
            state.challenge = None;
            state.checking = false;
        }
    }

    fn replace(&self, state: &mut State, active: Option<Session>) {
        state.login = Uuid::now_v7();
        state.denied_credential = None;
        if let Some(running) = state.running.take() {
            running.gateway.revoke();
        }
        self.workspace.clear_sources();
        self.workspace.files.forget(&state.epoch);
        state.visible = active.is_some();
        let previous =
            std::mem::replace(&mut state.epoch, Uuid::now_v7().to_string());
        state.active = active;
        state.challenge = None;
        state.checking = false;
        let _=self.events.send(json!({
            "v":1,"epoch":previous,"seq":"0","kind":"session","taskId":null,"turnId":null
        }));
    }

    pub(crate) fn confirm(
        self: &Arc<Self>,
        epoch: Option<&str>,
    ) -> Result<Value, Failure> {
        let _exchange =
            self.exchange.lock().map_err(|_| Failure::Unavailable)?;
        let (generation, login, cached, credential) = {
            let mut state = self.lock(epoch)?;
            if state.pending_cleanup {
                return Ok(state.view("signedOut"));
            }
            let Some(cached) = self.store.load() else {
                if state.active.is_some() {
                    self.replace(&mut state, None);
                    return Ok(state.view("reauthRequired"));
                }
                return Ok(state.view("signedOut"));
            };
            let credential = Sha256::digest(&cached.access_token).into();
            if state.denied_credential == Some(credential) {
                return Ok(state.view("reauthRequired"));
            }
            state.checking = true;
            (state.epoch.clone(), state.login, cached, credential)
        };
        let result = self.auth.confirm_session(
            cached.access_token.clone(),
            &cached.email,
            cached.user_id,
        );
        let mut state = self.lock(None)?;
        let closed = state.epoch != generation;
        let denied = matches!(
            result,
            Err(AuthError::AuthRequired | AuthError::SessionExpired)
        );
        // Closing a window retires its reply, but cannot undo a denial
        // of the same login. A changed login or cache owns its own check.
        if state.login != login || (closed && !denied) {
            return Err(Failure::StaleEpoch);
        }
        state.checking = false;
        if self.store.load().as_ref() != Some(&cached) {
            if closed {
                return Err(Failure::StaleEpoch);
            }
            self.replace(&mut state, None);
            return Ok(state.view("reauthRequired"));
        }
        match result {
            Ok(session) => {
                if state.active.as_ref().is_some_and(|last| {
                    last.access_token == session.access_token
                        && last.user_id == session.user_id
                }) {
                    state.active = Some(session);
                    state.visible = true;
                } else {
                    self.replace(&mut state, Some(session));
                }
                self.signed_in(state)
            }
            Err(_) => {
                if state.active.is_some() {
                    self.replace(&mut state, None);
                }
                if denied {
                    state.denied_credential = Some(credential);
                }
                if closed {
                    return Err(Failure::StaleEpoch);
                }
                Ok(state.view(if denied {
                    "reauthRequired"
                } else {
                    "unverified"
                }))
            }
        }
    }

    pub(crate) fn begin(
        &self,
        epoch: &str,
        email: &str,
    ) -> Result<Value, Failure> {
        let _exchange =
            self.exchange.lock().map_err(|_| Failure::Unavailable)?;
        let email = normalize_email(email);
        {
            let mut state = self.lock(Some(epoch))?;
            state.signed_out()?;
            state.challenge = None;
        }
        let result = self.auth.send_email_code(&email);
        let mut state = self.lock(Some(epoch))?;
        let reference = result.map_err(login_failure)?;
        if reference.trim().is_empty() {
            return Err(Failure::Unavailable);
        }
        let id = Uuid::now_v7().to_string();
        state.challenge = Some(Challenge {
            id: id.clone(),
            email,
            reference,
            issued: Instant::now(),
        });
        Ok(json!({"challengeId":id}))
    }

    pub(crate) fn finish(
        self: &Arc<Self>,
        epoch: &str,
        id: &str,
        code: &str,
    ) -> Result<Value, Failure> {
        let _exchange =
            self.exchange.lock().map_err(|_| Failure::Unavailable)?;
        let challenge = {
            let mut state = self.lock(Some(epoch))?;
            state.signed_out()?;
            if code.len() != EMAIL_OTP_LENGTH
                || !code.bytes().all(|c| c.is_ascii_digit())
            {
                return Err(Failure::InvalidInput);
            }
            state
                .challenge
                .take_if(|challenge| challenge.id == id)
                .filter(|challenge| {
                    challenge.issued.elapsed() < Duration::from_secs(300)
                })
                .ok_or(Failure::InvalidInput)?
        };
        let token = self.auth.login_by_email(
            &challenge.email,
            code,
            &challenge.reference,
        );
        drop(self.lock(Some(epoch))?);
        let session = self.auth.confirm_session(
            token.map_err(login_failure)?,
            &challenge.email,
            None,
        );
        let mut state = self.lock(Some(epoch))?;
        let session = session.map_err(login_failure)?;
        self.store
            .save(&session)
            .map_err(|_| Failure::Unavailable)?;
        self.replace(&mut state, Some(session));
        self.signed_in(state)
    }

    fn signed_in(
        self: &Arc<Self>,
        state: MutexGuard<'_, State>,
    ) -> Result<Value, Failure> {
        if state.running.is_some() {
            return Ok(state.view("signedIn"));
        }
        let (login, epoch) = (state.login, state.epoch.clone());
        drop(state);
        self.workspace.restore_plans(self, login);
        Ok(self.lock(Some(&epoch))?.view("signedIn"))
    }

    pub(crate) fn logout(&self, epoch: &str) -> Result<Value, Failure> {
        let mut state = self.lock(Some(epoch))?;
        self.replace(&mut state, None);
        state.pending_cleanup = self.store.clear().is_err();
        if state.pending_cleanup {
            return Err(Failure::Unavailable);
        }
        Ok(state.view("signedOut"))
    }

    pub(crate) fn visible_epoch(&self) -> Option<String> {
        let state = self.lock(None).ok()?;
        (state.visible && !state.checking && state.active.is_some())
            .then(|| state.epoch.clone())
    }

    /// A hidden window has no live IPC epoch. The existing workspace may still
    /// deliver approved plans until the original login is revoked.
    pub(crate) fn background(
        &self,
        running: &Running,
    ) -> Result<Session, Failure> {
        let state = self.lock(None)?;
        if state.checking
            || running.gateway.is_revoked()
            || !state
                .running
                .as_ref()
                .is_some_and(|active| std::ptr::eq(active.as_ref(), running))
        {
            return Err(Failure::AuthRequired);
        }
        state.active.clone().ok_or(Failure::AuthRequired)
    }

    pub(crate) fn running(
        &self,
        epoch: &str,
    ) -> Result<Option<Arc<Running>>, Failure> {
        let state = self.lock(Some(epoch))?;
        if !state.visible || state.checking {
            return Err(Failure::AuthRequired);
        }
        Ok(state.running.clone())
    }

    pub(crate) fn install(
        self: &Arc<Self>,
        epoch: &str,
        open: impl FnOnce() -> Result<Running, Failure>,
    ) -> Result<Arc<Running>, Failure> {
        let mut state = self.lock(Some(epoch))?;
        if !state.visible || state.checking {
            return Err(Failure::AuthRequired);
        }
        if state.running.is_some() {
            return Err(Failure::Unavailable);
        }
        self.attach(&mut state, open()?)
    }

    pub(crate) fn restore(
        self: &Arc<Self>,
        login: Uuid,
        open: impl FnOnce(&Session) -> Result<Option<Running>, Failure>,
    ) -> Result<(), Failure> {
        let mut state = self.lock(None)?;
        if state.login != login || state.running.is_some() {
            return Ok(());
        }
        if state.checking {
            return Err(Failure::Unavailable);
        }
        let session = state.active.as_ref().ok_or(Failure::AuthRequired)?;
        if let Some(running) = open(session)? {
            self.attach(&mut state, running)?;
        }
        Ok(())
    }

    fn attach(
        self: &Arc<Self>,
        state: &mut State,
        running: Running,
    ) -> Result<Arc<Running>, Failure> {
        let running = Arc::new(running);
        self.workspace.wire_sources(self, &running)?;
        self.workspace.wire_task_files(self, &running)?;
        self.workspace.wire_skills(self, &running)?;
        self.workspace.wire_commands(self, &running)?;
        self.workspace.wire_chat_host(self, &running)?;
        running.wire_memory()?;
        if self.workspace.has_project_picker() {
            self.workspace.wire_projects(self, &running)?;
        }
        self.workspace.wire_applications(self, &running)?;
        state.running = Some(running.clone());
        running.watch(self);
        Ok(running)
    }

    pub(crate) fn notify(&self, running: &Arc<Running>, seq: u64) {
        let Some(epoch) = self.visible_epoch() else {
            return;
        };
        if self.authorized(&epoch).is_err() {
            return;
        }
        if let Ok(state) = self.lock(Some(&epoch))
            && state.visible
            && !state.checking
            && state
                .running
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, running))
        {
            let _=self.events.send(json!({"v":1,"epoch":epoch,"kind":"workspace","seq":seq.to_string(),"taskId":null,"turnId":null}));
        }
    }

    pub(crate) fn authorized(&self, epoch: &str) -> Result<Session, Failure> {
        let mut state = self.lock(Some(epoch))?;
        if state.checking || !state.visible {
            return Err(Failure::AuthRequired);
        }
        let active = state.active.as_ref().ok_or(Failure::AuthRequired)?;
        if !self.store.load().is_some_and(|stored| {
            stored.access_token == active.access_token
                && stored.user_id.is_none_or(|id| Some(id) == active.user_id)
        }) {
            self.replace(&mut state, None);
            return Err(Failure::AuthRequired);
        }
        Ok(active.clone())
    }
}

fn login_failure(error: AuthError) -> Failure {
    match error {
        AuthError::InvalidEmail
        | AuthError::InvalidCode
        | AuthError::OtpRequired
        | AuthError::SessionExpired => Failure::InvalidInput,
        AuthError::AuthRequired => Failure::AuthRequired,
        _ => Failure::Unavailable,
    }
}
