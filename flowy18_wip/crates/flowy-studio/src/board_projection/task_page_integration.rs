use std::path::PathBuf;
use std::time::{Duration, Instant};

use flowy_agent::{
    AgentHandle, AgentWorkspace, LlmConfig, RouterTaskDraft, RouterTaskRole,
    TurnStatus, WorkAccessMode, resolve_safe_local_dir,
};
use flowy_core::fs;

use super::task_page;

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn task_page_collects_ordered_preparing_rows_with_current_project_access()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture =
        Fixture(crate::test_support::temp_test_path("task_page_integration"));
    let project_dir = fixture.0.join("project");
    fs::create_dir_all(&project_dir)?;
    let project = AgentWorkspace {
        project_id: "planned".into(),
        root: resolve_safe_local_dir(&project_dir)
            .ok_or("temporary project unavailable")?,
    };
    let host =
        AgentHandle::with_config(fixture.0.join("data"), LlmConfig::default());
    host.set_autonomous_drain(false);
    host.set_workspace_for_new_sessions(Some(project.clone()));
    let submission = 17_u128;
    let active = host.active_session_id();
    let root = host.submit_primary_router_chat_if_active(
        submission,
        "Review figures, then write a summary.",
        active.as_deref(),
        host.context_generation(),
        Some(project.clone()),
    )?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while host.session_status(&root).is_busy() {
        assert!(Instant::now() < deadline, "local echo turn did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(host.session_status(&root), TurnStatus::Completed);

    let grant = format!("submission-{submission:032x}");
    let tasks = host.save_router_tasks(
        &root,
        &grant,
        None,
        &[
            RouterTaskDraft {
                item_key: "review".into(),
                title: "Review figures".into(),
                acceptance: "Check the source values".into(),
                depends_on: Vec::new(),
            },
            RouterTaskDraft {
                item_key: "summary".into(),
                title: "Write summary".into(),
                acceptance: "Summarize the checked figures".into(),
                depends_on: vec!["review".into()],
            },
        ],
    )?;
    assert_eq!(tasks.len(), 2);
    let roles = [RouterTaskRole {
        slot_key: "reviewer".into(),
        required: true,
        operation_key: "review-source".into(),
        brief: "Review the source figures".into(),
        access_mode: WorkAccessMode::ReadOnly,
        target_work_id: None,
        expected_files: Vec::new(),
    }];
    let prepared = host.prepare_router_assignments(
        &root,
        &grant,
        &tasks[0].task_id,
        tasks[0].goal_rev,
        &roles,
    )?;
    assert_eq!(prepared.len(), 1);
    let inputs =
        host.session_board_snapshot_inputs(&root, &host.visible_acceptances());
    let board = task_page::collect(&host, &inputs).ok_or("missing board")?;
    assert_eq!(board.access_epoch, host.context_generation());
    assert_eq!(board.task_revision, host.router_task_revision());
    assert_eq!(board.tasks.len(), 2);
    let first = &board.tasks[0];
    let second = &board.tasks[1];
    assert_eq!(first.task_id, tasks[0].task_id.as_str());
    assert_eq!(second.task_id, tasks[1].task_id.as_str());
    assert_eq!(first.title.as_deref(), Some("Review figures"));
    assert_eq!(second.title.as_deref(), Some("Write summary"));
    assert_eq!(first.preparing, [prepared[0].assignment_id.as_str()]);
    assert_eq!(first.assignments.len(), 0);
    assert_eq!(second.preparing.len(), 0);
    assert!(!second.has_assignment);
    assert_eq!(board.ungrouped.len(), 0);
    assert_eq!(host.child_works(&root).len(), 0);

    host.set_workspace_for_new_sessions(None);
    assert_ne!(host.context_generation(), board.access_epoch);
    assert!(
        task_page::collect(&host, &inputs)
            .is_none_or(|revoked| revoked.tasks.is_empty())
    );
    host.set_workspace_for_new_sessions(Some(project));
    let fresh =
        host.session_board_snapshot_inputs(&root, &host.visible_acceptances());
    let restored =
        task_page::collect(&host, &fresh).ok_or("missing restored board")?;
    assert_eq!(restored.tasks, board.tasks);
    assert_eq!(restored.access_epoch, host.context_generation());
    assert_ne!(restored.access_epoch, board.access_epoch);
    Ok(())
}
