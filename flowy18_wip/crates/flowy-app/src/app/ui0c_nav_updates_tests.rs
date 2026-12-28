use super::*;
use crate::app::test_support::{open_sized_app, settle_frames, test_root};
use gpui::{Modifiers, TestAppContext, accesskit};
use gpui_kit::test::TestQueryExt as _;

fn seed_app_session_with_workspace(
    root: &std::path::Path,
    workspace_dir: &std::path::Path,
) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-app-1",
            "sessions": [
                {
                    "id": "r-app-1",
                    "title": "导航验收主对话",
                    "titled": true,
                    "updated_at": 1_700_000_010_000_u64,
                    "role": "router",
                    "origin": {
                        "kind": "project",
                        "project_id": "proj-bound"
                    },
                    "workspace": {
                        "project_id": "proj-bound",
                        "root": workspace_dir
                    },
                    "status": { "kind": "idle" },
                    "messages": [
                        {
                            "id": "m-u1",
                            "role": "user",
                            "content": [{ "type": "text", "text": "推进季度核对" }],
                            "source": { "kind": "user" }
                        },
                        {
                            "id": "m-a1",
                            "role": "assistant",
                            "content": [{ "type": "text", "text": "已启动工单处理。" }],
                            "source": { "kind": "model", "provider": "mock", "model": "mock" }
                        }
                    ],
                    "todos": []
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

fn count_visible_buttons(
    vcx: &mut gpui::VisualTestContext,
    label: &str,
) -> usize {
    vcx.update(|window, _| {
        window
            .find_all_by_label(label)
            .into_iter()
            .filter(|n| {
                n.visible() && n.role() == Some(accesskit::Role::Button)
            })
            .count()
    })
}

fn click_visible_button(vcx: &mut gpui::VisualTestContext, label: &str) {
    let bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(label)
            .into_iter()
            .find(|n| n.visible() && n.role() == Some(accesskit::Role::Button))
            .unwrap_or_else(|| panic!("missing visible button {label:?}"))
            .bounds()
    });
    vcx.simulate_click(bounds.center(), Modifiers::none());
    settle_frames(vcx);
}

