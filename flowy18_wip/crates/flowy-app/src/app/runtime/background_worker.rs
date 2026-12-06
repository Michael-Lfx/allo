//! Hardened OS-thread workers bridged into GPUI entity foreground tasks.
//!
//! Guarantees shared across all `flowy-app` background OS workers:
//! - Named threads (`std::thread::Builder`, `<= 15` ASCII bytes for Linux `PR_SET_NAME`)
//! - Worker panics caught via `catch_unwind`, logged with thread name & payload, and
//!   converted to domain failures so UI loading states never wedge
//! - OS thread spawn failures surfaced synchronously with zero dangling pollers
//! - Poison-safe mutex recovery and `Release`/`Acquire` completion flags
//! - Immediate poller exit when the owning `WeakEntity` drops

use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gpui::{Context, Task};

const POLL_INTERVAL: Duration = Duration::from_millis(40);

/// Failure reported to callers when a background OS worker cannot complete normally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum WorkerFailure {
    SpawnFailed(String),
    Panicked(String),
    ExitedWithoutResult,
}

impl fmt::Display for WorkerFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SpawnFailed(error) => {
                write!(f, "worker thread spawn failed: {error}")
            }
            Self::Panicked(message) => {
                write!(f, "worker thread panicked: {message}")
            }
            Self::ExitedWithoutResult => {
                write!(
                    f,
                    "worker thread exited without delivering a terminal result"
                )
            }
        }
    }
}

/// Pushes one note into a streaming worker queue, recovering gracefully if a
/// prior panic poisoned the queue mutex.
pub(in crate::app) fn push_stream_note<T>(
    notes: &Arc<Mutex<VecDeque<T>>>,
    note: T,
) {
    lock_unpoisoned(notes).push_back(note);
}

/// Spawns a named OS thread for a one-shot blocking job and polls its outcome
/// on the GPUI foreground executor until delivered or the owning entity drops.
///
/// If spawning the OS thread fails, `on_failure` and `apply` run synchronously
/// on the caller's context and `None` is returned (no dangling polling task).
pub(in crate::app) fn spawn_one_shot<E, T, W, F, A>(
    entity: &mut E,
    cx: &mut Context<'_, E>,
    thread_name: &'static str,
    work: W,
    on_failure: F,
    apply: A,
) -> Option<Task<()>>
where
    E: 'static,
    T: Send + 'static,
    W: FnOnce() -> T + Send + 'static,
    F: FnOnce(WorkerFailure) -> T + 'static,
    A: FnOnce(&mut E, T, &mut Context<'_, E>) + 'static,
{
    let slot: Arc<Mutex<Option<Result<T, WorkerFailure>>>> =
        Arc::new(Mutex::new(None));
    let worker_done = Arc::new(AtomicBool::new(false));
    let writer = Arc::clone(&slot);
    let done_writer = Arc::clone(&worker_done);

    if let Err(error) = spawn_named_thread(thread_name, move || {
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(work)).map_err(
            |payload| {
                let message = panic_payload_message(payload.as_ref());
                tracing::error!(
                    target: "flowy.worker",
                    thread = thread_name,
                    panic = %message,
                    "background worker panicked"
                );
                WorkerFailure::Panicked(message)
            },
        );
        *lock_unpoisoned(&writer) = Some(outcome);
        done_writer.store(true, Ordering::Release);
    }) {
        tracing::error!(
            target: "flowy.worker",
            thread = thread_name,
            error = %error,
            "background worker thread spawn failed"
        );
        let value = on_failure(WorkerFailure::SpawnFailed(error.to_string()));
        apply(entity, value, cx);
        return None;
    }

    Some(cx.spawn(async move |weak, cx| {
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            if weak.upgrade().is_none() {
                break;
            }
            // Acquire `worker_done` BEFORE reading `slot` so the worker's
            // write before `Release` is guaranteed visible.
            let done = worker_done.load(Ordering::Acquire);
            let outcome = lock_unpoisoned(&slot).take();
            let Some(outcome) = outcome else {
                if done {
                    let value = on_failure(WorkerFailure::ExitedWithoutResult);
                    let _ = weak.update(cx, |entity, cx| {
                        apply(entity, value, cx);
                    });
                    break;
                }
                continue;
            };
            let value = outcome.unwrap_or_else(on_failure);
            let _ = weak.update(cx, |entity, cx| {
                apply(entity, value, cx);
            });
            break;
        }
    }))
}

