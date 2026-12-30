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

    pub fn input_submit(&self, input: Input) -> Result<Receipt, InputError> {
        self.input_submit_with_uploads(input, &[])
    }

    pub fn input_submit_with_uploads(
        &self,
        input: Input,
        uploads: &[UploadBinding],
    ) -> Result<Receipt, InputError> {
        let key = &input.input_id;
        validate_key(key)?;
        let mut db = self.inner.store().map_err(|_| InputError::Unconfirmed)?;
        if let Some(saved) =
            db.message(key).map_err(|_| InputError::Unconfirmed)?
        {
            if !saved.is_input() {
                return Err(InputError::InvalidInput);
            }
            if !input.matches(&saved, uploads) {
                return Err(InputError::Conflict);
            }
            return Receipt::lookup(&db, &saved);
        }
        if db.has_task(key).map_err(|_| InputError::Unconfirmed)? {
            return Err(InputError::InvalidInput);
        }
        input.validate(uploads)?;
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
                            if !approval.matches(&saved, uploads) {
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
            db.accept(&msg, uploads, Some(&task))?;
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
        db.accept(&msg, uploads, None)?;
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
