//! Bounded due checks and morning brief execution against a host-bound workspace.
mod production;
pub use flowy_morning_brief::run::{Grant, Operation, WorkInput, WorkResult};
pub use production::{BriefUsage, WorkspaceWork};

pub trait BriefWork: Send + Sync {
    /// The current verified workspace binding, independent of window visibility.
    fn current(&self) -> Option<Grant>;
    /// A fixed reminder needs the original login, not a paid application grant.
    fn reminder_grant(&self) -> Option<Grant> {
        self.current()
    }
    /// Called under the local transaction lock. Never acquire a session lock
    /// or perform any I/O here.
    fn reminder_revoked(&self) -> bool {
        false
    }
    /// Current clock for source eligibility checks when not supplied by the caller.
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
    /// Finish any blocking route checks before revalidating the operation.
    fn prepare(&self) -> impl Future<Output = bool> + Send {
        std::future::ready(true)
    }
    /// Bind exactly one work to this original operation. Check the grant again at dispatch.
    fn start(
        &self,
        input: WorkInput,
    ) -> impl Future<Output = WorkResult> + Send;
    /// Only read the original operation. Missing evidence remains pending.
    fn lookup(
        &self,
        input: WorkInput,
    ) -> impl Future<Output = WorkResult> + Send;
}

pub mod schedule;

use flowy_morning_brief::{
    Page, Records, Source,
    run::{self, State, Step},
};
use flowy_pa_harness::{AppTx, Harness};
use jiff::Timestamp;

struct Rows<'a, 'b>(&'a AppTx<'b>);
impl Records for Rows<'_, '_> {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0.get(key)
    }
    fn put(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.put(key, value)
    }
    fn list(
        &self,
        prefix: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, String)>, String> {
        self.0.list(prefix, before, limit)
    }
}

pub fn enabled(h: &Harness) -> Result<bool, String> {
    enabled_in(&h.app_store("due")?)
}

fn enabled_in(store: &flowy_pa_harness::AppStore) -> Result<bool, String> {
    store.transaction(|tx| Ok(read_settings(tx)?.0))
}

pub(crate) fn read_settings(tx: &AppTx<'_>) -> Result<(bool, u64), String> {
    let value = match tx.get("brief/enabled")?.as_deref() {
        None | Some("1") => true,
        Some("0") => false,
        _ => return Err("invalid enable setting".into()),
    };
    let version = tx
        .get("brief/revision")?
        .as_deref()
        .unwrap_or("0")
        .parse()
        .map_err(|_| "invalid settings revision")?;
    Ok((value, version))
}

pub(crate) fn settings(h: &Harness) -> Result<(bool, u64), String> {
    h.app_store("due")?.transaction(read_settings)
}

pub fn set_enabled(h: &Harness, value: bool) -> Result<(), String> {
    update_settings(h, value, None).map(|_| ())
}

pub(crate) enum SettingsChange {
    Applied(u64),
    Changed(u64),
}

pub(crate) fn update_settings(
    h: &Harness,
    value: bool,
    expected: Option<u64>,
) -> Result<SettingsChange, String> {
    h.app_store("due")?.transaction(|tx| {
        let (old, revision) = read_settings(tx)?;
        if expected.is_some_and(|v| v != revision) {
            return Ok(SettingsChange::Changed(revision));
        }
        if old == value {
            return Ok(SettingsChange::Applied(revision));
        }
        let revision = revision
            .checked_add(1)
            .ok_or("settings version exhausted")?;
        tx.put("brief/enabled", if value { "1" } else { "0" })?;
        tx.put("brief/revision", &revision.to_string())?;
        Ok(SettingsChange::Applied(revision))
    })
}

pub(crate) fn read_history(
    tx: &AppTx<'_>,
    before: Option<&str>,
) -> Result<Page, String> {
    flowy_morning_brief::history(&Rows(tx), true, before)
}

