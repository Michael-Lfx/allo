//! Durable receipts are derived from the original message and its task links.
use super::{Harness, Message, Task, chat::Store, concierge};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::error::SendError;

/// Verified by the local upload owner, never deserialized from a request.
pub struct UploadBinding {
    pub upload_id: String,
    pub sha256: String,
    pub name: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Input {
    pub input_id: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub task_id: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub expected_revision: Option<String>,
    pub kind: InputKind,
    pub text: String,
    pub upload_ids: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub wait_id: Option<String>,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum InputKind {
    #[default]
    Message,
    Pause,
    Resume,
    Stop,
    Approve,
    Decline,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub input_id: String,
    pub intake: &'static str,
    pub message_id: Option<String>,
    pub turn_id: Option<String>,
    pub disposition: Option<&'static str>,
    pub links: Vec<InputLink>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputLink {
    pub task_id: String,
    pub revision: String,
    pub received: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    InvalidInput,
    NotFound,
    AssetChanged,
    Unsupported,
    Unavailable,
    Unconfirmed,
    Conflict,
    StaleRevision(u64),
    StaleWait,
}

impl InputError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "INVALID_INPUT",
            Self::NotFound => "NOT_FOUND",
            Self::AssetChanged => "ASSET_CHANGED",
            Self::Unsupported => "UNSUPPORTED",
            Self::Unavailable => "UNAVAILABLE",
            Self::Unconfirmed => "UNCONFIRMED",
            Self::Conflict => "INPUT_CONFLICT",
            Self::StaleRevision(_) => "STALE_REVISION",
            Self::StaleWait => "STALE_WAIT",
        }
    }

    pub fn intake(self) -> &'static str {
        match self {
            Self::Conflict => "accepted",
            Self::Unconfirmed => "unknown",
            _ => "notAccepted",
        }
    }
}

fn validate_key(key: &str) -> Result<(), InputError> {
    if uuid::Uuid::try_parse(key).is_ok_and(|v| {
        v.get_variant() == uuid::Variant::RFC4122
            && v.get_version_num() == 7
            && v.to_string() == key
    }) {
        Ok(())
    } else {
        Err(InputError::InvalidInput)
    }
}

impl Receipt {
    fn new(key: &str, msg: Option<&Message>) -> Self {
        Self {
            input_id: key.to_owned(),
            intake: if msg.is_some() { "accepted" } else { "unknown" },
            message_id: msg.map(|m| m.id.clone()),
            turn_id: msg.and_then(|m| m.turn_id.clone()),
            disposition: match msg.map(|m| m.status.as_str()) {
                Some("queued") => Some("queued"),
                Some("running" | "done" | "started") => Some("started"),
                Some("steering") => Some("steering"),
                _ => None,
            },
            links: Vec::new(),
        }
    }

    fn lookup(db: &Store, msg: &Message) -> Result<Self, InputError> {
        let tasks =
            if let (Some(id), Some(_)) = (&msg.task_id, msg.control_revision) {
                vec![db.task(id).map_err(|_| InputError::Unconfirmed)?]
            } else {
                db.linked(&msg.id).map_err(|_| InputError::Unconfirmed)?
            };
        Self::from_tasks(msg, &tasks)
    }

    fn from_tasks(msg: &Message, tasks: &[Task]) -> Result<Self, InputError> {
        let mut receipt = Self::new(&msg.id, Some(msg));
        if let (Some(id), Some(rev)) = (&msg.task_id, msg.control_revision) {
            let task = tasks
                .iter()
                .find(|t| &t.id == id)
                .ok_or(InputError::Unconfirmed)?;
            receipt.link(task, rev, msg.kind == InputKind::Resume);
            return Ok(receipt);
        }
        for task in tasks {
            let revision = task
                .requests
                .iter()
                .filter(|r| r.parent == msg.id)
                .filter_map(|r| r.revision)
                .max()
                .or_else(|| (task.source == msg.id).then_some(1));
            if let Some(rev) = revision {
                receipt.link(task, rev, msg.task_id.is_some());
            }
        }
        Ok(receipt)
    }