/// Spawns a named OS thread that emits incremental `T` notes into a shared
/// `VecDeque<T>` and drains batches on the GPUI foreground executor.
///
/// `apply` returns `true` once a terminal note has been consumed. On OS thread
/// spawn failure or worker panic, `on_failure` synthesizes a terminal `T` note
/// so callers always leave loading/in-flight states cleanly.
pub(in crate::app) fn spawn_stream<E, T, W, F, A>(
    entity: &mut E,
    cx: &mut Context<'_, E>,
    thread_name: &'static str,
    work: W,
    on_failure: F,
    mut apply: A,
) -> Option<Task<()>>
where
    E: 'static,
    T: Send + 'static,
    W: FnOnce(Arc<Mutex<VecDeque<T>>>) + Send + 'static,
    F: FnOnce(WorkerFailure) -> T + 'static,
    A: for<'a> FnMut(&mut E, Vec<T>, &mut Context<'a, E>) -> bool + 'static,
{
    let queue: Arc<Mutex<VecDeque<T>>> = Arc::new(Mutex::new(VecDeque::new()));
    let worker_failure: Arc<Mutex<Option<WorkerFailure>>> =
        Arc::new(Mutex::new(None));
    let worker_done = Arc::new(AtomicBool::new(false));
    let queue_writer = Arc::clone(&queue);
    let failure_writer = Arc::clone(&worker_failure);
    let done_writer = Arc::clone(&worker_done);

    if let Err(error) = spawn_named_thread(thread_name, move || {
        if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
            work(queue_writer);
        })) {
            let message = panic_payload_message(payload.as_ref());
            tracing::error!(
                target: "flowy.worker",
                thread = thread_name,
                panic = %message,
                "background stream worker panicked"
            );
            *lock_unpoisoned(&failure_writer) =
                Some(WorkerFailure::Panicked(message));
        }
        done_writer.store(true, Ordering::Release);
    }) {
        tracing::error!(
            target: "flowy.worker",
            thread = thread_name,
            error = %error,
            "background stream worker thread spawn failed"
        );
        let terminal =
            on_failure(WorkerFailure::SpawnFailed(error.to_string()));
        let _ = apply(entity, vec![terminal], cx);
        return None;
    }

    let mut on_failure = Some(on_failure);
    Some(cx.spawn(async move |weak, cx| {
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            if weak.upgrade().is_none() {
                break;
            }
            // Acquire `worker_done` BEFORE reading `queue` and `worker_failure`
            // so all notes and any panic record stored before `Release` are visible.
            let done = worker_done.load(Ordering::Acquire);
            let mut batch = {
                let mut guard = lock_unpoisoned(&queue);
                guard.drain(..).collect::<Vec<_>>()
            };
            if done
                && let Some(failure) = lock_unpoisoned(&worker_failure).take()
                && let Some(build_failure) = on_failure.take()
            {
                batch.push(build_failure(failure));
            }
            let mut finished = false;
            if !batch.is_empty() {
                let updated = weak
                    .update(cx, |entity, cx| {
                        finished = apply(entity, batch, cx);
                    })
                    .is_ok();
                if finished || !updated {
                    break;
                }
            }
            if done {
                if let Some(build_failure) = on_failure.take() {
                    tracing::error!(
                        target: "flowy.worker",
                        thread = thread_name,
                        "background stream worker exited without delivering a terminal event"
                    );
                    let terminal =
                        build_failure(WorkerFailure::ExitedWithoutResult);
                    let _ = weak.update(cx, |entity, cx| {
                        let _ = apply(entity, vec![terminal], cx);
                    });
                }
                break;
            }
        }
    }))
}

