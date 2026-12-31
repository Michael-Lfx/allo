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

fn validated_grant(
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
        let mut db = self.inner.store()?;
        let outcome = db.claim_authorized_run(
            &due.ticket,
            due.policy_version,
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn authorizer_runs_outside_store_lock_fails_closed_and_launches_queue()
     {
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
            // Authorizer MUST execute with the SQLite store mutex unlocked.
            let host = weak_inner.upgrade().unwrap();
            assert!(
                host.db.try_lock().is_ok(),
                "store lock must not be held during authorization callback"
            );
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
}