    fn link(&mut self, task: &Task, revision: u64, direct: bool) {
        // A newer revision may advance received. A recorded landing belongs
        // to this specific input and survives later turns and recovery.
        if direct && self.turn_id.is_none() {
            self.disposition = if task.received == revision {
                Some("started")
            } else if task.status == "queued" && task.revision == revision {
                Some("queued")
            } else {
                None
            };
        }
        self.links.push(InputLink {
            task_id: task.id.clone(),
            revision: revision.to_string(),
            received: task.received.to_string(),
        });
    }
}

impl Input {
    fn matches(&self, saved: &Message, uploads: &[UploadBinding]) -> bool {
        self.text == saved.text
            && self.kind == saved.kind
            && self.task_id == saved.task_id
            && self.wait_id == saved.wait_id
            && self.expected_revision == saved.expected_revision
            && self.upload_ids == saved.upload_ids
            && (uploads.is_empty()
                || (uploads.iter().map(|u| &u.upload_id).eq(&saved.upload_ids)
                    && uploads
                        .iter()
                        .map(|u| &u.sha256)
                        .eq(&saved.upload_sha256)
                    && uploads.iter().map(|u| &u.name).eq(&saved.upload_names)))
    }

    fn validate(&self, uploads: &[UploadBinding]) -> Result<(), InputError> {
        if !uploads.iter().map(|u| &u.upload_id).eq(&self.upload_ids)
            || self.task_id.is_some() != self.expected_revision.is_some()
            || self.task_id.as_ref().is_some_and(|s| s.trim().is_empty())
            || self.wait_id.as_ref().is_some_and(|s| s.trim().is_empty())
            || (self.task_id.is_none()
                && (self.kind != InputKind::Message || self.wait_id.is_some()))
            || (self.kind == InputKind::Message
                && self.text.trim().is_empty()
                && uploads.is_empty())
        {
            return Err(InputError::InvalidInput);
        }
        let mut seen = std::collections::HashSet::new();
        let mut budget: usize = 64 * 1024;
        for upload in uploads {
            validate_key(&upload.upload_id)?;
            if !seen.insert(&upload.upload_id)
                || upload.name.trim().is_empty()
                || upload.name.contains(['/', '\\'])
                || upload.sha256.len() != 64
                || !upload.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return Err(InputError::InvalidInput);
            }
            budget = budget
                .checked_sub(upload.text.len())
                .ok_or(InputError::Unsupported)?;
        }
        Ok(())
    }
}

impl super::Snapshot {
    pub fn input_get(&self, key: &str) -> Result<Receipt, InputError> {
        validate_key(key)?;
        match self.messages.iter().find(|m| m.id == key && m.is_input()) {
            Some(saved) => Receipt::from_tasks(saved, &self.tasks),
            None => Ok(Receipt::new(key, None)),
        }
    }
    pub fn replay(&self, input: &Input) -> Result<Option<Receipt>, InputError> {
        validate_key(&input.input_id)?;
        let Some(saved) = self.messages.iter().find(|m| m.id == input.input_id)
        else {
            return Ok(None);
        };
        if !saved.is_input() {
            return Err(InputError::InvalidInput);
        }
        if !input.matches(saved, &[]) {
            return Err(InputError::Conflict);
        }
        Receipt::from_tasks(saved, &self.tasks).map(Some)
    }
}

impl Harness {
    /// Look up a committed input without enqueuing it. Absence is inconclusive.
    pub fn input_get(&self, key: &str) -> Result<Receipt, InputError> {
        validate_key(key)?;
        let db = self.inner.store().map_err(|_| InputError::Unconfirmed)?;
        match db.message(key).map_err(|_| InputError::Unconfirmed)? {
            Some(m) if m.is_input() => Receipt::lookup(&db, &m),
            _ => Ok(Receipt::new(key, None)),
        }
    }