pub fn history(
    h: &Harness,
    work: &impl BriefWork,
    before: Option<&str>,
) -> Result<Page, String> {
    let grant = work.current().ok_or("authorization required")?;
    if !enabled(h)? {
        return Err("application disabled".into());
    }
    let page = h
        .app_store("morning-brief")?
        .transaction(|tx| read_history(tx, before))?;
    if work.current() != Some(grant) || !enabled(h)? {
        return Err("application unavailable".into());
    }
    Ok(page)
}

#[cfg(test)]
fn sources(h: &Harness) -> Result<Vec<Source>, String> {
    sources_at(h, Timestamp::now())
}

fn sources_at(h: &Harness, now: Timestamp) -> Result<Vec<Source>, String> {
    let now_ms = now.as_millisecond();
    Ok(h.snapshot()?
        .tasks
        .into_iter()
        .filter_map(|task| {
            let waiting = task.brief_question_at(now_ms)?;
            let wait_id = waiting.wait_id.clone();
            let prompt = waiting.prompt.clone();
            Some(Source {
                task_id: task.id,
                revision: task.revision,
                wait_id,
                prompt,
            })
        })
        .collect())
}

pub async fn manual(
    h: &Harness,
    work: &impl BriefWork,
    input_id: &str,
    now: Timestamp,
    time_zone: &str,
) -> Result<State, String> {
    let day = now
        .in_tz(time_zone)
        .map_err(|_| "unknown time zone")?
        .date()
        .to_string();
    let op = Operation::Manual {
        input_id: input_id.into(),
        day,
    };
    let grant = work.current().ok_or("application unavailable")?;
    if !enabled(h)? {
        return Err("application disabled".into());
    }
    execute_at(h, work, &grant, &op, || now, || Ok(true)).await
}

fn reconcile_notice(
    h: &Harness,
    op: &Operation,
    grant: &Grant,
) -> Result<Option<State>, String> {
    let key = format!("morning-brief/{}", op.key()?);
    let Some(message) = h.notice_get(&key)? else {
        return Ok(None);
    };
    if message.origin != "notice" || message.task_id.is_some() {
        return Err("unexpected delivery".into());
    }
    h.app_store("morning-brief")?.transaction(|tx| {
        run::published(&Rows(tx), op, grant, &message.id, &message.text)
            .map(Some)
    })
}

pub(crate) async fn execute(
    h: &Harness,
    work: &impl BriefWork,
    grant: &Grant,
    op: &Operation,
    scheduled: impl Fn() -> Result<bool, String>,
) -> Result<State, String> {
    execute_at(h, work, grant, op, || work.now(), scheduled).await
}

