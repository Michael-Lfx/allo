//! Host-bound authorization and due-claim bridge for recurring tasks.

use super::{
    Harness, Outcome,
    chat::schedule::{
        ClaimOutcome, ClaimRejection, ScheduleChange, ScheduleInput,
        ScheduleTicket, TaskPatch,
    },
    concierge,
};
use jiff::{Timestamp, tz::TimeZone};
use std::sync::Arc;

/// Local identity passed to the trusted host authorizer when checking
/// recurring-task execution permission. Never contains secrets or prompts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleAuthScope {
    pub task_id: String,
    pub schedule_version: u64,
}

/// Opaque host authorization proof bound to one account, login generation,
/// task, and schedule policy version. Redacted in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct ScheduleGrant {
    pub owner: String,
    pub generation: String,
    pub task_id: String,
    pub schedule_version: u64,
}

impl std::fmt::Debug for ScheduleGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduleGrant").finish_non_exhaustive()
    }
}

/// Trusted host callback verifying explicit recurring-task authorization.
/// Invoked strictly outside the Harness SQLite store lock. Returning `None`
/// denies execution (fail-closed).
pub type ScheduleAuthorizer =
    Arc<dyn Fn(&ScheduleAuthScope) -> Option<ScheduleGrant> + Send + Sync>;

/// Opaque handle for one due, wakeable recurring task occurrence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueTask {
    ticket: ScheduleTicket,
    policy_version: u64,
}

impl DueTask {
    pub fn task_id(&self) -> &str {
        &self.ticket.task_id
    }

    pub fn schedule_version(&self) -> u64 {
        self.policy_version
    }

