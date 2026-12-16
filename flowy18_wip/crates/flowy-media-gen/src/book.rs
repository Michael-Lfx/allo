//! Host-owned production book.
//!
//! Plans, clips, tickets, and the wake outbox change together in one value.
//! The caller saves that value once. Nothing here calls the network or holds
//! the opus directory lease.

use serde::{Deserialize, Serialize};

use flowy_creation::content_hash;
use flowy_media_gateway::{VIDEO_CREATE_MAX_ATTEMPTS, retry_delay_secs};

use crate::clip::{
    AdoptedFrames, ClipState, ClipStep, Join, advance, video_may_submit,
};
use crate::wake::ProductionWake;

const CREDIT_UNIT: u64 = 10;
const CONTINUATION_LIMIT: u32 = 20;
/// The exact silent-film mark a video prompt must contain before it can be quoted.
pub const SILENT_FILM_MARK: &str = "不要生成对白声";
pub const MAX_WAIT_SECS: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookFault {
    Missing,
    Revision,
    Occupied,
    Preflight,
    Ticket,
    Balance,
    Consent,
    AdoptNeedsUser,
    Attempts,
    AssembleBlocked,
    Attention,
    ContinuationLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanPhase {
    Established,
    Setting,
    Storyboard,
    Generating,
    Review,
    Assemble,
    Delivered,
    Paused,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Autonomy {
    Guided,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PlanRun {
    Active,
    Paused,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Plan {
    id: String,
    opus_id: String,
    autonomy: Autonomy,
    cap: u64,
    balance: u64,
    spent: u64,
    reserved: u64,
    run: PlanRun,
    revision: u64,
    consecutive_failures: u32,
    continuations: u32,
    exported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredClip {
    id: String,
    plan_id: String,
    join: Join,
    prompt: String,
    video: bool,
    frames: AdoptedFrames,
    script_blocked: bool,
    source_hash: String,
    state: ClipState,
    attempts: u32,
    revision: u64,
    asset_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Ticket {
    id: String,
    plan_id: String,
    plan_revision: u64,
    clip_ids: Vec<String>,
    clip_hashes: Vec<String>,
    cap: u64,
    expires_at: u64,
    consumed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TaskPhase {
    Submitting,
    SubmitUnknown,
    Queued,
    Running,
    Downloading,
    Stored,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Task {
    request_id: String,
    clip_id: String,
    gateway_task_id: Option<String>,
    phase: TaskPhase,
    content_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Asset {
    hash: String,
    adopted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Outbox {
    event_id: String,
    plan_id: String,
    kind: String,
    ready: u32,
    attention: u32,
    delivered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductionBook {
    schema_version: u32,
    /// Monotonic count of successful saves. Old books load as zero.
    #[serde(default)]
    generation: u64,
    plans: Vec<Plan>,
    clips: Vec<StoredClip>,
    tickets: Vec<Ticket>,
    tasks: Vec<Task>,
    assets: Vec<Asset>,
    outbox: Vec<Outbox>,
    upload_consented: bool,
    session_online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipDraft {
    pub id: String,
    pub join: Join,
    pub prompt: String,
    pub video: bool,
    pub frames: AdoptedFrames,
    pub script_blocked: bool,
    pub source_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusReport {
    pub plan_id: String,
    pub phase: PlanPhase,
    pub ready: u32,
    pub attention: u32,
    pub adopted: u32,
    pub stale: u32,
    pub running: u32,
    pub attention_ids: Vec<String>,
}

/// One clip the creation desk can show and edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipView {
    pub id: String,
    pub plan_id: String,
    pub join: Join,
    pub prompt: String,
    pub video: bool,
    pub frames: AdoptedFrames,
    pub script_blocked: bool,
    pub source_hash: String,
    pub state: ClipState,
}

/// An unconsumed quote the desk can submit or withdraw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketView {
    pub id: String,
    pub plan_id: String,
    pub estimate: u64,
    pub clip_ids: Vec<String>,
    pub expires_at: u64,
}

/// One plan the tools can name without guessing an id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanListing {
    pub plan_id: String,
    pub opus_id: String,
    pub active: bool,
    pub phase: PlanPhase,
    pub clips: u32,
    pub attention: u32,
    pub attention_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeAction {
    AskUser,
    Continue { gateway_task_id: String },
    DownloadAgain,
    SkipStored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadNote {
    Stored,
    Duplicate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateFault {
    Retryable { status: u16, body: String },
    Safety { body: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptPlan {
    pub delays_secs: Vec<u64>,
    pub stopped_for_safety: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssembleGate {
    Ready,
    Blocked,
}

impl ProductionBook {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            schema_version: 1,
            generation: 0,
            plans: Vec::new(),
            clips: Vec::new(),
            tickets: Vec::new(),
            tasks: Vec::new(),
            assets: Vec::new(),
            outbox: Vec::new(),
            upload_consented: false,
            session_online: false,
        }
    }

    pub const fn set_consent(&mut self, consented: bool) {
        self.upload_consented = consented;
    }

    pub const fn set_session_online(&mut self, online: bool) {
        self.session_online = online;
    }

    /// Successful saves so far. A missing field on an older file is zero.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Record one successful book write. Callers save after this.
    pub const fn bump_generation(&mut self) {
        self.generation = self.generation.saturating_add(1);
    }

    pub fn open_plan(
        &mut self,
        id: &str,
        opus_id: &str,
        auto: bool,
        cap: u64,
        balance: u64,
    ) -> Result<(), BookFault> {
        if self.plans.iter().any(|plan| plan.run == PlanRun::Active) {
            return Err(BookFault::Occupied);
        }
        self.plans.push(Plan {
            id: id.to_string(),
            opus_id: opus_id.to_string(),
            autonomy: if auto {
                Autonomy::Auto
            } else {
                Autonomy::Guided
            },
            cap,
            balance,
            spent: 0,
            reserved: 0,
            run: PlanRun::Active,
            revision: 1,
            consecutive_failures: 0,
            continuations: 0,
            exported: false,
        });
        Ok(())
    }

    pub fn restore_balance(
        &mut self,
        plan_id: &str,
        balance: u64,
    ) -> Result<(), BookFault> {
        let plan = self.plan_mut(plan_id)?;
        plan.balance = balance;
        if plan.run == PlanRun::Paused {
            plan.run = PlanRun::Active;
        }
        Ok(())
    }

    /// Reopen a plan that paused because a quote did not fit.
    ///
    /// A plan stopped after three failures stays paused.
    pub fn resume_after_quote_pause(
        &mut self,
        plan_id: &str,
    ) -> Result<(), BookFault> {
        let plan = self.plan_mut(plan_id)?;
        if plan.consecutive_failures >= 3 {
            return Ok(());
        }
        if plan.run == PlanRun::Paused {
            plan.run = PlanRun::Active;
        }
        Ok(())
    }

    /// Give a desk quote room to be recorded.
    ///
    /// This is not a charge and does not call a gateway. Three failures still
    /// refuse the quote.
    pub fn ensure_desk_room(
        &mut self,
        plan_id: &str,
        room: u64,
    ) -> Result<(), BookFault> {
        let plan = self.plan_mut(plan_id)?;
        if plan.consecutive_failures >= 3 {
            return Err(BookFault::Attempts);
        }
        let cap_floor = plan.spent.saturating_add(room);
        if plan.cap < cap_floor {
            plan.cap = cap_floor;
        }
        if plan.balance < room {
            plan.balance = room;
        }
        if plan.run == PlanRun::Paused {
            plan.run = PlanRun::Active;
        }
        Ok(())
    }

    pub fn add_clip(
        &mut self,
        plan_id: &str,
        draft: ClipDraft,
    ) -> Result<(), BookFault> {
        self.plan(plan_id)?;
        self.clips.push(StoredClip {
            id: draft.id,
            plan_id: plan_id.to_string(),
            join: draft.join,
            prompt: draft.prompt,
            video: draft.video,
            frames: draft.frames,
            script_blocked: draft.script_blocked,
            source_hash: draft.source_hash,
            state: ClipState::Planned,
            attempts: 0,
            revision: 1,
            asset_hash: None,
        });
        Ok(())
    }

    /// Write `draft` onto the clip with the same id, or add it when the id is new.
    ///
    /// A clip that is submitted, generating, waiting for approval, or adopted
    /// stays as it is.
    pub fn upsert_clip(
        &mut self,
        plan_id: &str,
        draft: ClipDraft,
    ) -> Result<(), BookFault> {
        self.plan(plan_id)?;
        let Some(index) =
            self.clips.iter().position(|clip| clip.id == draft.id)
        else {
            return self.add_clip(plan_id, draft);
        };
        if self.clips[index].plan_id != plan_id {
            return Err(BookFault::Revision);
        }
        if matches!(
            self.clips[index].state,
            ClipState::Submitting
                | ClipState::Generating
                | ClipState::Adopted
                | ClipState::AwaitingApproval
        ) {
            return Err(BookFault::Revision);
        }
        let clip = &mut self.clips[index];
        clip.prompt = draft.prompt;
        clip.join = draft.join;
        clip.video = draft.video;
        clip.frames = draft.frames;
        clip.script_blocked = draft.script_blocked;
        clip.source_hash = draft.source_hash;
        clip.state = ClipState::Planned;
        clip.revision = clip.revision.saturating_add(1);
        let plan = self.plan_mut(plan_id)?;
        plan.revision = plan.revision.saturating_add(1);
        Ok(())
    }

    pub fn update_clip(
        &mut self,
        clip_id: &str,
        expected_revision: u64,
        prompt: &str,
    ) -> Result<(), BookFault> {
        let plan_id = {
            let clip = self.clip_mut(clip_id)?;
            if clip.revision != expected_revision {
                return Err(BookFault::Revision);
            }
            clip.prompt = prompt.to_string();
            clip.revision = clip.revision.saturating_add(1);
            clip.plan_id.clone()
        };
        let plan = self.plan_mut(&plan_id)?;
        plan.revision = plan.revision.saturating_add(1);
        self.tickets.retain(|ticket| {
            ticket.consumed || !ticket.clip_ids.iter().any(|id| id == clip_id)
        });
        Ok(())
    }

    pub fn preflight(&mut self, clip_id: &str) -> Result<ClipState, BookFault> {
        let clip = self.clip(clip_id)?;
        let passed = preflight_ok(clip);
        let step = if passed {
            ClipStep::PreflightPassed
        } else {
            ClipStep::PreflightFailed
        };
        self.step(clip_id, step)
    }

    pub fn propose(
        &mut self,
        ticket_id: &str,
        plan_id: &str,
        clip_ids: &[String],
        expires_at: u64,
    ) -> Result<u64, BookFault> {
        let estimate = estimate(clip_ids.len());
        let plan = self.plan(plan_id)?;
        if plan.balance < estimate
            || plan.spent.saturating_add(estimate) > plan.cap
        {
            let plan = self.plan_mut(plan_id)?;
            plan.run = PlanRun::Paused;
            return Err(BookFault::Balance);
        }
        for clip_id in clip_ids {
            self.step(clip_id, ClipStep::Propose)?;
        }
        let revision = self.plan(plan_id)?.revision;
        let hashes = clip_ids
            .iter()
            .map(|id| self.clip(id).map(|clip| content_hash(&clip.prompt)))
            .collect::<Result<Vec<_>, _>>()?;
        self.tickets.push(Ticket {
            id: ticket_id.to_string(),
            plan_id: plan_id.to_string(),
            plan_revision: revision,
            clip_ids: clip_ids.to_vec(),
            clip_hashes: hashes,
            cap: estimate,
            expires_at,
            consumed: false,
        });
        Ok(estimate)
    }

    pub fn submit(
        &mut self,
        ticket_id: &str,
        now: u64,
        user_confirmed: bool,
    ) -> Result<(), BookFault> {
        if !user_confirmed {
            return Err(BookFault::Ticket);
        }
        if !self.upload_consented {
            return Err(BookFault::Consent);
        }
        let ticket = self
            .tickets
            .iter()
            .find(|ticket| ticket.id == ticket_id)
            .ok_or(BookFault::Missing)?;
        if ticket.consumed || now >= ticket.expires_at {
            return Err(BookFault::Ticket);
        }
        let plan_id = ticket.plan_id.clone();
        let plan_revision = ticket.plan_revision;
        let clip_ids = ticket.clip_ids.clone();
        let hashes = ticket.clip_hashes.clone();
        let cap = ticket.cap;
        let plan = self.plan(&plan_id)?;
        if plan.revision != plan_revision || plan.balance < cap {
            if plan.balance < cap {
                let plan = self.plan_mut(&plan_id)?;
                plan.run = PlanRun::Paused;
                return Err(BookFault::Balance);
            }
            return Err(BookFault::Ticket);
        }
        for (clip_id, hash) in clip_ids.iter().zip(hashes.iter()) {
            let clip = self.clip(clip_id)?;
            if content_hash(&clip.prompt) != *hash || !frames_ready(clip) {
                return Err(BookFault::Ticket);
            }
            if clip.video && !video_may_submit(clip.join, clip.frames, false) {
                return Err(BookFault::Preflight);
            }
        }
        for clip_id in &clip_ids {
            self.step(clip_id, ClipStep::SubmitAccepted)?;
            self.tasks.push(Task {
                request_id: format!("req-{clip_id}"),
                clip_id: clip_id.clone(),
                gateway_task_id: None,
                phase: TaskPhase::Submitting,
                content_hash: None,
            });
        }
        let plan = self.plan_mut(&plan_id)?;
        plan.reserved = plan.reserved.saturating_add(cap);
        let ticket = self
            .tickets
            .iter_mut()
            .find(|ticket| ticket.id == ticket_id)
            .ok_or(BookFault::Missing)?;
        ticket.consumed = true;
        Ok(())
    }

    /// Return a quote's clips to ready and retire the ticket.
    pub fn release_ticket(&mut self, ticket_id: &str) -> Result<(), BookFault> {
        let clip_ids = self
            .tickets
            .iter()
            .find(|ticket| ticket.id == ticket_id && !ticket.consumed)
            .map(|ticket| ticket.clip_ids.clone())
            .ok_or(BookFault::Missing)?;
        for clip_id in &clip_ids {
            self.step(clip_id, ClipStep::TicketRejected)?;
        }
        let ticket = self
            .tickets
            .iter_mut()
            .find(|ticket| ticket.id == ticket_id)
            .ok_or(BookFault::Missing)?;
        ticket.consumed = true;
        Ok(())
    }

    pub fn reconcile(&mut self) {
        let ids: Vec<String> = self
            .clips
            .iter()
            .filter(|clip| clip.state == ClipState::Submitting)
            .map(|clip| clip.id.clone())
            .collect();
        for id in ids {
            let _ = self.step(&id, ClipStep::Crash);
        }
        for task in &mut self.tasks {
            if task.phase == TaskPhase::Submitting {
                task.phase = TaskPhase::SubmitUnknown;
            }
        }
    }

    pub fn mark_gateway(
        &mut self,
        request_id: &str,
        gateway_task_id: &str,
        phase: &str,
    ) -> Result<(), BookFault> {
        let task = self
            .tasks
            .iter_mut()
            .find(|task| task.request_id == request_id)
            .ok_or(BookFault::Missing)?;
        task.gateway_task_id = Some(gateway_task_id.to_string());
        task.phase = match phase {
            "queued" => TaskPhase::Queued,
            "running" => TaskPhase::Running,
            "downloading" => TaskPhase::Downloading,
            _ => TaskPhase::Failed,
        };
        Ok(())
    }

    #[must_use]
    pub fn resume(&self, request_id: &str) -> ResumeAction {
        let Some(task) =
            self.tasks.iter().find(|task| task.request_id == request_id)
        else {
            return ResumeAction::AskUser;
        };
        match &task.phase {
            TaskPhase::Queued | TaskPhase::Running => task
                .gateway_task_id
                .clone()
                .map_or(ResumeAction::AskUser, |gateway_task_id| {
                    ResumeAction::Continue { gateway_task_id }
                }),
            TaskPhase::Downloading => ResumeAction::DownloadAgain,
            TaskPhase::Stored => ResumeAction::SkipStored,
            TaskPhase::Submitting
            | TaskPhase::SubmitUnknown
            | TaskPhase::Failed => ResumeAction::AskUser,
        }
    }

    pub fn note_download(&mut self, hash: &str) -> DownloadNote {
        if self.assets.iter().any(|asset| asset.hash == hash) {
            DownloadNote::Duplicate
        } else {
            self.assets.push(Asset {
                hash: hash.to_string(),
                adopted: false,
            });
            DownloadNote::Stored
        }
    }

    pub fn adopt(
        &mut self,
        clip_id: &str,
        user_confirmed: bool,
    ) -> Result<(), BookFault> {
        if !user_confirmed {
            return Err(BookFault::AdoptNeedsUser);
        }
        let hash = self.clip(clip_id)?.asset_hash.clone();
        self.step(clip_id, ClipStep::Adopt)?;
        if let Some(hash) = hash
            && let Some(asset) =
                self.assets.iter_mut().find(|asset| asset.hash == hash)
        {
            asset.adopted = true;
        }
        Ok(())
    }

    pub fn store_generated(
        &mut self,
        clip_id: &str,
        hash: &str,
    ) -> Result<(), BookFault> {
        self.note_download(hash);
        {
            let clip = self.clip_mut(clip_id)?;
            clip.asset_hash = Some(hash.to_string());
            if clip.state == ClipState::Submitting {
                let next = advance(clip.state, ClipStep::GatewayTask)
                    .ok_or(BookFault::Preflight)?;
                clip.state = next;
            }
        }
        self.step(clip_id, ClipStep::Stored)?;
        Ok(())
    }

    pub fn note_source(
        &mut self,
        clip_id: &str,
        source_hash: &str,
    ) -> Result<bool, BookFault> {
        let changed = self.clip(clip_id)?.source_hash != source_hash;
        if !changed {
            return Ok(false);
        }
        let state = self.clip(clip_id)?.state;
        let clip = self.clip_mut(clip_id)?;
        clip.source_hash = source_hash.to_string();
        if state == ClipState::Adopted {
            self.step(clip_id, ClipStep::UpstreamChanged)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    #[must_use]
    pub fn assemble(&self, plan_id: &str) -> AssembleGate {
        let clips: Vec<_> = self
            .clips
            .iter()
            .filter(|clip| clip.plan_id == plan_id)
            .collect();
        if clips.is_empty() {
            return AssembleGate::Blocked;
        }
        if clips.iter().all(|clip| clip.state == ClipState::Adopted) {
            AssembleGate::Ready
        } else {
            AssembleGate::Blocked
        }
    }

    pub fn note_failure(&mut self, plan_id: &str) -> Result<bool, BookFault> {
        let plan = self.plan_mut(plan_id)?;
        plan.consecutive_failures = plan.consecutive_failures.saturating_add(1);
        let stop = plan.consecutive_failures >= 3;
        if stop {
            plan.run = PlanRun::Paused;
        }
        Ok(stop)
    }

    pub fn note_continuation(
        &mut self,
        plan_id: &str,
    ) -> Result<(), BookFault> {
        let plan = self.plan_mut(plan_id)?;
        if plan.continuations >= CONTINUATION_LIMIT {
            return Err(BookFault::ContinuationLimit);
        }
        plan.continuations = plan.continuations.saturating_add(1);
        Ok(())
    }

    pub fn enqueue(
        &mut self,
        event_id: &str,
        plan_id: &str,
        kind: &str,
    ) -> Result<(), BookFault> {
        if self.outbox.iter().any(|event| event.event_id == event_id) {
            return Ok(());
        }
        let report = self.status(plan_id)?;
        self.outbox.push(Outbox {
            event_id: event_id.to_string(),
            plan_id: plan_id.to_string(),
            kind: kind.to_string(),
            ready: report.ready,
            attention: report.attention,
            delivered: false,
        });
        Ok(())
    }

    #[must_use]
    pub fn take_wake(
        &self,
        busy: bool,
        waiting_for_user: bool,
    ) -> Option<ProductionWake> {
        if busy || waiting_for_user || !self.session_online {
            return None;
        }
        self.outbox
            .iter()
            .find(|event| !event.delivered)
            .map(|event| ProductionWake {
                event_id: event.event_id.clone(),
                plan_id: event.plan_id.clone(),
                ready: event.ready,
                attention: event.attention,
            })
    }

    pub fn ack(&mut self, event_id: &str) {
        if let Some(event) = self
            .outbox
            .iter_mut()
            .find(|event| event.event_id == event_id)
        {
            event.delivered = true;
        }
    }

    pub fn status(&self, plan_id: &str) -> Result<StatusReport, BookFault> {
        let plan = self.plan(plan_id)?;
        let clips: Vec<_> = self
            .clips
            .iter()
            .filter(|clip| clip.plan_id == plan_id)
            .collect();
        let count = |state: ClipState| {
            u32::try_from(
                clips.iter().filter(|clip| clip.state == state).count(),
            )
            .unwrap_or(u32::MAX)
        };
        let attention_states = [
            ClipState::SubmitUnknown,
            ClipState::Failed,
            ClipState::Blocked,
            ClipState::Stale,
        ];
        let attention_ids = clips
            .iter()
            .filter(|clip| attention_states.contains(&clip.state))
            .map(|clip| clip.id.clone())
            .collect::<Vec<_>>();
        Ok(StatusReport {
            plan_id: plan_id.to_string(),
            phase: phase(plan, &clips),
            ready: count(ClipState::Ready),
            attention: u32::try_from(attention_ids.len()).unwrap_or(u32::MAX),
            adopted: count(ClipState::Adopted),
            stale: count(ClipState::Stale),
            running: count(ClipState::Submitting)
                .saturating_add(count(ClipState::Generating)),
            attention_ids,
        })
    }

    /// Plans in this book. `opus_id` keeps one work's plans.
    #[must_use]
    pub fn listings(&self, opus_id: Option<&str>) -> Vec<PlanListing> {
        self.plans
            .iter()
            .filter(|plan| opus_id.is_none_or(|id| plan.opus_id == id))
            .filter_map(|plan| {
                let status = self.status(&plan.id).ok()?;
                let clips = u32::try_from(
                    self.clips
                        .iter()
                        .filter(|clip| clip.plan_id == plan.id)
                        .count(),
                )
                .unwrap_or(u32::MAX);
                Some(PlanListing {
                    plan_id: plan.id.clone(),
                    opus_id: plan.opus_id.clone(),
                    active: plan.run == PlanRun::Active,
                    phase: status.phase,
                    clips,
                    attention: status.attention,
                    attention_ids: status.attention_ids,
                })
            })
            .collect()
    }

    /// Clips of one plan, in book order.
    #[must_use]
    pub fn clip_views(&self, plan_id: &str) -> Vec<ClipView> {
        self.clips
            .iter()
            .filter(|clip| clip.plan_id == plan_id)
            .map(|clip| ClipView {
                id: clip.id.clone(),
                plan_id: clip.plan_id.clone(),
                join: clip.join,
                prompt: clip.prompt.clone(),
                video: clip.video,
                frames: clip.frames,
                script_blocked: clip.script_blocked,
                source_hash: clip.source_hash.clone(),
                state: clip.state,
            })
            .collect()
    }

    /// The newest unconsumed quote for a plan.
    #[must_use]
    pub fn open_ticket(&self, plan_id: &str) -> Option<TicketView> {
        self.tickets.iter().rev().find_map(|ticket| {
            if ticket.plan_id == plan_id && !ticket.consumed {
                Some(TicketView {
                    id: ticket.id.clone(),
                    plan_id: ticket.plan_id.clone(),
                    estimate: ticket.cap,
                    clip_ids: ticket.clip_ids.clone(),
                    expires_at: ticket.expires_at,
                })
            } else {
                None
            }
        })
    }

    /// The plan the creation page can show. Counts and ids only, never prompts.
    #[must_use]
    pub fn glance(&self, opus_id: &str) -> Option<StatusReport> {
        let plan = self
            .plans
            .iter()
            .rev()
            .find(|plan| plan.opus_id == opus_id && plan.run == PlanRun::Active)
            .or_else(|| {
                self.plans.iter().rev().find(|plan| plan.opus_id == opus_id)
            })?;
        self.status(&plan.id).ok()
    }

    #[must_use]
    pub const fn upload_consented(&self) -> bool {
        self.upload_consented
    }

    #[must_use]
    pub fn collect_unadopted(&mut self, keep: usize) -> usize {
        let mut unadopted: Vec<usize> = self
            .assets
            .iter()
            .enumerate()
            .filter(|(_, asset)| !asset.adopted)
            .map(|(index, _)| index)
            .collect();
        let overflow = unadopted.len().saturating_sub(keep);
        if overflow == 0 {
            return 0;
        }
        let drop_indexes: Vec<usize> = unadopted.drain(0..overflow).collect();
        let mut removed = 0_usize;
        for index in drop_indexes.into_iter().rev() {
            self.assets.remove(index);
            removed = removed.saturating_add(1);
        }
        removed
    }

    fn step(
        &mut self,
        clip_id: &str,
        step: ClipStep,
    ) -> Result<ClipState, BookFault> {
        let clip = self.clip_mut(clip_id)?;
        let next = advance(clip.state, step).ok_or(BookFault::Preflight)?;
        clip.state = next;
        Ok(next)
    }

    fn plan(&self, id: &str) -> Result<&Plan, BookFault> {
        self.plans
            .iter()
            .find(|plan| plan.id == id)
            .ok_or(BookFault::Missing)
    }

    fn plan_mut(&mut self, id: &str) -> Result<&mut Plan, BookFault> {
        self.plans
            .iter_mut()
            .find(|plan| plan.id == id)
            .ok_or(BookFault::Missing)
    }

    fn clip(&self, id: &str) -> Result<&StoredClip, BookFault> {
        self.clips
            .iter()
            .find(|clip| clip.id == id)
            .ok_or(BookFault::Missing)
    }

    fn clip_mut(&mut self, id: &str) -> Result<&mut StoredClip, BookFault> {
        self.clips
            .iter_mut()
            .find(|clip| clip.id == id)
            .ok_or(BookFault::Missing)
    }
}

impl Default for ProductionBook {
    fn default() -> Self {
        Self::new()
    }
}

fn preflight_ok(clip: &StoredClip) -> bool {
    if clip.script_blocked || clip.prompt.trim().is_empty() {
        return false;
    }
    if clip.video {
        clip.prompt.contains(SILENT_FILM_MARK)
            && video_may_submit(clip.join, clip.frames, false)
    } else {
        clip.frames.sheet && clip.frames.layout
    }
}

const fn frames_ready(clip: &StoredClip) -> bool {
    if clip.video {
        video_may_submit(clip.join, clip.frames, false)
    } else {
        true
    }
}

#[must_use]
pub const fn fault_code(fault: BookFault) -> &'static str {
    match fault {
        BookFault::Missing => "missing",
        BookFault::Revision => "revision",
        BookFault::Occupied => "occupied",
        BookFault::Preflight => "preflight",
        BookFault::Ticket => "ticket",
        BookFault::Balance => "balance",
        BookFault::Consent => "consent",
        BookFault::AdoptNeedsUser => "adopt",
        BookFault::Attempts => "attempts",
        BookFault::AssembleBlocked => "assemble_blocked",
        BookFault::Attention => "attention",
        BookFault::ContinuationLimit => "continuation_limit",
    }
}

fn estimate(clips: usize) -> u64 {
    u64::try_from(clips)
        .unwrap_or(u64::MAX)
        .saturating_mul(CREDIT_UNIT)
}

fn phase(plan: &Plan, clips: &[&StoredClip]) -> PlanPhase {
    if plan.exported {
        return PlanPhase::Delivered;
    }
    match plan.run {
        PlanRun::Paused => PlanPhase::Paused,
        PlanRun::Cancelled => PlanPhase::Cancelled,
        PlanRun::Active if clips.is_empty() => PlanPhase::Established,
        PlanRun::Active
            if clips.iter().any(|clip| {
                matches!(
                    clip.state,
                    ClipState::Submitting | ClipState::Generating
                )
            }) =>
        {
            PlanPhase::Generating
        }
        PlanRun::Active
            if clips.iter().all(|clip| clip.state == ClipState::Adopted) =>
        {
            PlanPhase::Assemble
        }
        PlanRun::Active
            if clips.iter().any(|clip| clip.state == ClipState::Generated) =>
        {
            PlanPhase::Review
        }
        PlanRun::Active
            if clips
                .iter()
                .any(|clip| !clip.frames.sheet || !clip.frames.layout) =>
        {
            PlanPhase::Setting
        }
        PlanRun::Active => PlanPhase::Storyboard,
    }
}

#[must_use]
pub const fn poll_holds_directory_lease() -> bool {
    false
}

#[must_use]
pub const fn wait_budget_secs(requested: u64) -> u64 {
    if requested > MAX_WAIT_SECS {
        MAX_WAIT_SECS
    } else {
        requested
    }
}

#[must_use]
pub fn accept_once(seen: &mut Vec<String>, event_id: &str) -> bool {
    if seen.iter().any(|id| id == event_id) {
        false
    } else {
        seen.push(event_id.to_string());
        true
    }
}

#[must_use]
pub fn create_attempt_plan(fault: &CreateFault) -> AttemptPlan {
    match fault {
        CreateFault::Safety { .. } => AttemptPlan {
            delays_secs: Vec::new(),
            stopped_for_safety: true,
        },
        CreateFault::Retryable { status, body } => {
            let mut delays_secs = Vec::new();
            let mut attempt = 1_u32;
            while attempt < VIDEO_CREATE_MAX_ATTEMPTS {
                let Some(delay) = retry_delay_secs(attempt, *status, body)
                else {
                    break;
                };
                delays_secs.push(delay);
                attempt = attempt.saturating_add(1);
            }
            AttemptPlan {
                delays_secs,
                stopped_for_safety: false,
            }
        }
    }
}

#[must_use]
pub const fn reference_images_allowed(api_key_mode: bool) -> bool {
    !api_key_mode
}

#[must_use]
pub fn notification_text(kind: &str) -> String {
    kind.to_string()
}

#[must_use]
pub fn production_log_line(
    kind: &str,
    task_id: &str,
    error_code: &str,
) -> String {
    format!(
        "target=flowy.production kind={kind} task={task_id} error={error_code}"
    )
}

pub fn load_book(path: &std::path::Path) -> std::io::Result<ProductionBook> {
    let mut book = load_stored(path)?;
    book.reconcile();
    Ok(book)
}

/// The book as it was saved. A missing file is empty.
///
/// Unlike [`load_book`], this does not treat an in-flight submit as a crash.
/// The creation desk reads this so a submit it just wrote stays in progress.
pub fn load_stored(path: &std::path::Path) -> std::io::Result<ProductionBook> {
    match flowy_core::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice::<ProductionBook>(&bytes).map_err(|error| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    error.to_string(),
                )
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(ProductionBook::new())
        }
        Err(error) => Err(error),
    }
}

pub fn save_book(
    path: &std::path::Path,
    book: &ProductionBook,
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(book).map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
    })?;
    bytes.push(b'\n');
    flowy_core::persistence::atomic_write_durable(path, &bytes)
}