#[gpui::test]
fn ui0c_four_primary_entries_present_and_memory_reuses_personalization_host(
    cx: &TestAppContext,
) {
    let root = test_root("ui0c-four-entries");
    let workspace_dir = root.join("bound-ws");
    std::fs::create_dir_all(&workspace_dir).expect("create workspace");
    seed_app_session_with_workspace(&root, &workspace_dir);

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let labels = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-app-1", cx);
        });
        (
            app.t("dock.chat"),
            app.t("dock.automation"),
            app.t("dock.library"),
            app.t("dock.memory"),
            app.t("dock.board"),
            app.t("dock.skill_market"),
            app.t("more.personal"),
        )
    });
    settle_frames(&mut vcx);

    let (chat, automation, library, memory, board, skills, personal) = labels;
    // A2 shell centers the 3 primary navigation tabs on a2-shell-top-bar.
    for (name, label) in [
        ("dock.chat", &chat),
        ("dock.memory", &memory),
        ("dock.library", &library),
    ] {
        assert_eq!(
            count_visible_buttons(&mut vcx, label),
            1,
            "expected exactly one visible top-bar button for {name} ({label:?})"
        );
    }
    assert_eq!(count_visible_buttons(&mut vcx, &personal), 0);
    // Secondary destinations live inside the avatar menu instead of a permanent dock.
    let avatar_bounds = vcx
        .debug_bounds("user-avatar-trigger")
        .expect("user-avatar-trigger bounds");
    vcx.simulate_click(avatar_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    for (name, label) in [
        ("dock.automation", &automation),
        ("dock.board", &board),
        ("dock.skill_market", &skills),
    ] {
        assert_eq!(
            count_visible_buttons(&mut vcx, label),
            1,
            "expected exactly one visible avatar-menu entry for {name} ({label:?})"
        );
    }
    app.update(&mut vcx, |app, cx| {
        app.user_menu = false;
        cx.notify();
    });
    settle_frames(&mut vcx);

    // Confirm workspace is genuinely bound before navigating to Memory.
    let bound_before = app.read_with(&vcx, |app, cx| {
        app.studio.read(cx).agent.session_bound_workspace("r-app-1")
    });
    assert!(
        bound_before.is_some(),
        "seeded project session must report a bound workspace before navigation"
    );

    // Clicking Memory routes to existing Personalization host (Section::More)
    // without clearing chat history or mutating the active session's bound workspace.
    click_visible_button(&mut vcx, &memory);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.section,
            Section::More,
            "Memory entry must reuse existing Section::More personalization host"
        );
        let agent = &app.studio.read(cx).agent;
        assert_eq!(
            agent.list_sessions().len(),
            1,
            "browsing Memory must not clear chat history"
        );
        assert_eq!(
            agent.session_bound_workspace("r-app-1"),
            bound_before,
            "browsing Memory must not mutate bound workspace"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0c_repeat_search_fold_preserves_unsent_draft(cx: &TestAppContext) {
    let root = test_root("ui0c-repeat-new-draft");
    let workspace_dir = root.join("bound-ws");
    std::fs::create_dir_all(&workspace_dir).expect("create workspace");
    seed_app_session_with_workspace(&root, &workspace_dir);

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.activate_quick_search_target(
            shell::quick_search::SearchTarget::FoldSection,
            cx,
        );
    });
    settle_frames(&mut vcx);

    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.fill_prompt("跨新建按钮保留的未发草稿", cx);
        });
    });
    settle_frames(&mut vcx);

    // Click New Draft a second time while already on Home: draft MUST be preserved.
    app.update(&mut vcx, |app, cx| {
        app.activate_quick_search_target(
            shell::quick_search::SearchTarget::FoldSection,
            cx,
        );
    });
    settle_frames(&mut vcx);

    app.read_with(&vcx, |app, cx| {
        let studio = app.studio.read(cx);
        assert_eq!(
            studio.agent.list_sessions().len(),
            1,
            "repeated fold/new-task navigation must not create duplicate empty sessions"
        );
        assert_eq!(studio.surface,StudioSurface::Chat);
        assert_eq!(
            studio.prompt.read(cx).value().as_ref(),
            "跨新建按钮保留的未发草稿",
            "repeated New Draft / fold click must preserve unsent draft"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0c_escape_key_dismisses_drawer_then_work_stage_in_studio(
    cx: &TestAppContext,
) {
    let root = test_root("ui0c-escape-layers");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-esc",
            "sessions": [
                {
                    "id": "r-esc",
                    "title": "分层 Esc 主对话",
                    "titled": true,
                    "updated_at": 3000,
                    "role": "router",
                    "status": { "kind": "idle" },
                    "messages": [
                        {
                            "id": "e-u1",
                            "role": "user",
                            "content": [{ "type": "text", "text": "验证分层 Esc" }],
                            "source": { "kind": "user" }
                        }
                    ]
                },
                {
                    "id": "w-esc-1",
                    "title": "Esc 工单",
                    "titled": true,
                    "updated_at": 3010,
                    "role": "worker",
                    "root_session_id": "r-esc",
                    "access_mode": "read_only",
                    "status": { "kind": "running" },
                    "messages": [
                        {
                            "id": "ew-u1",
                            "role": "user",
                            "content": [{ "type": "text", "text": "运行中工单" }],
                            "source": { "kind": "user" }
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-esc", cx);
            assert!(panel.open_work_in_main_stage(
                "r-esc",
                "w-esc-1",
                "Esc 工单".to_owned(),
                cx,
            ));
            panel.open_workbench_drawer(cx);
        });
    });
    settle_frames(&mut vcx);

    app.read_with(&vcx, |app, cx| {
        let s = app.studio.read(cx);
        assert!(s.is_drawer_open(cx));
        assert!(s.is_work_stage_active());
    });

    vcx.simulate_keystrokes("escape");
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        let s = app.studio.read(cx);
        assert!(
            !s.is_drawer_open(cx),
            "first Escape must close open Workbench drawer"
        );
        assert!(
            s.is_work_stage_active(),
            "first Escape must keep Work reading stage open"
        );
    });

    vcx.simulate_keystrokes("escape");
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        let s = app.studio.read(cx);
        assert!(
            !s.is_work_stage_active(),
            "second Escape must return from Work reading stage to Router"
        );
    });

    // R3: returning from Memory Management while an unbound work view is active
    // preserves StudioSurface::Chat when was_chat is true, and otherwise exits the old work view.
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            assert!(panel.open_work_in_main_stage(
                "r-esc",
                "w-esc-1",
                "Esc 工单".to_owned(),
                cx,
            ));
        });
        app.memory_return_context = Some(state::MemoryReturnContext {
            root_session_id: None,
            matter_id: None,
            was_chat: true,
        });
        app.return_from_memory_management(cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        let s = app.studio.read(cx);
        assert_eq!(s.surface, flowy_studio::StudioSurface::Chat);
        assert!(s.is_work_stage_active());
    });
    app.update(&mut vcx, |app, cx| {
        app.memory_return_context = Some(state::MemoryReturnContext {
            root_session_id: None,
            matter_id: None,
            was_chat: false,
        });
        app.return_from_memory_management(cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        let s = app.studio.read(cx);
        assert_eq!(s.surface, flowy_studio::StudioSurface::Chat);
        assert!(!s.is_work_stage_active());
    });

    // A creation starter leaves Work inspection. The PA owns the new draft;
    // it must not overwrite either the Work draft or the old session composer.
    let expected_starter =
        app.read_with(&vcx, |app, _| app.t("creation.starter"));
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-esc", cx);
            assert!(panel.open_work_in_main_stage(
                "r-esc",
                "w-esc-1",
                "Esc 工单".to_owned(),
                cx,
            ));
            panel.fill_prompt("Draft before creation start", cx);
        });
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.on_creation_event(&creation::CreationEvent::Start, cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        let s = app.studio.read(cx);
        assert_eq!(s.surface, flowy_studio::StudioSurface::Chat);
        assert!(!s.is_work_stage_active());
        assert_eq!(s.agent.active_session_id().as_deref(), Some("r-esc"));
        assert!(!app.inspecting_work);
        assert_eq!(app.pa.pending_draft(), Some(expected_starter.as_str()));
        assert_ne!(
            s.prompt.read(cx).value().as_str(),
            expected_starter.as_str()
        );
    });
    app.update(&mut vcx, |app, cx| {
        app.open_work_inspector(cx);
        app.studio.update(cx, |panel, cx| {
            assert!(panel.open_work_in_main_stage(
                "r-esc",
                "w-esc-1",
                "Esc 工单".to_owned(),
                cx
            ));
        });
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.studio.read(cx).compiled_draft_submission(cx).text,
            "Draft before creation start"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0_ab_creation_memory_return_and_personalization_roundtrip(
    cx: &TestAppContext,
) {
    let root = test_root("ui0-ab-roundtrip");
    let workspace_dir = root.join("bound-ws");
    std::fs::create_dir_all(&workspace_dir).expect("create workspace");
    seed_app_session_with_workspace(&root, &workspace_dir);

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-app-1", cx);
        });
    });
    settle_frames(&mut vcx);

    let memory = app
        .read_with(&vcx, |app, cx| {
            app.personalization.read(cx).memory_service(cx).0
        })
        .expect("shared MemoryService opened");
    fn block_future<F: std::future::Future>(future: F) -> F::Output {
        let mut pinned = std::pin::pin!(future);
        let waker = std::task::Waker::noop();
        let deadline = std::time::Instant::now()
            + flowy_core::test_wait_timeout(std::time::Duration::from_secs(6));
        loop {
            let mut poll_cx = std::task::Context::from_waker(waker);
            if let std::task::Poll::Ready(out) =
                pinned.as_mut().poll(&mut poll_cx)
            {
                return out;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "memory op timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    }
    let matter =
        block_future(memory.create_subject(flowy_memory::CreateSubjectInput {
            kind: flowy_memory::SubjectKind::Matter,
            name: "Roundtrip Matter".into(),
            contact_org: None,
        }))
        .expect("create matter");
    app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        block_future(agent.bind_session_matter(
            &memory,
            "r-app-1",
            Some(matter.id.clone()),
        ))
        .expect("bind matter");
        app.studio.update(cx, |panel, cx| {
            panel.revalidate_dialogue_memory(cx);
        });
    });
    settle_frames(&mut vcx);

    app.update(&mut vcx, |app, cx| {
        app.on_creation_event(&creation::CreationEvent::Start, cx);
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-app-1", cx);
        });
        app.section = Section::Studio;
    });
    settle_frames(&mut vcx);

    // 2. Clicking Dock Memory from Studio opens native Memory Management and
    // records exact root session & matter; return_from_memory_management restores both.
    let (memory_label, personal_label) = app.read_with(&vcx, |app, _| {
        (app.t("dock.memory"), app.t("more.personal"))
    });
    click_visible_button(&mut vcx, &memory_label);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::More);
        assert!(app.personalization.read(cx).is_memory_management_open());
        let ret = app
            .memory_return_context
            .as_ref()
            .expect("memory_return_context must be captured from Studio");
        assert_eq!(ret.root_session_id.as_deref(), Some("r-app-1"));
        assert_eq!(ret.matter_id.as_deref(), Some(matter.id.as_str()));
    });
    app.update(&mut vcx, FlowyApp::return_from_memory_management);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::Studio);
        let studio = app.studio.read(cx);
        assert_eq!(
            studio.agent.active_session_id().as_deref(),
            Some("r-app-1")
        );
        assert_eq!(
            studio.agent.session_matter_id("r-app-1").as_deref(),
            Some(matter.id.as_str())
        );
    });

    // Settings opens Personalization and exits Memory Management.
    click_visible_button(&mut vcx, &memory_label);
    assert!(app.read_with(&vcx, |app, cx| {
        app.personalization.read(cx).is_memory_management_open()
    }));
    app.update(&mut vcx, |app, cx| {
        app.activate_dialog(state::ActiveDialog::Settings, cx);
    });
    settle_frames(&mut vcx);
    click_visible_button(&mut vcx, &personal_label);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::More);
        assert!(app.memory_return_context.is_none());
        assert!(!app.personalization.read(cx).is_memory_management_open());
    });

    // 4. Switching to Creation section (via Settings rail shortcut) and back via
    // top-bar Chat preserves r-app-1 and matter binding.
    let creation_label = app.read_with(&vcx, |app, _| app.t("dock.creation"));
    let chat_label = app.read_with(&vcx, |app, _| app.t("dock.chat"));
    app.update(&mut vcx, |app, cx| {
        app.activate_dialog(state::ActiveDialog::Settings, cx);
    });
    settle_frames(&mut vcx);
    click_visible_button(&mut vcx, &creation_label);
    assert_eq!(app.read_with(&vcx, |app, _| app.section), Section::Creation);
    click_visible_button(&mut vcx, &chat_label);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::Studio);
        let studio = app.studio.read(cx);
        assert_eq!(
            studio.agent.active_session_id().as_deref(),
            Some("r-app-1")
        );
        assert_eq!(
            studio.agent.session_matter_id("r-app-1").as_deref(),
            Some(matter.id.as_str())
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