    fn auth_scope(&self) -> ScheduleAuthScope {
        ScheduleAuthScope {
            task_id: self.ticket.task_id.clone(),
            schedule_version: self.policy_version,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleRejection {
    Unauthorized,
    MissingTask,
    InactiveTask,
    StaleTicket,
    AlreadyRanLocalDate,
    NotDue,
    TaskBusy,
}

impl From<ClaimRejection> for ScheduleRejection {
    fn from(reason: ClaimRejection) -> Self {
        match reason {
            ClaimRejection::Unauthorized => Self::Unauthorized,
            ClaimRejection::MissingTask => Self::MissingTask,
            ClaimRejection::InactiveTask => Self::InactiveTask,
            ClaimRejection::StaleTicket => Self::StaleTicket,
            ClaimRejection::AlreadyRanLocalDate => Self::AlreadyRanLocalDate,
            ClaimRejection::NotDue => Self::NotDue,
            ClaimRejection::TaskBusy => Self::TaskBusy,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduledDispatch {
    Dispatched { task_id: String, revision: u64 },
    Rejected(ScheduleRejection),
}

/// Trusted host schedule specification for configuring or updating a
/// recurring schedule on an existing original task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskScheduleSpec {
    pub at: String,
    pub tzid: Option<String>,
    pub days: Option<Vec<String>>,
    pub brief: Option<String>,
    pub report: Option<String>,
}

impl TaskScheduleSpec {
    fn to_input(&self) -> Outcome<ScheduleInput> {
        let mut map = serde_json::Map::new();
        map.insert("at".into(), serde_json::Value::String(self.at.clone()));
        match &self.tzid {
            Some(tz) => {
                map.insert(
                    "tzid".into(),
                    serde_json::Value::String(tz.clone()),
                );
            }
            None => {
                map.insert("tzid".into(), serde_json::Value::Null);
            }
        }
        if let Some(days) = &self.days {
            map.insert("days".into(), serde_json::json!(days));
        }
        if let Some(brief) = &self.brief {
            map.insert(
                "brief".into(),
                serde_json::Value::String(brief.clone()),
            );
        }
        if let Some(report) = &self.report {
            map.insert(
                "report".into(),
                serde_json::Value::String(report.clone()),
            );
        }
        ScheduleInput::parse(&serde_json::Value::Object(map))
    }
}

pub(crate) fn validated_grant(
    grant: Option<ScheduleGrant>,
    scope: &ScheduleAuthScope,
) -> Option<ScheduleGrant> {
    let grant = grant?;
    if scope.schedule_version == 0
        || grant.owner.trim().is_empty()
        || grant.generation.trim().is_empty()
        || grant.owner.contains('\0')
        || grant.generation.contains('\0')
        || grant.task_id != scope.task_id
        || grant.schedule_version != scope.schedule_version
    {
        return None;
    }
    Some(grant)
}

/// Non-sensitive SHA-256 comparison digest over the validated host grant
/// `(owner, generation, task_id, policy_version)` using unambiguous
/// length-prefixed bytes so plaintext `owner`/`generation` are never persisted.
pub(crate) fn grant_digest(grant: &ScheduleGrant) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"flowy-pa-schedule-grant-v1");
    for field in [
        grant.owner.as_bytes(),
        grant.generation.as_bytes(),
        grant.task_id.as_bytes(),
    ] {
        let len = u64::try_from(field.len()).unwrap_or(u64::MAX);
        hasher.update(len.to_le_bytes());
        hasher.update(field);
    }
    hasher.update(grant.schedule_version.to_le_bytes());
    format!("{:x}", hasher.finalize())
}

/// Re-verify that an in-flight scheduled revision still matches the task's
/// current schedule version, report policy, and the exact host grant bound at
/// claim time. Must be invoked strictly outside the SQLite store lock.
pub(crate) fn is_run_authorized(
    host: &super::Inner,
    task: &super::Task,
) -> bool {
    if host.cancel.is_cancelled() {
        return false;
    }
    let Some(authorizer) = host.schedules.get() else {
        return false;
    };
    let Some((policy_version, expected_digest)) =
        task.active_scheduled_run_binding()
    else {
        return false;
    };
    let scope = ScheduleAuthScope {
        task_id: task.id.clone(),
        schedule_version: policy_version,
    };
    validated_grant(authorizer(&scope), &scope)
        .is_some_and(|fresh| grant_digest(&fresh) == expected_digest)
}

pub(crate) type ScheduleConfirmation =
    Box<dyn Fn(&ScheduleAuthScope, &str) -> bool + Send + Sync>;

impl Harness {
    // Trusted host prompt, only after Main saves a concrete schedule. The
    // observer never invokes this callback, even when the grant has expired.
    pub fn register_schedule_confirmation(
        &self,
        ask: impl Fn(&ScheduleAuthScope, &str) -> bool + Send + Sync + 'static,
    ) -> Outcome<()> {
        self.inner
            .confirm_schedule
            .set(Box::new(ask))
            .map_err(|_| "confirmation already installed".into())
    }
}
pub(crate) fn confirm_saved(
    host: &super::Inner,
    id: &str,
    created: bool,
) -> bool {
    let Some(verify) = host.schedules.get() else {
        return false;
    };
    let Some(ask) = host.confirm_schedule.get() else {
        return false;
    };
    let snapshot = || {
        let db = host.store().ok()?;
        let task = db.task(id).ok()?;
        if task.archived
            || task.status != "paused"
            || !task.schedule()?.awaiting_schedule
            || !db.is_main_owned(&task).ok()?
        {
            return None;
        }
        let scope = ScheduleAuthScope {
            task_id: id.into(),
            schedule_version: task.schedule_policy_version()?,
        };
        let mut view = task.schedule_view(Timestamp::now(), true).ok()??;
        view.as_object_mut()?.remove("nextRunAt");
        let details = serde_json::json!({"title":task.title,"revision":task.revision,"every":view,"task":task.requests.first()?.brief});
        Some((scope, details.to_string()))
    };
    let Some((scope, details)) = snapshot() else {
        return false;
    };
    if host.cancel.is_cancelled() {
        return false;
    }
    let approved = || validated_grant(verify(&scope), &scope).is_some();
    if !approved() && (!created || !ask(&scope, &details) || !approved()) {
        return false;
    }
    !host.cancel.is_cancelled() && snapshot() == Some((scope, details))
}
impl Harness {
    /// Install the trusted host recurring-schedule authorizer once for this
    /// workspace lifetime. Never callable or replaceable by the model.
    pub fn register_schedule_authorizer(
        &self,
        authorizer: ScheduleAuthorizer,
    ) -> Outcome<()> {
        self.inner
            .schedules
            .set(authorizer)
            .map_err(|_| "schedule authorizer already installed".into())
    }

    /// Configure or clear a recurring schedule on an existing original
    /// Main-owned task without granting paid execution authority.
    pub fn set_task_schedule(
        &self,
        task_id: &str,
        spec: Option<&TaskScheduleSpec>,
        wait_for_schedule: bool,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<u64> {
        if spec.is_none() && wait_for_schedule {
            return Err(
                "cannot wait for schedule while clearing schedule".into()
            );
        }
        let change = match spec {
            Some(spec) => ScheduleChange::Set(spec.to_input()?),
            None => ScheduleChange::Clear,
        };
        let mut db = self.inner.store()?;
        let task = db.apply_task_patch(
            task_id,
            TaskPatch {
                schedule: Some(change),
                wait_for_schedule,
                ..TaskPatch::default()
            },
            now,
            local_tz,
        )?;
        Ok(task.schedule_version())
    }

    /// Read-only screen for due, wakeable recurring tasks holding a live host
    /// grant. Releases the SQLite lock before invoking the host authorizer.
    pub fn due_authorized_tasks(
        &self,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<Vec<(DueTask, ScheduleGrant)>> {
        if self.inner.cancel.is_cancelled() {
            return Ok(Vec::new());
        }
        let Some(authorizer) = self.inner.schedules.get() else {
            return Ok(Vec::new());
        };
        let candidates =
            self.inner.store()?.wakeable_due_tasks(now, local_tz)?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let mut authorized = Vec::new();
        for (ticket, policy_version) in candidates {
            let due = DueTask {
                ticket,
                policy_version,
            };
            let scope = due.auth_scope();
            if let Some(grant) = validated_grant(authorizer(&scope), &scope) {
                authorized.push((due, grant));
            }
        }
        Ok(authorized)
    }

    /// Re-verify host authorization outside the SQLite lock, then atomically
    /// claim the occurrence (checking lock-free `revoked` before commit) and
    /// launch the original task into the existing Work queue.
    pub fn dispatch_scheduled_task(
        &self,
        due: &DueTask,
        expected: &ScheduleGrant,
        now: Timestamp,
        local_tz: &TimeZone,
        revoked: impl Fn() -> bool,
    ) -> Outcome<ScheduledDispatch> {
        if self.inner.cancel.is_cancelled() || revoked() {
            return Ok(ScheduledDispatch::Rejected(
                ScheduleRejection::Unauthorized,
            ));
        }
        let Some(authorizer) = self.inner.schedules.get() else {
            return Ok(ScheduledDispatch::Rejected(
                ScheduleRejection::Unauthorized,
            ));
        };
        let scope = due.auth_scope();
        let Some(fresh) = validated_grant(authorizer(&scope), &scope) else {
            return Ok(ScheduledDispatch::Rejected(
                ScheduleRejection::Unauthorized,
            ));
        };
        if fresh != *expected {
            return Ok(ScheduledDispatch::Rejected(
                ScheduleRejection::Unauthorized,
            ));
        }
        let auth_digest = grant_digest(&fresh);
        let mut db = self.inner.store()?;
        let outcome = db.claim_authorized_run(
            &due.ticket,
            due.policy_version,
            auth_digest,
            now,
            local_tz,
            || self.inner.cancel.is_cancelled() || revoked(),
        )?;
        match outcome {
            ClaimOutcome::Claimed(wake) => {
                concierge::launch(&self.inner, &mut db);
                Ok(ScheduledDispatch::Dispatched {
                    task_id: wake.task_id,
                    revision: wake.revision,
                })
            }
            ClaimOutcome::Rejected(reason) => {
                Ok(ScheduledDispatch::Rejected(reason.into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Task;
    use rpi_ai::{Api, Model};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn test_harness(root: &std::path::Path) -> Harness {
        let model = Model::new(
            "local",
            "local",
            Api::Other("local".into()),
            "local",
            "",
        );
        Harness::open(
            root,
            "owner",
            model,
            Arc::new(|_, _, _| panic!("unexpected direct stream")),
        )
        .unwrap()
    }

    fn ts(raw: &str) -> Timestamp {
        raw.parse().unwrap()
    }

    fn utc() -> TimeZone {
        TimeZone::get("UTC").unwrap()
    }

    #[tokio::test]
    async fn authorizer_runs_outside_store_lock_fails_closed_and_launches_queue()
     {
        // Poll Work after the duplicate claim so no other caller can own
        // the store during the lock probe.
        check_scheduled_dispatch(true).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_duplicate_dispatch_launches_work_once() {
        check_scheduled_dispatch(false).await;
    }

    async fn check_scheduled_dispatch(probe_lock: bool) {
        let dir = tempfile::tempdir().unwrap();
        let h = test_harness(dir.path());
        let tz = utc();

        let mut task = Task::first(&crate::id(), "周期巡检", "原任务委托");
        task.status = "done".into();
        task.received = 1;
        let tid = task.id.clone();
        h.inner.store().unwrap().save(&task).unwrap();

        let spec = TaskScheduleSpec {
            at: "09:00".into(),
            tzid: Some("UTC".into()),
            days: None,
            brief: Some("私密周期指令".into()),
            report: Some("when_it_matters".into()),
        };
        let version = h
            .set_task_schedule(
                &tid,
                Some(&spec),
                true,
                ts("2026-04-06T08:00:00Z"),
                &tz,
            )
            .unwrap();
        assert_eq!(version, 1);
        assert_eq!(h.snapshot().unwrap().tasks[0].status, "paused");

        // Fail-closed before any host authorizer is installed.
        assert!(
            h.due_authorized_tasks(ts("2026-04-06T09:00:00Z"), &tz)
                .unwrap()
                .is_empty()
        );

        let allow = Arc::new(AtomicBool::new(false));
        let auth_calls = Arc::new(AtomicUsize::new(0));
        let weak_inner = Arc::downgrade(&h.inner);
        let allow_flag = allow.clone();
        let calls_ref = auth_calls.clone();
        h.register_schedule_authorizer(Arc::new(move |scope| {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            if probe_lock {
                let host = weak_inner.upgrade().unwrap();
                assert!(
                    host.db.try_lock().is_ok(),
                    "store lock must not be held during authorization callback"
                );
            }
            allow_flag.load(Ordering::Acquire).then(|| ScheduleGrant {
                owner: "opaque-owner-hash".into(),
                generation: "opaque-gen-id".into(),
                task_id: scope.task_id.clone(),
                schedule_version: scope.schedule_version,
            })
        }))
        .unwrap();
        // Cannot overwrite an already-installed host authorizer.
        assert!(h.register_schedule_authorizer(Arc::new(|_| None)).is_err());

        // Unauthorized task returns empty (zero dispatch).
        assert!(
            h.due_authorized_tasks(ts("2026-04-06T09:00:00Z"), &tz)
                .unwrap()
                .is_empty()
        );
        assert_eq!(auth_calls.load(Ordering::SeqCst), 1);

        // Authorized screen returns the due task and redacted grant.
        allow.store(true, Ordering::Release);
        let due = h
            .due_authorized_tasks(ts("2026-04-06T09:00:00Z"), &tz)
            .unwrap();
        assert_eq!(due.len(), 1);
        let (item, grant) = &due[0];
        assert_eq!(item.task_id(), tid);
        assert_eq!(item.schedule_version(), 1);
        let dbg = format!("{grant:?}");
        assert!(!dbg.contains("opaque-owner-hash"));
        assert!(!dbg.contains("opaque-gen-id"));

        // Revoked pre-commit check rejects without mutation or launch.
        let launched = Arc::new(AtomicUsize::new(0));
        let launched_ref = launched.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        h.register_work_resolver(Arc::new(move |task_id, revision, _| {
            launched_ref.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send((task_id.to_owned(), revision));
            Err("controlled stop".into())
        }))
        .unwrap();

        assert_eq!(
            h.dispatch_scheduled_task(
                item,
                grant,
                ts("2026-04-06T09:00:00Z"),
                &tz,
                || true,
            )
            .unwrap(),
            ScheduledDispatch::Rejected(ScheduleRejection::Unauthorized)
        );
        assert_eq!(h.snapshot().unwrap().tasks[0].revision, 1);
        assert_eq!(launched.load(Ordering::SeqCst), 0);

        // Valid dispatch claims atomically, binds revision 2, and launches into
        // the existing Work queue without forging any user message.
        assert_eq!(
            h.dispatch_scheduled_task(
                item,
                grant,
                ts("2026-04-06T09:00:00Z"),
                &tz,
                || false,
            )
            .unwrap(),
            ScheduledDispatch::Dispatched {
                task_id: tid.clone(),
                revision: 2,
            }
        );
        // Immediate duplicate dispatch is rejected without re-running.
        let duplicate = h
            .dispatch_scheduled_task(
                item,
                grant,
                ts("2026-04-06T09:00:00Z"),
                &tz,
                || false,
            )
            .unwrap();
        assert!(
            matches!(
                duplicate,
                ScheduledDispatch::Rejected(
                    ScheduleRejection::TaskBusy
                        | ScheduleRejection::StaleTicket
                )
            ),
            "unexpected duplicate outcome: {duplicate:?}"
        );

        let (seen_id, seen_rev) =
            tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!((seen_id, seen_rev), (tid.clone(), 2));
        assert_eq!(launched.load(Ordering::SeqCst), 1);

        // Wait for controlled failure to settle to "interrupted", then verify
        // interrupted tasks are NEVER auto-woken even on the next day.
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let settled = {
                    let db = h.inner.store().unwrap();
                    let saved = db.task(&tid).unwrap();
                    saved.status == "interrupted"
                        && !db.active.contains_key(&tid)
                };
                if settled {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap();

        let snap = h.snapshot().unwrap();
        assert!(snap.messages.is_empty());
        assert_eq!(snap.tasks.len(), 1);
        assert_eq!(snap.tasks[0].requests.len(), 1);
        assert!(
            h.due_authorized_tasks(ts("2026-04-07T09:00:00Z"), &tz)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn grant_digest_is_unambiguous_redacted_and_rejects_stale_or_legacy_runs()
     {
        let g1 = ScheduleGrant {
            owner: "ab".into(),
            generation: "c".into(),
            task_id: "t1".into(),
            schedule_version: 1,
        };
        let g2 = ScheduleGrant {
            owner: "a".into(),
            generation: "bc".into(),
            task_id: "t1".into(),
            schedule_version: 1,
        };
        let g3 = ScheduleGrant {
            owner: "ab".into(),
            generation: "c".into(),
            task_id: "t1".into(),
            schedule_version: 2,
        };
        assert_ne!(grant_digest(&g1), grant_digest(&g2));
        assert_ne!(grant_digest(&g1), grant_digest(&g3));

        let dir = tempfile::tempdir().unwrap();
        let h = test_harness(dir.path());
        let tz = utc();
        let mut task = Task::first(&crate::id(), "摘要校验", "原任务委托");
        task.status = "done".into();
        task.received = 1;
        let tid = task.id.clone();
        h.inner.store().unwrap().save(&task).unwrap();

        let spec = TaskScheduleSpec {
            at: "09:00".into(),
            tzid: Some("UTC".into()),
            days: None,
            brief: Some("私密周期指令".into()),
            report: Some("when_it_matters".into()),
        };
        assert_eq!(
            h.set_task_schedule(
                &tid,
                Some(&spec),
                false,
                ts("2026-04-06T08:00:00Z"),
                &tz,
            )
            .unwrap(),
            1
        );

        let state = Arc::new(std::sync::Mutex::new(Some((
            "owner-alpha".to_owned(),
            "gen-alpha-1".to_owned(),
        ))));
        let state_ref = Arc::clone(&state);
        let weak_inner = Arc::downgrade(&h.inner);
        h.register_schedule_authorizer(Arc::new(move |scope| {
            let host = weak_inner.upgrade().unwrap();
            assert!(
                host.db.try_lock().is_ok(),
                "store lock must not be held during authorization callback"
            );
            let (owner, generation) = state_ref.lock().unwrap().clone()?;
            Some(ScheduleGrant {
                owner,
                generation,
                task_id: scope.task_id.clone(),
                schedule_version: scope.schedule_version,
            })
        }))
        .unwrap();

        let due = h
            .due_authorized_tasks(ts("2026-04-06T09:00:00Z"), &tz)
            .unwrap();
        assert_eq!(due.len(), 1);
        let (item, grant) = &due[0];
        let digest = grant_digest(grant);
        let claim = h
            .inner
            .store()
            .unwrap()
            .claim_authorized_run(
                &item.ticket,
                item.policy_version,
                digest.clone(),
                ts("2026-04-06T09:00:00Z"),
                &tz,
                || false,
            )
            .unwrap();
        assert!(matches!(claim, ClaimOutcome::Claimed(_)));

        let claimed = h.inner.store().unwrap().task(&tid).unwrap();
        let persisted_run =
            serde_json::to_string(claimed.scheduled_run().unwrap()).unwrap();
        assert!(persisted_run.contains(&digest));
        assert!(!persisted_run.contains("owner-alpha"));
        assert!(!persisted_run.contains("gen-alpha-1"));
        let snap = h.snapshot().unwrap();
        let snap_json = serde_json::to_string(&snap).unwrap();
        let snap_debug = format!("{snap:?}");
        assert!(!snap_json.contains(&digest) && !snap_debug.contains(&digest));
        assert!(
            !snap_json.contains("owner-alpha")
                && !snap_json.contains("gen-alpha-1")
        );
        assert!(is_run_authorized(&h.inner, &claimed));

        let mut correction = claimed.clone();
        correction.advance_review();
        assert!(correction.is_scheduled_revision());
        assert_eq!(
            correction.active_scheduled_run_binding(),
            claimed.active_scheduled_run_binding()
        );
        assert!(is_run_authorized(&h.inner, &correction));

        // Same owner with rotated non-empty generation must be rejected.
        *state.lock().unwrap() =
            Some(("owner-alpha".into(), "gen-alpha-2".into()));
        assert!(!is_run_authorized(&h.inner, &claimed));

        assert!(!is_run_authorized(&h.inner, &correction));
        // Different non-empty owner with original generation must be rejected.
        *state.lock().unwrap() =
            Some(("owner-beta".into(), "gen-alpha-1".into()));
        assert!(!is_run_authorized(&h.inner, &claimed));

        // Restoring exact claim grant authorizes again.
        *state.lock().unwrap() =
            Some(("owner-alpha".into(), "gen-alpha-1".into()));
        assert!(is_run_authorized(&h.inner, &claimed));

        // Legacy ScheduledRun missing auth_digest must never authorize.
        let mut legacy = claimed.clone();
        legacy.scheduled_run.as_mut().unwrap().auth_digest = None;
        assert!(!is_run_authorized(&h.inner, &legacy));

        // Replacing the schedule bumps schedule_version & policy_version: rejected.
        assert_eq!(
            h.set_task_schedule(
                &tid,
                Some(&spec),
                false,
                ts("2026-04-06T09:05:00Z"),
                &tz,
            )
            .unwrap(),
            3
        );
        let replaced = h.inner.store().unwrap().task(&tid).unwrap();
        assert!(!is_run_authorized(&h.inner, &replaced));
    }
}
