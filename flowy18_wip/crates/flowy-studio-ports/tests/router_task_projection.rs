//! Exercise public Router and board interfaces across process boundaries.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flowy_agent::{
    AgentHandle, AgentWorkspace, LlmConfig, RouterTaskChange, RouterTaskDraft,
    ScopedRouterTaskPage, TurnStatus, resolve_safe_local_dir,
};
use flowy_core::fs;
use flowy_studio_ports::task_projection::{
    BoardTaskInput, PendingTaskBoard, TaskBoardScope, TaskKey,
    project_task_board,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const CHILD_ROOT: &str = "FLOWY_ROUTER_TASK_PROJECTION_FIXTURE";
const STAGE: &str = "FLOWY_ROUTER_TASK_PROJECTION_STAGE";

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn board_scope(
    root: &str,
    page: &ScopedRouterTaskPage,
) -> Result<TaskBoardScope, &'static str> {
    TaskBoardScope::new(root, page.turn_scope.clone(), page.page.revision)
        .ok_or("invalid request scope")
}

fn collect(
    host: &AgentHandle,
    root: &str,
    page: &ScopedRouterTaskPage,
) -> Result<PendingTaskBoard, &'static str> {
    let scope = board_scope(root, page)?;
    let tasks = page
        .page
        .tasks
        .iter()
        .map(|task| BoardTaskInput {
            key: TaskKey {
                root_session_id: root,
                scope_key: scope.scope_key(),
                task_id: task.task_id.as_str(),
                goal_rev: task.goal_rev,
            },
            title: &task.title,
        })
        .collect::<Vec<_>>();
    let inputs =
        host.session_board_snapshot_inputs(root, &host.visible_acceptances());
    project_task_board(&inputs, &scope, &tasks, &[])
        .ok_or("invalid task projection")
}

fn read_projected(
    host: &AgentHandle,
    root: &str,
    sizes: &[usize],
) -> TestResult<Vec<String>> {
    let mut cursor = None;
    let mut ids = Vec::new();
    for &size in sizes {
        let page = host.router_task_page(root, cursor.as_ref(), 32)?;
        let batch = collect(host, root, &page)?;
        let fresh = host.router_task_page(root, None, 1)?;
        let board = batch
            .into_current(Some(&board_scope(root, &fresh)?))
            .ok_or("current projection rejected")?;
        assert_eq!(board.tasks.len(), size);
        assert_eq!(page.page.tasks.len(), size);
        assert_eq!(board.ungrouped.len(), 0);
        for (projected, stored) in board.tasks.iter().zip(&page.page.tasks) {
            assert_eq!(projected.task_id, stored.task_id.as_str());
            assert_eq!(projected.goal_rev, 1);
            assert_eq!(projected.goal_rev, stored.goal_rev);
            assert_eq!(projected.title.as_deref(), Some(stored.title.as_str()));
            assert_eq!(
                stored.title,
                if ids.len() == 64 {
                    "Last item"
                } else {
                    "Review"
                }
            );
            assert!(!projected.has_assignment);
            assert_eq!(projected.assignments.len(), 0);
            ids.push(projected.task_id.clone());
        }
        cursor = page.page.next;
        assert_eq!(cursor.is_some(), ids.len() < sizes.iter().sum::<usize>());
    }
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
    Ok(ids)
}

fn verify_unassigned(host: &AgentHandle, root: &str) {
    assert_eq!(host.child_works(root).len(), 0);
    assert_eq!(host.active_claim_count(), 0);
    assert_eq!(host.pending_acceptances().len(), 0);
    assert_eq!(host.visible_acceptances().len(), 0);
}