async fn execute_at(
    h: &Harness,
    work: &impl BriefWork,
    grant: &Grant,
    op: &Operation,
    now: impl Fn() -> Timestamp,
    scheduled: impl Fn() -> Result<bool, String>,
) -> Result<State, String> {
    let active = || {
        Ok::<_, String>(
            work.current().as_ref() == Some(grant)
                && enabled(h)?
                && scheduled()?,
        )
    };
    if !active()? {
        return Ok(State::Pending);
    }
    if let Some(saved) = reconcile_notice(h, op, grant)? {
        return Ok(if active()? { saved } else { State::Pending });
    }
    let store = h.app_store("morning-brief")?;
    let mut visible = sources_at(h, now())?;
    let prepare =
        store.transaction(|tx| run::needs_work(&Rows(tx), op, &visible))?;
    let allowed = if prepare {
        let allowed = work.prepare().await;
        if !active()? {
            return Ok(State::Pending);
        }
        visible = sources_at(h, now())?;
        allowed
    } else {
        false
    };
    if !active()? {
        return Ok(State::Pending);
    }
    // Capture the revision before the final check against the scheduler's
    // exact snapshot. A subsequent edit cannot lend its grant to this period.
    let revision = match op {
        Operation::Daily { schedule_id, .. } if allowed => {
            Some(schedule::load(h, schedule_id)?.revision)
        }
        _ => None,
    };
    let next =
        store.transaction(|tx| run::begin(&Rows(tx), op, grant, &visible))?;
    if !active()? {
        return Ok(State::Pending);
    }
    // Never hold the application transaction or workspace lock across Work.
    let finish = |result| -> Result<State, String> {
        if !active()? {
            return Ok(State::Pending);
        }
        let current = sources_at(h, now())?;
        store.transaction(|tx| {
            run::finish(&Rows(tx), op, grant, &current, result)
        })
    };
    let state = match next {
        Step::Known(state) => state,
        Step::Start(mut input) if allowed => {
            input.schedule_revision = revision;
            finish(work.start(input).await)?
        }
        Step::Start(_) => finish(WorkResult::Failed)?,
        Step::Lookup(input) => finish(work.lookup(input).await)?,
    };
    if !active()? {
        return Ok(State::Pending);
    }
    let State::Ready(draft) = state else {
        return Ok(state);
    };
    let mut checked = State::Pending;
    let saved = store.publish_notice(
        &op.key()?,
        &draft.text,
        || {
            let current = sources_at(h, now())?;
            checked = store.transaction(|tx| {
                run::before_publish(&Rows(tx), op, grant, &current)
            })?;
            Ok(matches!(&checked,State::Ready(valid) if valid==&draft)
                && active()?)
        },
        |tx, id| {
            let receipt =
                run::published(&Rows(tx), op, grant, id, &draft.text)?;
            match &receipt {
                State::Published(item)
                    if item.message_id == id && item.text == draft.text =>
                {
                    Ok(receipt)
                }
                _ => Err("unconfirmed publication".into()),
            }
        },
    )?;
    if !active()? {
        return Ok(State::Pending);
    }
    match saved {
        Some(published) => Ok(published),
        None if matches!(checked, State::Ready(_)) => Ok(State::Pending),
        None => Ok(checked),
    }
}

/// Only map a history item when all three persisted records point to
/// the same operation and task, independent of its title or publication day.
pub(crate) fn usage_source(
    tx: &AppTx<'_>,
    message: &str,
    owner: &str,
) -> Result<Option<String>, String> {
    let Some(notice) = tx.publication(message, owner)? else {
        return Ok(None);
    };
    let work = run::work_for_notice(
        &Rows(tx),
        &notice.operation,
        owner,
        message,
        &notice.text,
    )?;
    Ok(work
        .filter(|(id, revision)| {
            *id == notice.task_id && *revision == notice.revision
        })
        .map(|(id, revision)| format!("work/{id}/{revision}")))
}

pub(crate) fn read_step(
    tx: &AppTx<'_>,
    op: &Operation,
    owner: &str,
) -> Result<Option<Step>, String> {
    run::inspect(&Rows(tx), op, owner)
}

pub(crate) fn inspect_step(
    h: &Harness,
    op: &Operation,
    grant: &Grant,
) -> Result<Option<Step>, String> {
    h.app_store("morning-brief")?
        .transaction(|tx| read_step(tx, op, &grant.owner))
}

pub async fn lookup_pending(
    h: &Harness,
    work: &impl BriefWork,
    op: &Operation,
) -> Result<WorkResult, String> {
    let grant = work.current().ok_or("authorization required")?;
    if !enabled(h)? {
        return Err("application disabled".into());
    }
    let original = inspect_step(h, op, &grant)?;
    let Some(Step::Lookup(input)) = original else {
        return Ok(WorkResult::Pending);
    };
    let result = work.lookup(input).await;
    Ok(if work.current() == Some(grant) && enabled(h)? {
        result
    } else {
        WorkResult::Pending
    })
}

#[cfg(test)]
mod consistency;
#[cfg(test)]
mod integration;