    /// Prove that `task_id` is actively executing its current `revision` for
    /// this user input: either at the latest user-ordered request (including
    /// rapid amendments and late Main reordering) or along an unbroken
    /// internal review send-back chain after the highest user request revision.
    /// Stored receipt versions and receipt facts are never rewritten.
    pub fn input_work_scope(
        &self,
        key: &str,
        task_id: &str,
        revision: u64,
    ) -> bool {
        if key.is_empty()
            || task_id.is_empty()
            || revision == 0
            || self.inner.cancel.is_cancelled()
        {
            return false;
        }
        let Ok(db) = self.inner.store() else {
            return false;
        };
        let Ok(Some(msg)) = db.message(key) else {
            return false;
        };
        if msg.id != key
            || !msg.is_input()
            || msg.kind != InputKind::Message
            || msg.wait_id.is_some()
            || msg.control_revision.is_some()
            || msg.task_id.as_deref().is_some_and(|id| id != task_id)
        {
            return false;
        }
        let Ok(task) = db.task(task_id) else {
            return false;
        };
        if task.id != task_id
            || task.is_application()
            || task.private_action.is_some()
            || task.waiting.is_some()
            || task.revision != revision
            || !matches!(task.status.as_str(), "queued" | "running")
            || !db
                .active
                .get(task_id)
                .is_some_and(|token| !token.is_cancelled())
        {
            return false;
        }
        let Ok(receipt) = Receipt::lookup(&db, &msg) else {
            return false;
        };
        let Some(link_rev) = receipt
            .links
            .iter()
            .find(|l| l.task_id == task_id)
            .and_then(|l| l.revision.parse::<u64>().ok())
            .filter(|&rev| rev > 0)
        else {
            return false;
        };
        if !task
            .requests
            .first()
            .is_some_and(|r| r.parent == task.source && r.revision == Some(1))
            || !task.requests.last().is_some_and(|r| {
                r.parent == key && r.revision == Some(link_rev)
            })
        {
            return false;
        }
        let mut seen =
            std::collections::HashSet::with_capacity(task.requests.len());
        let mut max_request_rev = 0_u64;
        for req in &task.requests {
            let Some(req_rev) = req.revision else {
                return false;
            };
            if req.parent.is_empty()
                || req_rev == 0
                || req_rev > revision
                || !seen.insert(req_rev)
            {
                return false;
            }
            max_request_rev = max_request_rev.max(req_rev);
        }
        let reworks = revision - max_request_rev;
        if u64::try_from(task.feedback.len()).ok() != Some(reworks)
            || task.feedback.iter().any(|f| f.trim().is_empty())
        {
            return false;
        }
        // Running turns must have taken this revision's receipt. Queued turns
        // may assemble scope ahead of `take_turn`, including across rapid user
        // amendments, while internal send-backs always follow `revision - 1`.
        match task.status.as_str() {
            "running" => task.received == revision,
            "queued" if reworks == 0 => task.received < revision,
            "queued" => task.received.checked_add(1) == Some(revision),
            _ => false,
        }
    }

    pub fn input_submit(&self, input: Input) -> Result<Receipt, InputError> {
        self.input_submit_with_uploads(input, &[])
    }

    pub fn input_submit_with_uploads(
        &self,
        input: Input,
        uploads: &[UploadBinding],
    ) -> Result<Receipt, InputError> {
        self.submit_in("main", input, uploads)
    }

    pub fn topic_submit(
        &self,
        chat: &str,
        input: Input,
    ) -> Result<Receipt, InputError> {
        if chat == "main"
            || !self.inner.topic_active()
            || input.task_id.is_some()
            || !input.upload_ids.is_empty()
        {
            return Err(InputError::InvalidInput);
        }
        self.submit_in(chat, input, &[])
    }

