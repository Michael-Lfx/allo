use super::{RunTarget, test_session};
use crate::app::FlowyApp;
use flowy_automation::RunId;
use std::path::{Path, PathBuf};

pub(super) struct Seed {
    pub current: String,
    pub ids: [RunId; 2],
    pub control: Option<RunId>,
    pub workspace: PathBuf,
    pub scope_key: Option<String>,
}

fn persist_runs(
    root: &Path,
    target: RunTarget,
    scope: &flowy_agent::TurnScope,
    baseline: i64,
    owner_key: &str,
    owner: &str,
    current: &str,
) -> ([RunId; 2], Option<RunId>) {
    use flowy_automation::{
        Access, Action, Automation, AutomationId, AutomationStore, Run,
        RunStatus, schedule::TriggerSpec,
    };
    let session = test_session(1);
    let key = crate::app::verified_account_key(&session).unwrap();
    let store = AutomationStore::open(
        &crate::app::runtime::automation_runtime::automation_store_path(
            root,
            Some(&key),
        ),
    )
    .unwrap();
    store.bind_host(owner_key).unwrap();
    let save_run = |i: i64, conversation_id: &str| {
        let task = Automation {
            id: AutomationId::generate(),
            owner_key: Some(owner_key.into()),
            conversation_id: conversation_id.to_owned(),
            title: "Scheduled".into(),
            action: Action::Reminder {
                text: "Hello".into(),
            },
            trigger: TriggerSpec::Once {
                scheduled_at_ms: baseline + i * 100_000,
            },
            access: Access::Read,
            enabled: matches!(target, RunTarget::Archived),
            paused_reason: None,
            grant: None,
            next_run_at_ms: None,
            created_at_ms: i,
            updated_at_ms: i,
            context_scope_json: (!matches!(target, RunTarget::LegacyScope))
                .then(|| serde_json::to_string(scope).unwrap()),
        };
        store.save(&task).unwrap();
        let mut run = Run::started(task.id, baseline + i * 10);
        run.finished_at_ms = Some(baseline + i * 10 + 1);
        run.status = RunStatus::Succeeded;
        run.output = Some("A-472".into());
        store.save_run(&run).unwrap();
        run.id
    };
    let ids = [1, 2].map(|i| save_run(i, owner));
    let control = matches!(target, RunTarget::Historical).then(|| {
        assert_ne!(owner, current);
        save_run(3, current)
    });
    drop(store);

    (ids, control)
}

pub(super) fn seed(
    app: &mut FlowyApp,
    cx: &mut gpui::Context<'_, FlowyApp>,
    root: &Path,
    target: RunTarget,
) -> Seed {
    let a = &root.join("A");
    let b = root.join("B");
    app.stop_automation_runtime(cx);
    let baseline =
        i64::try_from(app.notifications.inbox_mut().baseline_ms()).unwrap();
    let agent = app.studio.read(cx).agent.clone();
    let owner = agent.create_router_session().unwrap();
    let current =
        if matches!(target, RunTarget::Historical | RunTarget::Missing) {
            agent.create_router_session().unwrap()
        } else {
            owner.clone()
        };
    let mut workspace = app.studio.update(cx, |panel, cx| {
        panel.open_session(&current, cx);
        panel.bind_draft_workspace(a, cx).unwrap()
    });
    let scope = flowy_agent::TurnScope::project(None, workspace.clone());
    let (ids, control) = persist_runs(
        root,
        target,
        &scope,
        baseline,
        &agent.automation_executor().account_key().unwrap(),
        &owner,
        &current,
    );
    app.start_automation(cx);
    let service = app.automations.read(cx).service().unwrap().clone();
    assert_ne!(ids[0], ids[1]);
    for id in ids {
        assert!(service.run(id).unwrap().is_some());
    }
    if matches!(target, RunTarget::AcrossProjects) {
        workspace = app.studio.update(cx, |panel, cx| {
            let dir = panel.bind_draft_workspace(&b, cx).unwrap();
            panel.fill_prompt("B draft", cx);
            panel.attach_staged_file(
                flowy_agent::AttachmentReference {
                    path: b.join("测试记录.md"),
                    display_name: "测试记录.md".into(),
                    mime: "text/markdown".into(),
                    byte_len: "已全部通过（B-819）".len() as u64,
                    staged: false,
                },
                cx,
            );
            dir
        });
    }
    // Reload from the SQLite runtime via production sync, then from the account inbox.
    app.load_account_notifications(cx);
    let active = agent.active_context_scope_key();
    if matches!(target, RunTarget::AcrossProjects | RunTarget::Same) {
        let expected = flowy_agent::turn_context_scope_key(
            &flowy_agent::TurnScope::project(None, workspace.clone()),
        )
        .unwrap();
        let target_key = flowy_agent::turn_context_scope_key(&scope).unwrap();
        assert_eq!(active.as_deref(), Some(expected.as_str()));
        assert_eq!(target_key == expected, matches!(target, RunTarget::Same));
    }

    Seed {
        current,
        ids,
        control,
        workspace,
        scope_key: active,
    }
}