fn append(
    host: &AgentHandle,
    stage: usize,
    project: AgentWorkspace,
    start: usize,
    end: usize,
) -> TestResult {
    let submission = stage as u128 + 1;
    let active = host.active_session_id();
    let root = host.submit_primary_router_chat_if_active(
        submission,
        "Plan only",
        active.as_deref(),
        host.context_generation(),
        Some(project),
    )?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while host.session_status(&root).is_busy() {
        assert!(Instant::now() < deadline, "local echo turn did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(host.session_status(&root), TurnStatus::Completed);
    let source = format!("submission-{submission:032x}");
    let initial = format!("submission-{:032x}", 1_u128);
    let plan = (stage != 0).then_some(initial.as_str());
    let drafts = (start..end)
        .map(|i| RouterTaskDraft {
            item_key: format!("goal-{i}"),
            title: if i == 64 {
                "Last item".into()
            } else {
                "Review".into()
            },
            acceptance: "Check the figures".into(),
            depends_on: vec![],
        })
        .collect::<Vec<_>>();
    verify_unassigned(host, &root);
    // Discard the response. Recovery must work before the first replay.
    drop(host.save_router_tasks(&root, &source, plan, &drafts)?);
    verify_unassigned(host, &root);
    Ok(())
}

fn reject_late_batches(
    host: &AgentHandle,
    root: &str,
    first_project: AgentWorkspace,
) -> TestResult {
    let old = host.router_task_page(root, None, 1)?;
    let revoked = collect(host, root, &old)?;
    let outdated = collect(host, root, &old)?;
    let first = &old.page.tasks[0];
    host.set_workspace_for_new_sessions(None);
    let current = host.router_task_page(root, None, 1)?;
    assert_eq!(current.page.tasks.len(), 0);
    assert!(
        revoked
            .into_current(Some(&board_scope(root, &current)?))
            .is_none()
    );
    host.set_workspace_for_new_sessions(Some(first_project));
    host.change_router_task(
        root,
        &first.task_id,
        first.row_rev,
        RouterTaskChange::Delete,
    )?;
    let current = host.router_task_page(root, None, 1)?;
    assert!(
        outdated
            .into_current(Some(&board_scope(root, &current)?))
            .is_none()
    );
    Ok(())
}

fn run_stage(dir: &Path, stage: usize) -> TestResult {
    let host = AgentHandle::with_config(dir.join("data"), LlmConfig::default());
    let project_dir = dir.join("project");
    fs::create_dir_all(&project_dir)?;
    let project = AgentWorkspace {
        project_id: "planned".into(),
        root: resolve_safe_local_dir(&project_dir)
            .ok_or("temporary project unavailable")?,
    };
    let previous = dir.join("observed-ids.json");
    let sizes: &[usize] = match stage {
        0 => &[],
        1 => &[1],
        2 => &[32, 32],
        _ => &[32, 32, 1],
    };
    if stage > 0 {
        let root = host.primary_router_id().ok_or("missing primary router")?;
        host.select_session(&root)?;
        host.set_workspace_for_new_sessions(Some(project.clone()));
        let page = host.router_task_page(&root, None, 1)?;
        assert_eq!(
            page.turn_scope.workspace.ok_or("missing workspace")?.root,
            project.root
        );
        let expected: Vec<String> =
            serde_json::from_slice(&fs::read(&previous)?)?;
        assert_eq!(read_projected(&host, &root, sizes)?, expected);
        verify_unassigned(&host, &root);
        if stage == 3 {
            assert_eq!(expected.len(), 65);
            return reject_late_batches(&host, &root, project);
        }
    }
    let next: &[usize] = match stage {
        0 => &[1],
        1 => &[32, 32],
        _ => &[32, 32, 1],
    };
    host.set_workspace_for_new_sessions(Some(project.clone()));
    append(&host, stage, project, sizes.iter().sum(), next.iter().sum())?;
    let root = host.primary_router_id().ok_or("missing primary router")?;
    let observed = read_projected(&host, &root, next)?;
    fs::write(previous, serde_json::to_vec(&observed)?)?;
    Ok(())
}

#[test]
fn unassigned_tasks_survive_three_process_restarts() -> TestResult {
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let dir = Path::new(&root);
        assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
        assert!(
            dir.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("router-board-")
        );
        let stage = std::env::var(STAGE)?.parse()?;
        assert!(stage <= 3);
        return run_stage(dir, stage);
    }
    let dir = std::env::temp_dir().join(format!(
        "router-board-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    fs::create_dir(&dir)?;
    let fixture = Fixture(dir);
    for stage in 0..=3 {
        let result = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "unassigned_tasks_survive_three_process_restarts",
                "--nocapture",
            ])
            .env(CHILD_ROOT, &fixture.0)
            .env(STAGE, stage.to_string())
            .output()?;
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "stage {stage}: {stdout}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    Ok(())
}

#[test]
fn delayed_page_cannot_be_relabelled_with_a_different_home_root() -> TestResult
{
    let page = ScopedRouterTaskPage {
        root_session_id: "original".to_owned(),
        turn_scope: flowy_agent::TurnScope::home(),
        page: flowy_agent::RouterTaskPage {
            revision: 9,
            tasks: vec![],
            next: None,
        },
    };
    let other = ScopedRouterTaskPage {
        root_session_id: "other".to_owned(),
        ..page.clone()
    };
    let original = board_scope("original", &page)?;
    let current = board_scope("other", &other)?;
    assert_ne!(original, current);
    assert!(board_scope("other", &page).is_err());
    Ok(())
}