    fn submit_in(
        &self,
        chat: &str,
        input: Input,
        uploads: &[UploadBinding],
    ) -> Result<Receipt, InputError> {
        let key = &input.input_id;
        validate_key(key)?;
        let mut db = self.inner.store().map_err(|_| InputError::Unconfirmed)?;
        let owner = input
            .task_id
            .as_deref()
            .and_then(|task| db.task(task).ok())
            .and_then(|t| t.origin_chat);
        let chat = owner.as_deref().unwrap_or(chat);
        if let Some(saved) =
            db.message(key).map_err(|_| InputError::Unconfirmed)?
        {
            if !saved.is_input() {
                return Err(InputError::InvalidInput);
            }
            if !input.matches(&saved, uploads)
                || db.chat_of(key).map_err(|_| InputError::Unconfirmed)? != chat
            {
                return Err(InputError::Conflict);
            }
            return Receipt::lookup(&db, &saved);
        }
        if db.has_task(key).map_err(|_| InputError::Unconfirmed)? {
            return Err(InputError::InvalidInput);
        }
        input.validate(uploads)?;
        if chat != "main" && db.topic(chat).ok().is_none_or(|t| t.archived) {
            return Err(InputError::NotFound);
        }
        let approval =
            (input.kind == InputKind::Approve).then(|| input.clone());
        let mut msg = Message::input(input, uploads);
        let mut receipt = Receipt::new(&msg.id, Some(&msg));
        if let (Some(target), Some(expected)) =
            (&msg.task_id, &msg.expected_revision)
        {
            if !expected.bytes().all(|b| b.is_ascii_digit())
                || expected.is_empty()
            {
                return Err(InputError::InvalidInput);
            }
            let revision = expected
                .parse::<u64>()
                .map_err(|_| InputError::InvalidInput)?;
            if !db.has_task(target).map_err(|_| InputError::Unconfirmed)? {
                return Err(InputError::NotFound);
            }
            let mut task =
                db.task(target).map_err(|_| InputError::Unconfirmed)?;
            if task.is_application() {
                return Err(InputError::NotFound);
            }
            if task.revision != revision {
                return Err(InputError::StaleRevision(task.revision));
            }
            if let Some(wait_id) = &msg.wait_id {
                let kind = match msg.kind {
                    InputKind::Message => "information",
                    InputKind::Approve | InputKind::Decline => "approval",
                    _ => return Err(InputError::StaleWait),
                };
                if task.status != "waiting"
                    || task
                        .waiting
                        .as_ref()
                        .is_none_or(|w| w.kind != kind || &w.wait_id != wait_id)
                {
                    return Err(InputError::StaleWait);
                }
            }
            if msg.kind != InputKind::Message
                && (!msg.text.is_empty() || !uploads.is_empty())
            {
                return Err(InputError::InvalidInput);
            }
            match msg.kind {
                InputKind::Message => {
                    if task.status == "unknown" {
                        return Err(InputError::Unavailable);
                    }
                    if msg.wait_id.is_some() {
                        task.waiting = None;
                        task.status = "queued".into();
                    }
                    task.amend(&msg.id, &msg.text, msg.upload_ids.clone());
                    // A direct amendment already carries the user's decision.
                    // Report review cannot send that request back to Work.
                    if msg.wait_id.is_none()
                        && task.chat_reply.is_some()
                        && super::chat::reply::verify_document_update(&msg.text)
                            .is_ok()
                    {
                        task.chat_reply = None;
                    }
                    super::locations::assign(
                        &mut task, &msg.id, &msg.text, None,
                    );
                }
                InputKind::Pause
                    if matches!(
                        task.status.as_str(),
                        "queued" | "running" | "pending_report"
                    ) =>
                {
                    task.stop(true)
                }
                InputKind::Stop
                    if matches!(
                        task.status.as_str(),
                        "queued"
                            | "running"
                            | "paused"
                            | "waiting"
                            | "pending_report"
                            | "interrupted"
                    ) =>
                {
                    task.stop(false)
                }
                InputKind::Resume
                    if matches!(task.status.as_str(), "stopped" | "paused") =>
                {
                    concierge::resume_stopped(&mut task);
                    task.status = "queued".into();
                }
                InputKind::Approve | InputKind::Decline => {
                    let id =
                        msg.wait_id.as_deref().ok_or(InputError::StaleWait)?;
                    if let Some(approval) = &approval {
                        // The client may need its own lock. Recheck the exact
                        // operation and original input after releasing ours.
                        drop(db);
                        let allowed = task
                            .private_action
                            .as_ref()
                            .ok_or(InputError::StaleWait)?
                            .approve(&self.inner, &task, id);
                        db = self
                            .inner
                            .store()
                            .map_err(|_| InputError::Unconfirmed)?;
                        if let Some(saved) = db
                            .message(&msg.id)
                            .map_err(|_| InputError::Unconfirmed)?
                        {
                            if !saved.is_input() {
                                return Err(InputError::InvalidInput);
                            }
                            if !approval.matches(&saved, uploads)
                                || db
                                    .chat_of(&saved.id)
                                    .map_err(|_| InputError::Unconfirmed)?
                                    != chat
                            {
                                return Err(InputError::Conflict);
                            }
                            return Receipt::lookup(&db, &saved);
                        }
                        let latest = db
                            .task(target)
                            .map_err(|_| InputError::Unconfirmed)?;
                        if latest.revision != revision {
                            return Err(InputError::StaleRevision(
                                latest.revision,
                            ));
                        }
                        if latest.status != "waiting"
                            || latest.private_action != task.private_action
                            || latest.waiting.as_ref().is_none_or(|w| {
                                w.kind != "approval" || w.wait_id != id
                            })
                        {
                            return Err(InputError::StaleWait);
                        }
                        allowed?;
                        task = latest;
                        task.waiting = None;
                        task.status = "queued".into();
                    } else {
                        task.stop(false);
                    }
                }
                _ => return Err(InputError::Unsupported),
            }
            if msg.kind != InputKind::Message {
                msg.control_revision = Some(task.revision);
            }
            if task.origin_chat.as_deref().unwrap_or("main") != chat
                || (chat != "main"
                    && db.topic(chat).ok().is_none_or(|t| t.archived))
            {
                return Err(InputError::NotFound);
            }
            db.accept_in(&msg, uploads, Some(&task), chat)?;
            receipt.link(
                &task,
                task.revision,
                matches!(msg.kind, InputKind::Resume | InputKind::Message),
            );
            if matches!(msg.kind, InputKind::Pause | InputKind::Stop)
                && let Some(token) = db.active.get(target)
            {
                token.cancel();
            }
            if task.status == "queued" {
                concierge::launch(&self.inner, &mut db);
            }
            return Ok(receipt);
        }
        db.accept_in(&msg, uploads, None, chat)?;
        if let Err(SendError(concierge::Turn::User(mut input))) = self
            .inner
            .incoming
            .send(concierge::Turn::User(Box::new(msg)))
        {
            // Intake already committed. Losing the inbox cannot undo it.
            input.status = "interrupted".into();
            let _ = db.settle(&input);
            receipt.disposition = None;
        }
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Request, Waiting};
    use rpi_ai::{Api, Model};
    use std::sync::Arc;