#[cfg(test)]
mod tests {
    use flowy_pa_harness::Harness;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    #[tokio::test]
    async fn a_plain_reminder_is_one_visible_notice_without_inference() {
        let dir = tempfile::tempdir().unwrap();
        let (model, respond) = crate::fixture::sample();
        let calls = Arc::new(AtomicUsize::new(0));
        let (started, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let count = calls.clone();
        let stream = rpi_agent::stream_fn(move |model, context, options| {
            count.fetch_add(1, Ordering::SeqCst);
            let _ = started.send(());
            respond(model, context, options)
        });
        let owner = "local-workspace";
        let h = Harness::open(dir.path(), owner, model, stream).unwrap();
        let text = "提醒查看会议安排";
        let key = uuid::Uuid::now_v7().to_string();
        for _ in 0..2 {
            let id = h.publish_notice(&key, text).unwrap();
            let saved = h.notice_get(&key).unwrap().unwrap();
            assert_eq!(saved.id, id);
            assert_eq!(saved.text, text);
            assert_eq!(saved.origin, "notice");
        }
        let _ =
            tokio::time::timeout(Duration::from_millis(400), seen.recv()).await;
        let snapshot = h.snapshot().unwrap();
        let matching: Vec<_> = snapshot
            .messages
            .iter()
            .filter(|m| m.text == text && m.task_id.is_none())
            .collect();
        let origins: Vec<_> =
            matching.iter().map(|m| m.origin.as_str()).collect();
        let calls = calls.load(Ordering::SeqCst);
        println!(
            "PLAIN_REMINDER={}",
            serde_json::json!({"origins":origins,"plainReminderCalls":calls})
        );
        assert_eq!(calls, 0);
        assert_eq!(origins, ["notice"]);
        assert!(snapshot.tasks.is_empty());
        drop(h);
        let persisted = Harness::read_snapshot(dir.path(), owner).unwrap();
        assert_eq!(
            persisted
                .messages
                .iter()
                .filter(|m| m.text == text && m.origin == "notice")
                .count(),
            1
        );
    }
}
#[cfg(test)]
mod morning_database {
    use super::{Harness, Rows};
    use flowy_morning_brief::history;

    #[tokio::test]
    async fn unsupported_brief_schema_rolls_back_without_changing_main_chat() {
        let root = tempfile::tempdir().unwrap();
        let open = || {
            let (model, stream) = crate::fixture::sample();
            Harness::open(root.path(), "local-workspace", model, stream)
                .unwrap()
        };
        let h = open();
        let store = h.app_store("morning-brief").unwrap();
        let failed = store.transaction(|tx| {
            tx.put("schema", "2")?;
            tx.put("history/interrupted", "partial")?;
            history(&Rows(tx), true, None)
        });
        assert_eq!(failed.unwrap_err(), "unsupported morning brief schema");
        drop(store);
        drop(h);
        let reopened = open();
        let store = reopened.app_store("morning-brief").unwrap();
        let page = store
            .transaction(|tx| {
                assert!(tx.get("schema")?.is_none());
                assert!(tx.get("history/interrupted")?.is_none());
                history(&Rows(tx), true, None)
            })
            .unwrap();
        assert!(page.items.is_empty());
        assert!(reopened.snapshot().unwrap().messages.is_empty());
    }
}

#[cfg(test)]
mod recovery {
    #[tokio::test]
    async fn lost_notification_ack_does_not_send_a_second_alert() {
        let root = tempfile::tempdir().unwrap();
        struct Lost(std::cell::Cell<usize>);
        impl super::schedule::Notifications for Lost {
            fn send(&self, _: &str) -> Result<bool, String> {
                self.0.set(self.0.get() + 1);
                Err("lost acknowledgement".into())
            }
        }
        let deliveries = Lost(std::cell::Cell::new(0));
        let mut messages = 0;
        for _ in 0..2 {
            let (model, stream) = crate::fixture::sample();
            let h = flowy_pa_harness::Harness::open(
                root.path(),
                "local-workspace",
                model,
                stream,
            )
            .unwrap();
            let id = h.publish_notice("once/today", "查看日程").unwrap();
            assert_eq!(
                super::schedule::notify_once(&h, &deliveries, &id).unwrap(),
                super::schedule::Notification::Unknown
            );
            messages = h
                .snapshot()
                .unwrap()
                .messages
                .iter()
                .filter(|m| m.origin == "notice")
                .count();
        }
        assert_eq!(messages, 1);
        assert_eq!(deliveries.0.get(), 1);
    }
}