fn spawn_named_thread(
    name: &'static str,
    body: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    debug_assert!(
        name.is_ascii()
            && !name.is_empty()
            && name.len() <= 15
            && !name.contains('\0'),
        "worker thread name `{name}` must be 1..=15 non-NUL ASCII bytes for Linux PR_SET_NAME"
    );
    #[cfg(test)]
    if take_forced_spawn_failure() {
        return Err(std::io::Error::other("injected thread spawn failure"));
    }
    std::thread::Builder::new()
        .name(name.into())
        .spawn(body)
        .map(|_| ())
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn panic_payload_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|msg| (*msg).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_owned())
}

#[cfg(test)]
std::thread_local! {
    static FORCE_NEXT_SPAWN_FAILURE: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn take_forced_spawn_failure() -> bool {
    FORCE_NEXT_SPAWN_FAILURE.with(|flag| flag.replace(false))
}

#[cfg(test)]
#[must_use]
pub(in crate::app) struct SpawnFailureGuard;

#[cfg(test)]
impl Drop for SpawnFailureGuard {
    fn drop(&mut self) {
        FORCE_NEXT_SPAWN_FAILURE.with(|flag| flag.set(false));
    }
}

/// Forces the next `spawn_named_thread` call on the current thread to return
/// an `io::Error` (thread-local so parallel tests stay isolated).
#[cfg(test)]
pub(in crate::app) fn fail_next_thread_spawn() -> SpawnFailureGuard {
    FORCE_NEXT_SPAWN_FAILURE.with(|flag| flag.set(true));
    SpawnFailureGuard
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::state::LoginPhase;
    use crate::app::test_support::{open_sized_app, test_root};
    use gpui::{AppContext, Entity, TestAppContext};
    use std::sync::Barrier;

    #[derive(Default)]
    struct TestHarness {
        loading: bool,
        events: Vec<String>,
        task: Option<Task<()>>,
    }

    fn drain_harness(
        entity: &Entity<TestHarness>,
        cx: &TestAppContext,
        done: impl Fn(&TestHarness) -> bool,
    ) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            cx.background_executor
                .advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            if entity.read_with(cx, |state, _| done(state)) {
                return;
            }
        }
    }

    #[gpui::test]
    fn one_shot_delivers_ok_and_recovers_from_panic_and_spawn_error(
        cx: &mut TestAppContext,
    ) {
        let harness = cx.new(|_| TestHarness::default());

        // 1. Happy path: worker delivers Result::Ok on named OS thread.
        harness.update(cx, |state, cx| {
            state.loading = true;
            state.task = spawn_one_shot(
                state,
                cx,
                "flowy-test-ok",
                || {
                    let name =
                        std::thread::current().name().unwrap_or("").to_owned();
                    Ok::<String, WorkerFailure>(name)
                },
                Err,
                |state, outcome, _| {
                    state.loading = false;
                    state.events.push(match outcome {
                        Ok(name) => format!("ok:{name}"),
                        Err(err) => format!("err:{err}"),
                    });
                },
            );
            assert!(state.task.is_some());
        });
        drain_harness(&harness, cx, |state| !state.loading);
        harness.read_with(cx, |state, _| {
            assert!(!state.loading);
            assert_eq!(state.events, vec!["ok:flowy-test-ok".to_owned()]);
        });

        // 2. Hostile: worker panic is caught and unblocks loading state.
        harness.update(cx, |state, cx| {
            state.loading = true;
            state.events.clear();
            state.task = spawn_one_shot(
                state,
                cx,
                "flowy-test-pan",
                || -> Result<String, WorkerFailure> {
                    panic!("simulated boom");
                },
                Err,
                |state, outcome, _| {
                    state.loading = false;
                    state.events.push(match outcome {
                        Ok(v) => format!("ok:{v}"),
                        Err(err) => err.to_string(),
                    });
                },
            );
            assert!(state.task.is_some());
        });
        drain_harness(&harness, cx, |state| !state.loading);
        harness.read_with(cx, |state, _| {
            assert!(!state.loading);
            assert_eq!(
                state.events,
                vec!["worker thread panicked: simulated boom".to_owned()]
            );
        });

        // 3. Hostile: OS thread spawn failure resolves synchronously with no task.
        harness.update(cx, |state, cx| {
            state.loading = true;
            state.events.clear();
            let _guard = fail_next_thread_spawn();
            state.task = spawn_one_shot(
                state,
                cx,
                "flowy-test-spn",
                || Ok::<String, WorkerFailure>("unreachable".to_owned()),
                Err,
                |state, outcome, _| {
                    state.loading = false;
                    state.events.push(match outcome {
                        Ok(v) => format!("ok:{v}"),
                        Err(err) => err.to_string(),
                    });
                },
            );
            assert!(
                state.task.is_none(),
                "spawn failure must not leave a dangling polling task"
            );
            assert!(!state.loading);
            assert!(
                state
                    .events
                    .first()
                    .is_some_and(|e| e.contains("spawn failed")),
                "unexpected events: {:?}",
                state.events
            );
        });
    }

    #[gpui::test]
    fn stream_recovers_from_poisoned_mutex_panic_and_spawn_failure(
        cx: &mut TestAppContext,
    ) {
        let harness = cx.new(|_| TestHarness::default());

        // 1. Hostile: worker emits progress, then panics WHILE holding the queue mutex.
        harness.update(cx, |state, cx| {
            state.loading = true;
            state.task = spawn_stream(
                state,
                cx,
                "flowy-strm-poi",
                |notes| {
                    push_stream_note(&notes, "preview".to_owned());
                    let _poison_guard = notes.lock().unwrap();
                    panic!("panic while holding queue lock");
                },
                |failure| format!("failed:{failure}"),
                |state, batch, _| {
                    let mut done = false;
                    for item in batch {
                        if item.starts_with("failed:") {
                            state.loading = false;
                            done = true;
                        }
                        state.events.push(item);
                    }
                    done
                },
            );
            assert!(state.task.is_some());
        });
        drain_harness(&harness, cx, |state| !state.loading);
        harness.read_with(cx, |state, _| {
            assert!(!state.loading);
            assert_eq!(state.events.len(), 2);
            assert_eq!(state.events[0], "preview");
            assert!(state.events[1].contains("panic while holding queue lock"));
        });

        // 2. Hostile: OS thread spawn failure delivers terminal note immediately.
        harness.update(cx, |state, cx| {
            state.loading = true;
            state.events.clear();
            let _guard = fail_next_thread_spawn();
            state.task = spawn_stream(
                state,
                cx,
                "flowy-strm-spn",
                |_notes| {},
                |failure| format!("failed:{failure}"),
                |state, batch, _| {
                    state.loading = false;
                    state.events.extend(batch);
                    true
                },
            );
            assert!(state.task.is_none());
            assert!(!state.loading);
            assert!(
                state
                    .events
                    .first()
                    .is_some_and(|e| e.contains("spawn failed")),
            );
        });
    }

    #[gpui::test]
    fn stream_synthesizes_terminal_failure_on_silent_worker_exit(
        cx: &mut TestAppContext,
    ) {
        let harness = cx.new(|_| TestHarness::default());

        // 1. Hostile: worker returns normally without pushing any note.
        harness.update(cx, |state, cx| {
            state.loading = true;
            state.task = spawn_stream(
                state,
                cx,
                "flowy-strm-emp",
                |_notes| {},
                |failure| format!("failed:{failure}"),
                |state, batch, _| {
                    let mut done = false;
                    for item in batch {
                        if item.starts_with("failed:") {
                            state.loading = false;
                            done = true;
                        }
                        state.events.push(item);
                    }
                    done
                },
            );
            assert!(state.task.is_some());
        });
        drain_harness(&harness, cx, |state| !state.loading);
        harness.read_with(cx, |state, _| {
            assert!(!state.loading);
            assert_eq!(state.events.len(), 1);
            assert!(
                state.events[0]
                    .contains("exited without delivering a terminal result")
            );
        });

        // 2. Hostile: worker pushes non-terminal preview then returns without Done.
        harness.update(cx, |state, cx| {
            state.loading = true;
            state.events.clear();
            state.task = spawn_stream(
                state,
                cx,
                "flowy-strm-prv",
                |notes| {
                    push_stream_note(&notes, "preview".to_owned());
                },
                |failure| format!("failed:{failure}"),
                |state, batch, _| {
                    let mut done = false;
                    for item in batch {
                        if item.starts_with("failed:") {
                            state.loading = false;
                            done = true;
                        }
                        state.events.push(item);
                    }
                    done
                },
            );
            assert!(state.task.is_some());
        });
        drain_harness(&harness, cx, |state| !state.loading);
        harness.read_with(cx, |state, _| {
            assert!(!state.loading);
            assert_eq!(state.events.len(), 2);
            assert_eq!(state.events[0], "preview");
            assert!(
                state.events[1]
                    .contains("exited without delivering a terminal result")
            );
        });
    }

    #[gpui::test]
    fn dropped_entity_breaks_poller_without_waiting_for_blocked_worker(
        cx: &mut TestAppContext,
    ) {
        let gate = Arc::new(Barrier::new(2));
        let worker_gate = Arc::clone(&gate);
        let applied = Arc::new(AtomicBool::new(false));
        let applied_cb = Arc::clone(&applied);

        let harness = cx.new(|_| TestHarness::default());
        let detached_task = harness.update(cx, |state, cx| {
            spawn_one_shot(
                state,
                cx,
                "flowy-drop-tst",
                move || {
                    worker_gate.wait();
                    42_u32
                },
                |_| 0_u32,
                move |_, _, _| {
                    applied_cb.store(true, Ordering::SeqCst);
                },
            )
            .expect("worker thread should spawn")
        });
        // Detach the task so only `weak.upgrade().is_none()` can terminate it.
        let task_finished = Arc::new(AtomicBool::new(false));
        let task_finished_bg = Arc::clone(&task_finished);
        cx.foreground_executor()
            .spawn(async move {
                detached_task.await;
                task_finished_bg.store(true, Ordering::SeqCst);
            })
            .detach();

        // Drop the owning entity while the OS worker is still blocked on `gate`.
        drop(harness);
        cx.background_executor
            .advance_clock(Duration::from_millis(80));
        cx.run_until_parked();

        assert!(
            task_finished.load(Ordering::SeqCst),
            "poller must exit immediately once WeakEntity cannot upgrade"
        );
        assert!(!applied.load(Ordering::SeqCst));

        // Release the test worker thread cleanly so it does not leak.
        gate.wait();
    }

    #[gpui::test]
    fn login_flows_recover_cleanly_from_os_thread_spawn_failure(
        cx: &TestAppContext,
    ) {
        let root = test_root("worker-hardening-app");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

        // 1. Login send_login_code recovers synchronously from OS thread spawn failure.
        app.update(&mut vcx, |app, cx| {
            let _guard = fail_next_thread_spawn();
            app.auth
                .update(cx, crate::app::auth::AuthController::send_login_code);
        });
        app.read_with(&vcx, |app, cx| {
            let auth = app.auth.read(cx);
            assert_eq!(auth.phase(), LoginPhase::Idle);
            assert_eq!(auth.message(), Some("auth.unknown"));
            assert!(!auth.has_task_for_test());
        });

        // 2. Login network diagnose recovers synchronously from OS thread spawn failure.
        app.update(&mut vcx, |app, cx| {
            let _guard = fail_next_thread_spawn();
            app.auth.update(
                cx,
                crate::app::auth::AuthController::run_login_diagnose,
            );
        });
        app.read_with(&vcx, |app, cx| {
            let auth = app.auth.read(cx);
            assert_eq!(auth.message(), Some("login.diagnose_failed"));
            assert!(!auth.has_task_for_test());
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