    type StateCase = (
        &'static str,
        bool,
        u64,
        u64,
        &'static str,
        &'static [&'static str],
        Option<&'static str>,
    );
    type MutateTask = fn(&mut Task, &str);

    struct ScopeFixture {
        _root: tempfile::TempDir,
        harness: Harness,
        m1: String,
        earlier: String,
        later: String,
        tid: String,
        sib: String,
    }

    impl ScopeFixture {
        fn scope(&self, key: &str, tid: &str, rev: u64) -> bool {
            self.harness.input_work_scope(key, tid, rev)
        }

        fn check(&self, name: &str, ok: bool, mutate: impl FnOnce(&mut Task)) {
            let db = self.harness.inner.store().unwrap();
            let saved = db.task(&self.tid).unwrap();
            let mut mutated = saved.clone();
            mutate(&mut mutated);
            db.save(&mutated).unwrap();
            drop(db);
            let got = self.scope(&self.later, &self.tid, mutated.revision);
            self.harness.inner.store().unwrap().save(&saved).unwrap();
            assert_eq!(got, ok, "case {name}");
        }
    }

    fn task_msg(
        id: &str,
        tid: &str,
        kind: InputKind,
        wait_id: Option<&str>,
    ) -> Message {
        let text = if kind == InputKind::Message {
            "edit"
        } else {
            ""
        };
        Message::input(
            Input {
                input_id: id.into(),
                task_id: Some(tid.into()),
                expected_revision: Some("1".into()),
                kind,
                text: text.into(),
                upload_ids: vec![],
                wait_id: wait_id.map(str::to_owned),
            },
            &[],
        )
    }

    fn scope_fixture() -> ScopeFixture {
        let root = tempfile::tempdir().unwrap();
        let model =
            Model::new("c", "C", Api::Other("local".into()), "local", "");
        let harness = Harness::open(
            root.path(),
            "owner",
            model,
            Arc::new(|_, _, _| panic!("unexpected model call")),
        )
        .unwrap();
        let m1 = harness.submit("initial").unwrap();
        let earlier = harness.submit("earlier main").unwrap();
        let later = uuid::Uuid::now_v7().to_string();
        let mut task = Task::first(&m1, "Task", "initial");
        let tid = task.id.clone();
        let sib_task = Task::first(&earlier, "Sibling", "sibling");
        let sib = sib_task.id.clone();
        {
            let mut db = harness.inner.store().unwrap();
            db.save(&task).unwrap();
            db.save(&sib_task).unwrap();
            let m = task_msg(&later, &tid, InputKind::Message, None);
            task.amend(&later, "later sidebar", vec![]);
            db.accept(&m, &[], Some(&task)).unwrap();
            task.amend(&earlier, "earlier main", vec![]);
            db.order_requests(&mut task).unwrap();
            db.save(&task).unwrap();
            for id in [&tid, &sib] {
                db.active
                    .insert(id.clone(), harness.inner.cancel.child_token());
            }
        }
        ScopeFixture {
            _root: root,
            harness,
            m1,
            earlier,
            later,
            tid,
            sib,
        }
    }

    #[tokio::test]
    async fn scope_enforces_identity_target_kind_and_wait_boundaries() {
        let f = scope_fixture();
        // Reordered [m1(1), earlier(3), later(2)], queued with received=0.
        assert!(f.scope(&f.later, &f.tid, 3));
        assert!(f.scope(&f.earlier, &f.sib, 1));
        for (k, t, r) in [
            (f.later.as_str(), f.sib.as_str(), 1),
            (f.earlier.as_str(), f.tid.as_str(), 3),
            (f.m1.as_str(), f.tid.as_str(), 3),
            (f.later.as_str(), f.tid.as_str(), 2),
            ("", f.tid.as_str(), 3),
            (f.later.as_str(), "", 3),
            (f.later.as_str(), f.tid.as_str(), 0),
            ("missing-input", f.tid.as_str(), 3),
            (f.later.as_str(), "missing-task", 3),
        ] {
            assert!(!f.scope(k, t, r));
        }

        let pause_id = uuid::Uuid::now_v7().to_string();
        let wait_id = uuid::Uuid::now_v7().to_string();
        let reply = Message::reply(&f.m1, "assistant reply", vec![]);
        let mut app = Task::first("app/brief/1", "App", "brief");
        app.requests[0].parent = f.m1.clone();
        let app_id = app.id.clone();
        {
            let mut db = f.harness.inner.store().unwrap();
            db.add(&reply).unwrap();
            db.save(&app).unwrap();
            db.active
                .insert(app_id.clone(), f.harness.inner.cancel.child_token());
            let mut ctrl = task_msg(&pause_id, &f.tid, InputKind::Pause, None);
            ctrl.control_revision = Some(3);
            db.accept(&ctrl, &[], None).unwrap();
        }
        assert!(!f.scope(&reply.id, &f.tid, 3));
        assert!(!f.scope(&pause_id, &f.tid, 3));
        assert!(!f.scope(&f.m1, &app_id, 1));

        // Even as the latest request on queued rev4, a wait_id answer is rejected.
        {
            let mut db = f.harness.inner.store().unwrap();
            let mut t = db.task(&f.tid).unwrap();
            t.status = "waiting".into();
            t.waiting = Some(Waiting {
                wait_id: "w1".into(),
                kind: "information".into(),
                prompt: "clarify".into(),
            });
            db.save(&t).unwrap();
            let m = task_msg(&wait_id, &f.tid, InputKind::Message, Some("w1"));
            (t.waiting, t.status) = (None, "queued".into());
            t.amend(&wait_id, "clarified online", vec![]);
            db.accept(&m, &[], Some(&t)).unwrap();
        }
        assert!(!f.scope(&wait_id, &f.tid, 4) && !f.scope(&f.later, &f.tid, 4));
    }

    #[tokio::test]
    async fn scope_table_checks_receipt_feedback_history_corruption_and_shutdown()
     {
        let f = scope_fixture();
        let state_cases: &[StateCase] = &[
            ("running_exact_receipt", true, 3, 3, "running", &[], None),
            ("queued_rapid_updates", true, 3, 1, "queued", &[], None),
            ("queued_sendback", true, 4, 3, "queued", &["fix"], None),
            ("running_sendback", true, 4, 4, "running", &["fix"], None),
            ("2step_sendback", true, 5, 4, "queued", &["f1", "f2"], None),
            ("sendback_skip_recv", false, 4, 1, "queued", &["fix"], None),
            ("resume_gap", false, 4, 3, "queued", &[], None),
            ("resume_sendback", false, 5, 4, "queued", &["f1"], None),
            ("blank_feedback", false, 4, 3, "queued", &["   "], None),
            ("stale_feedback", false, 3, 3, "running", &["stale"], None),
            ("running_no_receipt", false, 3, 2, "running", &[], None),
            ("queued_at_receipt", false, 3, 3, "queued", &[], None),
            ("queued_past_receipt", false, 3, 4, "queued", &[], None),
            ("wait_info", false, 3, 0, "queued", &[], Some("information")),
            ("wait_approve", false, 3, 0, "queued", &[], Some("approval")),
            ("pending_report", false, 3, 3, "pending_report", &[], None),
            ("interrupted", false, 3, 3, "interrupted", &[], None),
            ("paused", false, 3, 3, "paused", &[], None),
            ("done", false, 3, 3, "done", &[], None),
        ];
        for &(name, ok, rev, recv, status, fb, wait) in state_cases {
            f.check(name, ok, |t| {
                (t.revision, t.received, t.status) = (rev, recv, status.into());
                t.feedback = fb.iter().map(|s| (*s).into()).collect();
                t.waiting = wait.map(|kind| Waiting {
                    wait_id: "w1".into(),
                    kind: kind.into(),
                    prompt: "confirm".into(),
                });
            });
        }

        let chain_cases: &[(&str, bool, MutateTask)] = &[
            ("historical_rework_before_amend", true, |t, _| {
                // Rev 2 was a historical legitimate internal rework.
                (t.requests[1].revision, t.requests[2].revision) =
                    (Some(4), Some(3));
                (t.revision, t.received) = (4, 2);
            }),
            ("historical_rework_then_sendback", true, |t, _| {
                (t.requests[1].revision, t.requests[2].revision) =
                    (Some(4), Some(3));
                (t.revision, t.received) = (5, 4);
                t.feedback = vec!["fix again".into()];
            }),
            ("missing_req_rev", false, |t, _| {
                t.requests[1].revision = None
            }),
            ("zero_req_rev", false, |t, _| {
                t.requests[1].revision = Some(0)
            }),
            ("range_req_rev", false, |t, _| {
                t.requests[1].revision = Some(4)
            }),
            ("dup_req_rev", false, |t, e| {
                t.requests.push(Request {
                    parent: e.into(),
                    brief: "dup".into(),
                    revision: Some(2),
                    upload_ids: vec![],
                });
                t.requests.swap(2, 3);
            }),
            ("empty_req_parent", false, |t, _| {
                t.requests[1].parent.clear()
            }),
            ("bad_first_req", false, |t, e| {
                t.requests[0].parent = e.into()
            }),
        ];
        for &(name, ok, mutate) in chain_cases {
            f.check(name, ok, |t| mutate(t, &f.earlier));
        }

        // Active token cancel, removal, and harness shutdown all revoke scope.
        f.harness.inner.store().unwrap().active[&f.tid].cancel();
        assert!(!f.scope(&f.later, &f.tid, 3));
        f.harness.inner.store().unwrap().active.remove(&f.tid);
        assert!(!f.scope(&f.later, &f.tid, 3));
        f.harness
            .inner
            .store()
            .unwrap()
            .active
            .insert(f.tid.clone(), f.harness.inner.cancel.child_token());
        assert!(f.scope(&f.later, &f.tid, 3));
        f.harness.inner.cancel.cancel();
        assert!(!f.scope(&f.later, &f.tid, 3));
    }
}
