use std::time::{Duration, Instant};

use flowy_agent::{
    AttachmentReference, VerifiedDirectUserMessage, sha256_bytes,
};
use flowy_memory::{
    CreateItemInput, CreateSubjectInput, ForgetItemInput, ManageScope,
    MemoryCategory, SELF_SUBJECT_ID, SubjectKind, UpdateItemInput,
};
use flowy_studio::StudioPanel;
use gpui::{
    Focusable as _, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers,
    PlatformInput, TestAppContext, VisualTestContext, accesskit,
};
use gpui_kit::test::TestQueryExt as _;

use super::state::ActiveDialog;
use super::test_support::{open_sized_app, settle_frames, test_root};
use super::{Screen, Section};
use crate::i18n::Locale;
use crate::prefs::ThemeMode;

fn block_on_memory<F: std::future::Future>(future: F) -> F::Output {
    let mut pinned = std::pin::pin!(future);
    let waker = std::task::Waker::noop();
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(6));
    loop {
        let mut poll_cx = std::task::Context::from_waker(waker);
        if let std::task::Poll::Ready(output) =
            pinned.as_mut().poll(&mut poll_cx)
        {
            return output;
        }
        assert!(Instant::now() < deadline, "memory op timed out");
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn wait_until(
    vcx: &mut VisualTestContext,
    label: &str,
    mut predicate: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let timeout = flowy_core::test_wait_timeout(Duration::from_secs(6));
    let deadline = Instant::now() + timeout;
    loop {
        vcx.executor().advance_clock(Duration::from_millis(16));
        let _ = vcx.update(gpui::Window::simulate_next_frame);
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        if predicate(vcx) {
            return;
        }
        assert!(Instant::now() < deadline, "{label} timed out");
        std::thread::sleep(Duration::from_millis(4));
    }
}

#[gpui::test]
fn dm06_sign_out_clears_preview_and_preserves_draft_and_memory_db(
    cx: &TestAppContext,
) {
    let root = test_root("dm06-preview-signout");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::Studio;
        cx.notify();
    });
    settle_frames(&mut vcx);

    let (memory, open_failed) = app.read_with(&vcx, |app, cx| {
        app.personalization.read(cx).memory_service(cx)
    });
    assert!(!open_failed);
    let memory = memory.expect("shared MemoryService opened");

    let item = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Fact,
        title: "Keep in sqlite".into(),
        body: "Local fact survives sign-out".into(),
    }))
    .unwrap();

    // Open memory picker and select the global item via real trigger bounds.
    let trigger = vcx
        .debug_bounds("composer-memory-trigger")
        .expect("memory picker button rendered");
    vcx.simulate_click(trigger.center(), Modifiers::none());
    let row_selector: &'static str =
        Box::leak(format!("memory-picker-row-{}", item.id).into_boxed_str());
    wait_until(&mut vcx, "picker row visible", |vcx| {
        vcx.debug_bounds(row_selector).is_some()
    });
    let row_bounds = vcx.debug_bounds(row_selector).unwrap();
    vcx.simulate_click(row_bounds.center(), Modifiers::none());
    wait_until(&mut vcx, "preview strip visible", |vcx| {
        vcx.debug_bounds("composer-memory-preview").is_some()
    });

    // Type a plain draft, then sign out.
    app.update(&mut vcx, |app, cx| {
        app.fill_prompt("Draft kept across sign-out", cx);
    });
    settle_frames(&mut vcx);

    app.update(&mut vcx, super::FlowyApp::sign_out);
    settle_frames(&mut vcx);

    // Return to Main (simulating A -> B -> A login) and confirm preview is cleared
    // while local memory.sqlite still holds the item.
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::Studio;
        cx.notify();
    });
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("composer-memory-preview").is_none(),
        "sign-out must clear selected memory preview"
    );
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.studio.read(cx).prompt.read(cx).value().as_str(),
            "Draft kept across sign-out",
            "sign-out must preserve plain composer draft"
        );
    });
    let still_there = block_on_memory(memory.get_manage_item(
        ManageScope::SelfGlobal,
        item.id,
        false,
        memory.current_query_generation(),
    ))
    .unwrap();
    assert!(matches!(
        still_there,
        flowy_memory::ScopedReadOutcome::Fresh { value: Some(_), .. }
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn manage_memory_entry_safe_return_and_never_guesses_deleted_session_by_title(
    cx: &TestAppContext,
) {
    let root = test_root("mem-safe-return");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    let memory = app
        .read_with(&vcx, |app, cx| {
            app.personalization.read(cx).memory_service(cx).0
        })
        .expect("MemoryService");
    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "Case A".into(),
        contact_org: None,
    }))
    .unwrap();
    let item_g = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Preference,
        title: "Style rule".into(),
        body: "Use bullet points".into(),
    }))
    .unwrap();

    // Create two sessions with the EXACT same title.
    let (sid_orig, sid_twin) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::Studio;
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let s1 = agent.create_router_session().unwrap();
        let s2 = agent.create_router_session().unwrap();
        agent.rename_session(&s1, "Duplicate Title").unwrap();
        agent.rename_session(&s2, "Duplicate Title").unwrap();
        block_on_memory(agent.bind_session_matter(
            &memory,
            &s1,
            Some(matter_a.id.clone()),
        ))
        .unwrap();
        app.studio.update(cx, |panel, cx| {
            panel.open_session(&s1, cx);
            panel.fill_prompt("Original plain draft", cx);
        });
        cx.notify();
        (s1, s2)
    });
    settle_frames(&mut vcx);

    // Select a preview item, then open 「管理记忆」 from Studio.
    let trigger = vcx
        .debug_bounds("composer-memory-trigger")
        .expect("picker trigger");
    vcx.simulate_click(trigger.center(), Modifiers::none());
    let row_sel: &'static str =
        Box::leak(format!("memory-picker-row-{}", item_g.id).into_boxed_str());
    wait_until(&mut vcx, "picker row", |vcx| {
        vcx.debug_bounds(row_sel).is_some()
    });
    let row_center = vcx.debug_bounds(row_sel).unwrap().center();
    vcx.simulate_click(row_center, Modifiers::none());
    wait_until(&mut vcx, "preview visible", |vcx| {
        vcx.debug_bounds("composer-memory-preview").is_some()
    });

    app.update(
        &mut vcx,
        super::FlowyApp::open_memory_management_from_studio,
    );
    settle_frames(&mut vcx);
    assert_eq!(app.read_with(&vcx, |a, _| a.section), Section::More);

    // Edit item while on management page; session binding stays untouched.
    let updated_g = block_on_memory(memory.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: item_g.id.clone(),
        expected_rev: item_g.row_rev,
        category: MemoryCategory::Preference,
        title: "Style rule v2".into(),
        body: "Use numbered lists".into(),
    }))
    .unwrap();

    // Return -> exact session restored, plain draft preserved, stale preview dropped.
    let chip_sel: &'static str = Box::leak(
        format!("composer-memory-chip-{}", item_g.id).into_boxed_str(),
    );
    app.update(&mut vcx, super::FlowyApp::return_from_memory_management);
    wait_until(&mut vcx, "stale preview chip removed on return", |vcx| {
        vcx.debug_bounds(chip_sel).is_none()
    });
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::Studio);
        let panel = app.studio.read(cx);
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(sid_orig.as_str())
        );
        assert_eq!(
            panel.agent.session_matter_id(&sid_orig).as_deref(),
            Some(matter_a.id.as_str())
        );
        assert_eq!(
            panel.prompt.read(cx).value().as_str(),
            "Original plain draft",
            "returning from memory management must preserve plain draft"
        );
    });

    // Clean up updated item.
    block_on_memory(memory.forget_item(ForgetItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: item_g.id,
        expected_rev: updated_g.row_rev,
        include_archived: false,
    }))
    .unwrap();

    // Open 「管理记忆」 again, archive `sid_orig` while away, then click return ->
    // MUST land on session list (no active session) and NEVER guess `sid_twin`!
    app.update(
        &mut vcx,
        super::FlowyApp::open_memory_management_from_studio,
    );
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.studio
            .read(cx)
            .agent
            .set_session_archived(&sid_orig, true)
            .unwrap();
        app.dock_visible = false;
    });
    app.update(&mut vcx, super::FlowyApp::return_from_memory_management);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::Studio);
        assert!(
            app.dock_visible,
            "session list dock must be visible on fallback"
        );
        let active = app.studio.read(cx).agent.active_session_id();
        assert_ne!(
            active.as_deref(),
            Some(sid_twin.as_str()),
            "must NEVER guess a same-title twin session when original is gone"
        );
        assert_eq!(active, None);
        assert_eq!(
            app.notice,
            Some("updates.source_missing"),
            "returning to an archived/deleted session must surface an honest source_missing notice"
        );
        assert_eq!(
            app.studio.read(cx).notice,
            Some("updates.source_missing"),
            "StudioPanel.notice must also hold updates.source_missing"
        );
    });
    app.read_with(&vcx, |a, cx| {
        let p = a.studio.read(cx);
        let expected_missing = a.t("updates.source_missing");
        assert!(
            !expected_missing.contains("updates."),
            "updates.source_missing must resolve to localized copy, got {expected_missing:?}"
        );
        // `render_notice_banner` exposes native `Role::Status` + `aria_label` without
        // `gpui-kit`'s `.test_support()`, so verify `panel.notice` and banner construction.
        assert!(
            flowy_studio::render_notice_banner(p.notice, &p.i18n, a.theme)
                .is_some(),
            "Studio Home notice banner must be constructed when notice is set"
        );
    });

    // Verify Light/Dark + zh-CN/en-US toggle renders cleanly with no raw i18n keys.
    for (mode, locale) in [
        (ThemeMode::Light, Locale::ZhCn),
        (ThemeMode::Dark, Locale::En),
    ] {
        app.update(&mut vcx, |app, cx| {
            app.prefs.theme = mode;
            app.i18n.set_locale(locale);
            app.studio
                .update(cx, |p, cx| p.sync_i18n(app.i18n.clone(), cx));
            cx.notify();
        });
        settle_frames(&mut vcx);
        let expected_pick =
            app.read_with(&vcx, |a, _| a.i18n.t("memory.pick_button"));
        assert!(!expected_pick.contains("memory."));
        let found = vcx.update(|window, _| {
            !window.find_all_by_label(&expected_pick).is_empty()
        });
        assert!(
            found,
            "expected localized pick button `{expected_pick}` for {locale:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

fn press_key(vcx: &mut VisualTestContext, key: &str) {
    vcx.update(|window, cx| {
        let os = cx.platform_info().os;
        let keystroke = Keystroke::parse_with_os(key, os)
            .unwrap_or_else(|err| panic!("invalid keystroke {key}: {err}"));
        let _ = window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        let _ = window
            .dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    });
    vcx.run_until_parked();
}

fn select_picker_item(vcx: &mut VisualTestContext, item_id: &str) {
    let trigger = vcx
        .debug_bounds("composer-memory-trigger")
        .expect("memory picker trigger rendered");
    vcx.simulate_click(trigger.center(), Modifiers::none());
    let row_sel: &'static str =
        Box::leak(format!("memory-picker-row-{item_id}").into_boxed_str());
    wait_until(vcx, "picker row visible", |v| {
        v.debug_bounds(row_sel).is_some()
    });
    let row_center = vcx.debug_bounds(row_sel).unwrap().center();
    vcx.simulate_click(row_center, Modifiers::none());
    wait_until(vcx, "preview strip visible", |v| {
        v.debug_bounds("composer-memory-preview").is_some()
    });
}

#[gpui::test]
fn nav03_nav04_navigate_back_delegates_memory_return_and_dedups_history(
    cx: &TestAppContext,
) {
    let root = test_root("nav-back-memory-return");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    let memory = app
        .read_with(&vcx, |app, cx| {
            app.personalization.read(cx).memory_service(cx).0
        })
        .expect("MemoryService");
    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "Matter A".into(),
        contact_org: None,
    }))
    .unwrap();
    let matter_b = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "Matter B".into(),
        contact_org: None,
    }))
    .unwrap();
    let item_g = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Fact,
        title: "Global rule".into(),
        body: "Keep concise".into(),
    }))
    .unwrap();

    let (sid_orig, sid_twin, sid_other) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.section = Section::Library;
        app.nav_back.clear();
        app.nav_forward.clear();
        app.push_section(Section::Studio, cx);
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let s1 = agent.create_router_session().unwrap();
        let s2 = agent.create_router_session().unwrap();
        let s3 = agent.create_router_session().unwrap();
        agent.rename_session(&s1, "Twin Title").unwrap();
        agent.rename_session(&s2, "Twin Title").unwrap();
        agent.rename_session(&s3, "Other Thread").unwrap();
        block_on_memory(agent.bind_session_matter(
            &memory,
            &s1,
            Some(matter_a.id.clone()),
        ))
        .unwrap();
        app.studio.update(cx, |panel, cx| {
            panel.open_session(&s1, cx);
        });
        cx.notify();
        (s1, s2, s3)
    });
    settle_frames(&mut vcx);

    // 1. D2: repeated in-page returns pop trailing Studio and call
    //    `on_section_changed(Studio)` once (one `invalidate_queries` bump).
    for _ in 0..2 {
        app.update(
            &mut vcx,
            super::FlowyApp::open_memory_management_from_studio,
        );
        settle_frames(&mut vcx);
        let gen_before = memory.current_query_generation();
        app.update(&mut vcx, super::FlowyApp::return_from_memory_management);
        assert_eq!(
            memory.current_query_generation(),
            gen_before + 1,
            "return_from_memory_management must call on_section_changed once"
        );
        settle_frames(&mut vcx);
        app.read_with(&vcx, |a, _| {
            assert_eq!(a.section, Section::Studio);
            assert_eq!(a.nav_back, vec![Section::Library]);
        });
    }

    // 2. D1: navigate_back delegates to return_from_memory_management,
    //    clears preview on matter change, focuses composer, and preserves
    //    forward navigation back into Memory Management.
    select_picker_item(&mut vcx, &item_g.id);
    app.update(
        &mut vcx,
        super::FlowyApp::open_memory_management_from_studio,
    );
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        block_on_memory(agent.bind_session_matter(
            &memory,
            &sid_orig,
            Some(matter_b.id.clone()),
        ))
        .unwrap();
    });
    let sentinel = vcx.update(|_, cx| cx.focus_handle());
    vcx.update(|w, cx| sentinel.focus(w, cx));
    settle_frames(&mut vcx);

    let gen_back = memory.current_query_generation();
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    assert_eq!(
        memory.current_query_generation(),
        gen_back + 1,
        "navigate_back must call on_section_changed once"
    );
    app.read_with(&vcx, |a, cx| {
        assert_eq!(a.section, Section::Studio);
        assert!(a.memory_return_context.is_none());
        assert_eq!(a.nav_back, vec![Section::Library]);
        assert_eq!(a.nav_forward, vec![Section::More]);
        assert!(a.personalization.read(cx).is_memory_management_open());
    });
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("composer-memory-preview").is_none(),
        "navigate_back must clear preview when bound matter changed"
    );
    let prompt_focused = vcx.update(|window, cx| {
        app.read(cx)
            .studio
            .read(cx)
            .prompt
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    });
    assert!(prompt_focused, "navigate_back must restore composer focus");

    app.update(&mut vcx, super::FlowyApp::navigate_forward);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(a.section, Section::More);
        assert!(a.personalization.read(cx).is_memory_management_open());
        assert_eq!(a.nav_back, vec![Section::Library, Section::Studio]);
        assert_eq!(a.nav_forward, []);
    });

    // Return to Studio via normal back (memory_return_context is None).
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);

    // 3. D1: navigate_back reopens drifted session and pops only one Studio.
    app.update(&mut vcx, |app, cx| {
        app.open_memory_management_from_studio(cx);
        app.nav_back.insert(1, Section::Studio);
        app.studio.update(cx, |panel, cx| {
            panel.open_session(&sid_other, cx);
        });
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(
            a.studio.read(cx).agent.active_session_id().as_deref(),
            Some(sid_orig.as_str()),
            "navigate_back must reopen original root session"
        );
        assert_eq!(a.nav_back, vec![Section::Library, Section::Studio]);
    });

    // 4. D1: navigate_back surfaces updates.source_missing when archived,
    //    and never guesses a same-title twin session.
    app.update(
        &mut vcx,
        super::FlowyApp::open_memory_management_from_studio,
    );
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.studio
            .read(cx)
            .agent
            .set_session_archived(&sid_orig, true)
            .unwrap();
        app.dock_visible = false;
    });
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(a.section, Section::Studio);
        assert!(a.dock_visible);
        let active = a.studio.read(cx).agent.active_session_id();
        assert_ne!(active.as_deref(), Some(sid_twin.as_str()));
        assert_eq!(active, None);
        assert_eq!(a.notice, Some("updates.source_missing"));
        assert_eq!(a.studio.read(cx).notice, Some("updates.source_missing"));
    });

    // 5. Hostile: leaving Personalization without return context uses normal
    //    back without setting source_missing.
    app.update(&mut vcx, |app, cx| {
        app.notice = None;
        app.select_navigation("personalization", Section::More, cx);
        assert!(app.memory_return_context.is_none());
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, _| {
        assert_eq!(a.section, Section::Studio);
        assert_eq!(a.notice, None);
    });

    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn nav04_memory_picker_initial_focus_on_search_and_manage_stays_tabbable(
    cx: &TestAppContext,
) {
    let root = test_root("nav04-picker-focus");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        cx.notify();
    });
    settle_frames(&mut vcx);

    // 1. With 0 candidates (only search + manage tab stops), initial Enter
    //    must not activate 「管理记忆」, while one Tab reaches it cleanly.
    let trigger = vcx
        .debug_bounds("composer-memory-trigger")
        .expect("picker trigger");
    vcx.simulate_click(trigger.center(), Modifiers::none());
    wait_until(&mut vcx, "picker panel opened", |v| {
        v.debug_bounds("composer-memory-picker-panel").is_some()
    });
    settle_frames(&mut vcx);

    press_key(&mut vcx, "enter");
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.section),
        Section::Studio,
        "initial Enter in MemoryPicker must not jump to Memory Management"
    );
    assert!(vcx.debug_bounds("composer-memory-picker-panel").is_some());

    vcx.simulate_keystrokes("tab");
    settle_frames(&mut vcx);
    press_key(&mut vcx, "enter");
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(
            a.section,
            Section::More,
            "Tab then Enter must still reach and activate manage entry"
        );
        assert!(a.personalization.read(cx).is_memory_management_open());
    });

    // 2. Return to Studio, seed two items, verify typing goes straight into
    //    the search field and filters rows, and mouse/UIA click still works.
    app.update(&mut vcx, super::FlowyApp::return_from_memory_management);
    settle_frames(&mut vcx);
    assert_eq!(app.read_with(&vcx, |a, _| a.section), Section::Studio);
    let memory = app
        .read_with(&vcx, |a, cx| {
            a.personalization.read(cx).memory_service(cx).0
        })
        .expect("MemoryService");
    let alpha = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Fact,
        title: "alpha-item".into(),
        body: "first candidate".into(),
    }))
    .unwrap();
    let beta = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Fact,
        title: "beta-item".into(),
        body: "second candidate".into(),
    }))
    .unwrap();
    let row_alpha: &'static str =
        Box::leak(format!("memory-picker-row-{}", alpha.id).into_boxed_str());
    let row_beta: &'static str =
        Box::leak(format!("memory-picker-row-{}", beta.id).into_boxed_str());

    let trigger = vcx
        .debug_bounds("composer-memory-trigger")
        .expect("picker trigger");
    vcx.simulate_click(trigger.center(), Modifiers::none());
    wait_until(&mut vcx, "both picker rows visible", |v| {
        v.debug_bounds(row_alpha).is_some()
            && v.debug_bounds(row_beta).is_some()
    });
    settle_frames(&mut vcx);

    vcx.simulate_keystrokes("b e t a");
    wait_until(&mut vcx, "search filtered to beta", |v| {
        v.debug_bounds(row_alpha).is_none()
            && v.debug_bounds(row_beta).is_some()
    });

    let manage_label =
        app.read_with(&vcx, |a, _| a.i18n.t("memory.manage_entry"));
    let manage_bounds = vcx.update(|window, _| {
        let buttons: Vec<_> = window
            .find_all_by_label(&manage_label)
            .into_iter()
            .filter(|n| {
                n.visible() && n.role() == Some(accesskit::Role::Button)
            })
            .collect();
        assert_eq!(buttons.len(), 1, "manage entry must remain UIA-accessible");
        buttons[0].bounds()
    });
    vcx.simulate_click(manage_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(a.section, Section::More);
        assert!(a.personalization.read(cx).is_memory_management_open());
    });

    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn nav02_roundtrip_preserves_attachments_drops_stale_preview_zero_submit(
    cx: &TestAppContext,
) {
    let root = test_root("nav02-attachments");
    let att_path = root.join("nav02-brief.txt");
    std::fs::write(&att_path, "nav02 body").unwrap();
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    let memory = app
        .read_with(&vcx, |a, cx| {
            a.personalization.read(cx).memory_service(cx).0
        })
        .expect("MemoryService");
    let item_g = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Preference,
        title: "Brief rule".into(),
        body: "v1".into(),
    }))
    .unwrap();

    let (sid_1, sid_2) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let s1 = agent.create_router_session().unwrap();
        let s2 = agent.create_router_session().unwrap();
        app.studio.update(cx, |panel, cx| {
            panel.open_session(&s1, cx);
            panel.fill_prompt("NAV02 draft with file", cx);
            panel.attach_staged_file(
                AttachmentReference {
                    path: att_path.clone(),
                    display_name: "nav02-brief.txt".into(),
                    mime: "text/plain".into(),
                    byte_len: 10,
                    staged: false,
                },
                cx,
            );
        });
        cx.notify();
        (s1, s2)
    });
    settle_frames(&mut vcx);

    select_picker_item(&mut vcx, &item_g.id);
    app.update(
        &mut vcx,
        super::FlowyApp::open_memory_management_from_studio,
    );
    settle_frames(&mut vcx);

    block_on_memory(memory.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: item_g.id.clone(),
        expected_rev: item_g.row_rev,
        category: MemoryCategory::Preference,
        title: "Brief rule v2".into(),
        body: "v2".into(),
    }))
    .unwrap();

    let chip_sel: &'static str = Box::leak(
        format!("composer-memory-chip-{}", item_g.id).into_boxed_str(),
    );
    app.update(&mut vcx, super::FlowyApp::return_from_memory_management);
    wait_until(&mut vcx, "stale chip dropped", |v| {
        v.debug_bounds(chip_sel).is_none()
    });
    let assert_draft = |vcx: &VisualTestContext, label: &str| {
        app.read_with(vcx, |a, cx| {
            let panel = a.studio.read(cx);
            assert_eq!(
                panel.agent.active_session_id().as_deref(),
                Some(sid_1.as_str()),
                "{label}: active session"
            );
            let compiled = panel.compiled_draft_submission(cx);
            assert_eq!(
                compiled.text, "NAV02 draft with file",
                "{label}: draft text"
            );
            assert_eq!(compiled.attachments.len(), 1, "{label}: attachments");
            assert_eq!(compiled.attachments[0].display_name, "nav02-brief.txt");
            assert_eq!(compiled.attachments[0].byte_len, 10);
            assert!(!panel.agent.has_messages(), "{label}: zero auto-submit");
            assert!(
                !panel.agent.session_status(&sid_1).is_busy(),
                "{label}: idle after return"
            );
        });
    };
    assert_draft(&vcx, "same-session return");

    // Drifted-session return restores the same session's text & attachment.
    app.update(&mut vcx, |app, cx| {
        app.open_memory_management_from_studio(cx);
        app.studio.update(cx, |panel, cx| {
            panel.open_session(&sid_2, cx);
        });
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, super::FlowyApp::return_from_memory_management);
    settle_frames(&mut vcx);
    assert_draft(&vcx, "drifted-session return");

    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn nav05_studio_to_board_dismisses_idle_chat_source_editor(
    cx: &TestAppContext,
) {
    let root = test_root("nav05-studio-board");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let verified = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.apply_section(Section::Studio, cx);
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let sid = agent.create_router_session().unwrap();
        let raw = "NAV05_BOARD_UNSAVED_9001";
        let sub_id: u128 = 0x9001_0001;
        let verified = VerifiedDirectUserMessage {
            session_id: sid,
            message_id: format!("submission-{sub_id:032x}"),
            raw_text: raw.to_owned(),
            sha256: sha256_bytes(raw.as_bytes()),
            service_epoch: agent.service_epoch(),
            bound_matter_id: None,
        };
        app.personalization.update(cx, |p, cx| {
            p.open_memory_editor_from_chat(agent, Some(verified.clone()), cx);
        });
        verified
    });
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryEditor
    );

    // Observer-driven Studio -> Board transition clears idle chat_source modal.
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, StudioPanel::open_board);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, _| {
        assert_eq!(a.section, Section::Board);
        assert_eq!(a.active_dialog, ActiveDialog::None);
    });
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, _| {
        assert_eq!(a.section, Section::Studio);
        assert_eq!(a.active_dialog, ActiveDialog::None);
    });

    // Synchronous sync_section_from_studio must not queue a stale CloseDialog.
    app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        app.personalization.update(cx, |p, cx| {
            p.open_memory_editor_from_chat(agent, Some(verified), cx);
        });
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, StudioPanel::open_board);
        assert!(app.sync_section_from_studio(cx));
        assert_eq!(app.section, Section::Board);
        assert_eq!(app.active_dialog, ActiveDialog::None);
        app.active_dialog = ActiveDialog::Import;
    });
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::Import
    );

    let _ = std::fs::remove_dir_all(&root);
}
