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
        app.inspecting_work = true;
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
    open_memory_picker(&mut vcx);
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
        app.studio.update(cx, |panel, cx| {
            panel.fill_prompt("Draft kept across sign-out", cx);
        });
    });
    settle_frames(&mut vcx);

    app.update(&mut vcx, super::FlowyApp::sign_out);
    settle_frames(&mut vcx);

    // Return to Main (simulating A -> B -> A login) and confirm preview is cleared
    // while local memory.sqlite still holds the item.
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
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
        app.inspecting_work = true;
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
    open_memory_picker(&mut vcx);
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
        open_add_menu(&mut vcx);
        let expected_pick =
            app.read_with(&vcx, |a, _| a.i18n.t("memory.pick_button"));
        assert!(!expected_pick.contains("memory."));
        let found = vcx.update(|window, _| {
            !window.find_all_by_label(&expected_pick).is_empty()
        });
        press_key(&mut vcx, "escape");
        settle_frames(&mut vcx);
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

fn open_add_menu(vcx: &mut VisualTestContext) {
    assert!(vcx.debug_bounds("composer-memory-trigger").is_none());
    let add = vcx
        .debug_bounds("composer-add-trigger")
        .expect("add button");
    vcx.simulate_click(add.center(), Modifiers::none());
    settle_frames(vcx);
    assert!(vcx.debug_bounds("composer-add-menu-root").is_some());
}

fn open_memory_picker(vcx: &mut VisualTestContext) {
    open_add_menu(vcx);
    let trigger = vcx
        .debug_bounds("composer-memory-trigger")
        .expect("memory menu entry");
    vcx.simulate_mouse_move(trigger.center(), None, Modifiers::none());
    // Check the first frame too: settling first would hide a replayed entrance spring.
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("composer-add-menu").is_some());
    // The taller, bottom-aligned submenu can round its parent's position
    // by half a logical pixel. A replayed entrance spring moves it farther.
    let assert_stationary = |vcx: &mut VisualTestContext| {
        let top = vcx.debug_bounds("composer-memory-trigger").unwrap().top();
        let drift = (top - trigger.top()).abs();
        assert!(drift <= gpui::px(0.5), "parent menu moved by {drift:?}");
    };
    assert_stationary(vcx);
    settle_frames(vcx);
    assert_stationary(vcx);
    let root = vcx
        .debug_bounds("composer-add-menu-root")
        .expect("root stays visible");
    let picker = vcx
        .debug_bounds("composer-memory-picker-panel")
        .expect("hover opens memory");
    assert!(picker.left() >= root.right());
    vcx.simulate_mouse_move(
        gpui::point(root.right() + gpui::px(1.), trigger.center().y),
        None,
        Modifiers::none(),
    );
    settle_frames(vcx);
    assert!(vcx.debug_bounds("composer-memory-picker-panel").is_some());
    vcx.simulate_mouse_move(picker.center(), None, Modifiers::none());
    settle_frames(vcx);
    assert!(vcx.debug_bounds("composer-memory-picker-panel").is_some());
}

fn select_picker_item(vcx: &mut VisualTestContext, item_id: &str) {
    open_memory_picker(vcx);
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
        app.inspecting_work = true;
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
            assert_eq!(a.nav_back, vec![(Section::Library, false)]);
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
        assert_eq!(a.nav_back, vec![(Section::Library, false)]);
        assert_eq!(a.nav_forward, vec![(Section::More, false)]);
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
        assert_eq!(
            a.nav_back,
            vec![(Section::Library, false), (Section::Studio, true)]
        );
        assert_eq!(a.nav_forward, []);
    });

    // Return to Studio via normal back (memory_return_context is None).
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);

    // 3. D1: navigate_back reopens drifted session and pops only one Studio.
    app.update(&mut vcx, |app, cx| {
        app.open_memory_management_from_studio(cx);
        app.nav_back.insert(1, (Section::Studio, true));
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
        assert_eq!(
            a.nav_back,
            vec![(Section::Library, false), (Section::Studio, true)]
        );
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
        app.inspecting_work = true;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        cx.notify();
    });
    settle_frames(&mut vcx);

    // 1. With 0 candidates (only search + manage tab stops), initial Enter
    //    must not activate 「管理记忆」, while one Tab reaches it cleanly.
    open_memory_picker(&mut vcx);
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

    open_memory_picker(&mut vcx);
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
        app.inspecting_work = true;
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

fn seed_s6_router_and_works(
    root: &std::path::Path,
    file_a: &std::path::Path,
    file_b: &std::path::Path,
) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    let _ = std::fs::create_dir_all(file_a.parent().expect("file_a parent"));
    let _ = std::fs::create_dir_all(file_b.parent().expect("file_b parent"));
    std::fs::write(file_a, "# Quote Work 1").expect("write quote 1");
    std::fs::write(file_b, "# Quote Work 2").expect("write quote 2");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-s6",
            "sessions": [
                {
                    "id": "r-s6",
                    "title": "S6 主对话",
                    "titled": true,
                    "updated_at": 200,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "s6-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "青禾一期先核对报价"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "s6-a1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "已拆分两个核对工单。"}],
                            "source": {"kind": "model", "provider": "mock", "model": "mock"}
                        }
                    ]
                },
                {
                    "id": "w-s6-1",
                    "title": "报价核算 A",
                    "titled": true,
                    "updated_at": 210,
                    "role": "worker",
                    "root_session_id": "r-s6",
                    "access_mode": "read_write",
                    "status": {"kind": "completed"},
                    "messages": [
                        {
                            "id": "ws1-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "核对报价 A"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-s6-2",
                    "title": "报价核算 B",
                    "titled": true,
                    "updated_at": 220,
                    "role": "worker",
                    "root_session_id": "r-s6",
                    "access_mode": "read_write",
                    "status": {"kind": "completed"},
                    "messages": [
                        {
                            "id": "ws2-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "核对报价 B"}],
                            "source": {"kind": "user"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

#[gpui::test]
fn s6_memory_roundtrip_via_top_bar_closes_tasks_drawer_and_preserves_fold_scroll_and_draft(
    cx: &TestAppContext,
) {
    let root = test_root("s6-mem-roundtrip-top-bar");
    let file_a = root.join("ws-a").join("quote.xlsx");
    let file_b = root.join("ws-b").join("quote.xlsx");
    seed_s6_router_and_works(&root, &file_a, &file_b);
    let att_path = root.join("s6-attach.txt");
    std::fs::write(&att_path, "s6-body").unwrap();

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let memory = app
        .read_with(&vcx, |a, cx| {
            a.personalization.read(cx).memory_service(cx).0
        })
        .expect("MemoryService");

    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-s6", cx);
            let outcome = panel
                .fold_current_section(cx)
                .expect("fold section succeeds");
            assert!(matches!(
                outcome,
                flowy_agent::FoldSectionOutcome::Folded { .. }
            ));
            panel.fill_prompt("S6 折叠后草稿必须保留", cx);
            panel.attach_staged_file(
                AttachmentReference {
                    path: att_path.clone(),
                    display_name: "s6-attach.txt".into(),
                    mime: "text/plain".into(),
                    byte_len: 7,
                    staged: false,
                },
                cx,
            );
        });
        app.toggle_tasks_drawer(cx);
        assert!(app.tasks_drawer_open);
    });
    settle_frames(&mut vcx);

    // 1. Entering Memory via A2 top-bar tab closes the floating task drawer cleanly.
    app.update(&mut vcx, |app, cx| {
        app.select_navigation("memory", Section::More, cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(a.section, Section::More);
        assert!(!a.tasks_drawer_open);
        assert!(a.personalization.read(cx).is_memory_management_open());
        assert_eq!(
            a.memory_return_context
                .as_ref()
                .and_then(|c| c.root_session_id.as_deref()),
            Some("r-s6")
        );
    });

    // 2. Re-open task drawer while on Memory, then navigate_back (#755 D1):
    //    closes task drawer, deduplicates nav_back, increments query gen once,
    //    and preserves fold boundary, draft text, and attachment with 0 auto-submit.
    app.update(&mut vcx, |app, cx| {
        app.toggle_tasks_drawer(cx);
        assert!(app.tasks_drawer_open);
    });
    let gen_before = memory.current_query_generation();
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    assert_eq!(
        memory.current_query_generation(),
        gen_before + 1,
        "navigate_back must refresh personalization section exactly once"
    );
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(a.section, Section::Studio);
        assert!(!a.tasks_drawer_open);
        assert!(a.memory_return_context.is_none());
        let panel = a.studio.read(cx);
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r-s6"));
        assert_eq!(panel.agent.fold_state("r-s6").boundaries.len(), 1);
        let compiled = panel.compiled_draft_submission(cx);
        assert_eq!(compiled.text, "S6 折叠后草稿必须保留");
        assert_eq!(compiled.attachments.len(), 1);
        assert_eq!(compiled.attachments[0].display_name, "s6-attach.txt");
        assert!(!panel.agent.session_status("r-s6").is_busy());
    });

    // 3. Hostile: Memory -> Personalization clears memory_return_context so
    //    navigate_back never emits a bogus updates.source_missing.
    app.update(&mut vcx, |app, cx| {
        app.select_navigation("memory", Section::More, cx);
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

    drop(app);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn s6_drawer_go_library_and_top_bar_switch_dismiss_idle_chat_source_memory_editor_only(
    cx: &TestAppContext,
) {
    let root = test_root("s6-nav05-drawer-topbar");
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
        let raw = "S6_NAV05_CHAT_SOURCE_8801";
        VerifiedDirectUserMessage {
            session_id: sid,
            message_id: "submission-00000000000000000000000000008801"
                .to_owned(),
            raw_text: raw.to_owned(),
            sha256: sha256_bytes(raw.as_bytes()),
            service_epoch: agent.service_epoch(),
            bound_matter_id: None,
        }
    });
    settle_frames(&mut vcx);

    // (a) Drawer "Go to library" (`push_section(Library)`), (b) Top-bar Library,
    // and (c) Avatar-menu Board all dismiss an idle chat-source memory editor.
    for (label, target) in [
        ("drawer-go-library", Section::Library),
        ("top-bar-library", Section::Library),
        ("avatar-open-board", Section::Board),
    ] {
        app.update(&mut vcx, |app, cx| {
            app.apply_section(Section::Studio, cx);
            let agent = app.studio.read(cx).agent.clone();
            app.personalization.update(cx, |p, cx| {
                p.open_memory_editor_from_chat(
                    agent,
                    Some(verified.clone()),
                    cx,
                );
            });
        });
        settle_frames(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |a, _| a.active_dialog),
            ActiveDialog::MemoryEditor,
            "{label}: editor must open"
        );
        app.update(&mut vcx, |app, cx| match label {
            "drawer-go-library" => app.push_section(target, cx),
            "top-bar-library" => {
                app.select_navigation("library", Section::Library, cx);
            }
            _ => app.select_navigation("board", Section::Board, cx),
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |a, _| {
            assert_eq!(a.section, target, "{label}: navigated to {target:?}");
            assert_eq!(
                a.active_dialog,
                ActiveDialog::None,
                "{label}: idle chat-source memory editor must dismiss"
            );
        });
    }

    // Leaving Studio must NOT dismiss a non-chat-source memory editor (when
    // `chat_source` is None, e.g. opened via `open_memory_editor_from_chat(..., None)`).
    app.update(&mut vcx, |app, cx| {
        app.apply_section(Section::Studio, cx);
        let agent = app.studio.read(cx).agent.clone();
        app.personalization.update(cx, |p, cx| {
            p.open_memory_editor_from_chat(agent, None, cx);
        });
    });
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryEditor
    );
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Library, cx);
    });
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryEditor,
        "non-chat-source memory editor must not be silently dismissed on leaving Studio"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn s6_work_switch_and_memory_roundtrip_preserve_cross_work_artifact_isolation_and_missing_primary_router(
    cx: &TestAppContext,
) {
    use flowy_agent::{DeliveryCommit, PrepareArtifact, SessionOrigin};

    let root = test_root("s6-work-artifact-and-missing-root");
    let file_a = root.join("ws-a").join("quote.txt");
    let file_b = root.join("ws-b").join("quote.txt");
    seed_s6_router_and_works(&root, &file_a, &file_b);
    let file_a_str = file_a.to_string_lossy().into_owned();

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let artifact_id = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            agent.ensure_primary_router_session().as_deref(),
            Ok("r-s6")
        );
        let store = agent.artifact_store().unwrap();
        let receipt = store
            .prepare(PrepareArtifact {
                source_root: file_a.parent().unwrap().to_owned(),
                relative_path: "quote.txt".into(),
                source_relative_path: "quote.txt".into(),
                conversation_import: false,
                session_id: "w-s6-1".into(),
                submission_id: "s6-quote".into(),
                tool_call_id: "s6-task-a".into(),
                delivery_key: "quote-a".into(),
                display_name: Some("quote.txt".into()),
                origin: SessionOrigin::Home,
            })
            .unwrap();
        store
            .recover_commits(&[DeliveryCommit {
                session_id: receipt.session_id.clone(),
                submission_id: receipt.submission_id.clone(),
                artifact_ids: vec![receipt.artifact_id.clone()],
                completed_successfully: true,
                committed_at_ms: receipt.created_at_ms,
                origin: SessionOrigin::Home,
                origin_title_snapshot: "报价核算 A".into(),
                dependency: None,
            }])
            .unwrap();
        assert_eq!(
            store.read_payload(&receipt.artifact_id).unwrap(),
            b"# Quote Work 1"
        );
        app.load_library(cx);
        receipt.artifact_id
    });
    wait_until(&mut vcx, "Worker artifact loaded in library", |vcx| {
        app.read_with(vcx, |a, cx| {
            a.library
                .read(cx)
                .items()
                .iter()
                .any(|item| item.id == artifact_id)
        })
    });
    app.update(&mut vcx, |app, cx| {
        let item = app
            .library
            .read(cx)
            .items()
            .iter()
            .find(|item| item.id == artifact_id)
            .unwrap();
        assert_eq!(item.source_session_id, "w-s6-1");
        assert_eq!(
            item.availability,
            flowy_library::ArtifactAvailability::Available
        );
        assert!(!item.source_deleted && !item.source_unavailable);
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-s6", cx);
            panel.refresh_board_now(cx);
        });
    });
    // In the app the Studio snapshot is collected asynchronously. A source
    // is eligible only after the active root and Worker are both projected.
    wait_until(
        &mut vcx,
        "Worker visible in active router snapshot",
        |vcx| {
            app.read_with(vcx, |app, cx| {
                let snapshot = app.studio.read(cx).read_snapshot();
                snapshot.active_session_id.as_deref() == Some("r-s6")
                    && snapshot.sessions.iter().any(|s| {
                        s.summary.id == "r-s6"
                            && s.child_works
                                .iter()
                                .any(|w| w.work_id == "w-s6-1")
                    })
            })
        },
    );
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            assert!(panel.open_work_in_main_stage(
                "r-s6",
                "w-s6-1",
                "报价核算 A".into(),
                cx,
            ));
            assert_eq!(
                panel.host_deliverable_count(cx),
                1,
                "Work 1 must own the loaded artifact"
            );
            panel.fill_prompt("Work 1 专属草稿", cx);
            panel.open_drawer_work_file_preview(
                file_a_str.clone(),
                Some(artifact_id.clone()),
                Some("r-s6".into()),
                Some("w-s6-1".into()),
                Some("报价核算 A".into()),
                cx,
            );
            assert!(panel.is_drawer_open(cx));
        });
    });
    settle_frames(&mut vcx);

    // Roundtrip to Memory and back, then switch to sibling Work 2:
    // Work 1's quote.txt preview and Work 1's draft must not leak into Work 2.
    wait_until(&mut vcx, "Work 1 text preview painted", |v| {
        v.debug_bounds("drawer-source-scroll").is_some()
    });
    app.update(&mut vcx, |app, cx| {
        app.select_navigation("memory", Section::More, cx);
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            assert!(panel.open_work_in_main_stage(
                "r-s6",
                "w-s6-2",
                "报价核算 B".into(),
                cx,
            ));
        });
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        let panel = a.studio.read(cx);
        assert_eq!(panel.active_work_stage_ids(), Some(("r-s6", "w-s6-2")));
        assert_eq!(panel.host_deliverable_count(cx), 0);
        let compiled = panel.compiled_draft_submission(cx);
        assert!(
            compiled.text.is_empty(),
            "Work 1 draft must not leak into Work 2, got {:?}",
            compiled.text
        );
    });
    assert!(
        vcx.debug_bounds("drawer-source-scroll").is_none(),
        "Work 1 quote.txt preview must clear on switching to Work 2"
    );
    assert!(
        vcx.debug_bounds("drawer-hub-search").is_some()
            && vcx.debug_bounds("drawer-all-results").is_none(),
        "Work 2 must return to a blank tab without Work 1's collection"
    );
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            assert!(panel.open_work_in_main_stage(
                "r-s6",
                "w-s6-1",
                "报价核算 A".into(),
                cx,
            ));
        });
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(
            a.studio.read(cx).compiled_draft_submission(cx).text,
            "Work 1 专属草稿",
            "returning to Work 1 must restore its stashed draft"
        );
    });

    // Archive the sole bound primary Router while in Memory, then navigate_back:
    // must surface updates.source_missing cleanly without guessing a twin.
    app.update(&mut vcx, |app, cx| {
        app.select_navigation("memory", Section::More, cx);
        app.studio
            .read(cx)
            .agent
            .set_session_archived("r-s6", true)
            .unwrap();
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, cx| {
        assert_eq!(a.section, Section::Studio);
        let studio = a.studio.read(cx);
        assert_eq!(studio.agent.active_session_id(), None);
        assert_eq!(a.notice, Some("updates.source_missing"));
        assert_eq!(studio.notice, Some("updates.source_missing"));
    });

    drop(app);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

struct AppHttpSpyServer {
    addr: std::net::SocketAddr,
    base_url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl AppHttpSpyServer {
    fn start(reply_text: &'static str) -> Self {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };

        let listener =
            TcpListener::bind("127.0.0.1:0").expect("bind app spy server");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(AtomicBool::new(false));
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let stop_t = Arc::clone(&stop);
        let bodies_t = Arc::clone(&bodies);
        let thread = std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                if stop_t.load(Ordering::SeqCst) {
                    break;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 4096];
                let mut header_end = None;
                let mut content_len = 0_usize;
                while let Ok(n) = stream.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if header_end.is_none()
                        && let Some(pos) =
                            buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim()
                                    .eq_ignore_ascii_case("content-length")
                                && let Ok(parsed) = v.trim().parse::<usize>()
                            {
                                content_len = parsed;
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && buf.len() >= end.saturating_add(content_len)
                    {
                        break;
                    }
                }
                let body = header_end.map_or_else(
                    || String::from_utf8_lossy(&buf).into_owned(),
                    |end| {
                        let tail =
                            buf.len().min(end.saturating_add(content_len));
                        String::from_utf8_lossy(&buf[end..tail]).into_owned()
                    },
                );
                let is_oneshot_json = !body.contains("\"stream\":true");
                bodies_t.lock().unwrap().push(body);
                let (ctype, payload) = if is_oneshot_json {
                    (
                        "application/json",
                        serde_json::json!({
                            "choices": [{
                                "message": {
                                    "role": "assistant",
                                    "content": reply_text
                                }
                            }]
                        })
                        .to_string(),
                    )
                } else {
                    let evt = serde_json::json!({
                        "id": "app-spy-1",
                        "object": "chat.completion.chunk",
                        "choices": [{
                            "index": 0,
                            "delta": {
                                "role": "assistant",
                                "content": reply_text
                            },
                            "finish_reason": "stop"
                        }]
                    });
                    (
                        "text/event-stream",
                        format!("data: {evt}\n\ndata: [DONE]\n\n"),
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        Self {
            addr,
            base_url: format!("http://{addr}/v1"),
            stop,
            bodies,
            thread: Some(thread),
        }
    }

    fn llm(&self) -> flowy_agent::LlmConfig {
        flowy_agent::LlmConfig {
            api_key: Some("app-spy-key".into()),
            base_url: self.base_url.clone(),
            model: "app-spy-model".into(),
            provider: "openai".into(),
            context_window: 32_768,
            max_tokens: 256,
            supports_vision: Some(false),
        }
    }

    fn route(&self, subject: &str) -> flowy_agent::ServiceRouteDescriptor {
        flowy_agent::ServiceRouteDescriptor {
            channel: "flowy_cloud".into(),
            issuer: "https://issuer.example.com".into(),
            service: "openai".into(),
            endpoint: self.base_url.clone(),
            verified_subject: Some(subject.into()),
            billing_identity: "jwt".into(),
            credential_ref_version: None,
        }
    }

    fn request_count(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }

    fn captured_bodies(&self) -> Vec<String> {
        self.bodies.lock().unwrap().clone()
    }
}

impl Drop for AppHttpSpyServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[gpui::test]
fn t6a_01_provenance_direct_user_excerpt_and_reject_contaminated_sources(
    cx: &TestAppContext,
) {
    let root = test_root("t6a-01-provenance");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let spy = AppHttpSpyServer::start("PROVENANCE_QA_ACK");

    let memory = app
        .read_with(&vcx, |a, cx| {
            a.personalization.read(cx).memory_service(cx).0
        })
        .expect("MemoryService");
    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "T6A01 来源事项".into(),
        contact_org: None,
    }))
    .unwrap();

    let raw_direct = "T6A01_EXCERPT_CANARY_8301  仅内部试算，切勿对外报价";
    let sub_direct: u128 = 0x6a01_0001;
    let sub_internal: u128 = 0x6a01_0002;
    let (sid, sid_other) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        agent
            .apply_config_with_route(spy.llm(), Some(spy.route("uid:t6a01")))
            .expect("apply spy route");
        let s1 = agent.create_router_session().unwrap();
        let s2 = agent.create_router_session().unwrap();
        agent.bind_opus_for_test(&s1).expect("bind opus");
        agent.rename_session(&s1, "T6A01 Router").unwrap();
        block_on_memory(agent.bind_session_matter(
            &memory,
            &s1,
            Some(matter_a.id.clone()),
        ))
        .unwrap();
        app.studio.update(cx, |panel, cx| {
            panel.cloud_ready = true;
            panel.catalog.replace(vec![flowy_agent::CatalogModel {
                id: "app-spy-model".into(),
                name: "App Spy".into(),
                ..Default::default()
            }]);
            panel.open_session(&s1, cx);
        });
        let gen0 = agent.context_generation();
        agent
            .submit_router_direct_submission_if_active(
                sub_direct,
                flowy_agent::PromptSubmission {
                    text: raw_direct.to_owned(),
                    ..Default::default()
                },
                Some(sha256_bytes(raw_direct.as_bytes())),
                Some(&s1),
                gen0,
                None,
            )
            .expect("submit direct user message");
        (s1, s2)
    });
    wait_until(&mut vcx, "direct user turn settled", |v| {
        app.read_with(v, |a, cx| {
            !a.studio.read(cx).agent.session_status(&sid).is_busy()
        }) && spy.request_count() >= 1
    });

    app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        agent
            .submit_router_message(&sid, sub_internal, raw_direct)
            .expect("submit internal message");
    });
    wait_until(&mut vcx, "internal turn settled", |v| {
        app.read_with(v, |a, cx| {
            !a.studio.read(cx).agent.session_status(&sid).is_busy()
        }) && spy.request_count() >= 2
    });

    let direct_mid = format!("submission-{sub_direct:032x}");
    let internal_mid = format!("submission-{sub_internal:032x}");
    let verified = app.read_with(&vcx, |a, cx| {
        let agent = &a.studio.read(cx).agent;
        assert_eq!(
            agent.verify_direct_user_message(&sid, &internal_mid),
            None,
            "unattested internal message must be rejected"
        );
        assert_eq!(
            agent.verify_direct_user_message(&sid_other, &direct_mid),
            None,
            "cross-session message id must be rejected"
        );
        agent
            .verify_direct_user_message(&sid, &direct_mid)
            .expect("direct user message must verify")
    });
    assert_eq!(verified.raw_text, raw_direct);
    assert_eq!(
        verified.bound_matter_id.as_deref(),
        Some(matter_a.id.as_str())
    );

    let saved = block_on_memory(memory.create_item_with_excerpt(
        CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Redline,
            title: "试算红线".into(),
            body: "T6A01_SAFE_SUMMARY_BODY".into(),
        },
        Some(verified.raw_text),
    ))
    .unwrap();
    let detail = block_on_memory(memory.get_manage_item_detail(
        ManageScope::Matter {
            matter_id: matter_a.id.clone(),
        },
        saved.id.clone(),
        false,
        memory.current_query_generation(),
    ))
    .unwrap();
    match detail {
        flowy_memory::ScopedReadOutcome::Fresh { value: Some(d), .. } => {
            assert_eq!(d.source_excerpt.as_deref(), Some(raw_direct));
        }
        other => panic!("expected saved detail with excerpt, got {other:?}"),
    }

    let posts_before_qa = spy.request_count();
    let qa_outcome = app.read_with(&vcx, |a, cx| {
        let agent = a.studio.read(cx).agent.clone();
        let req = flowy_agent::IsolatedMemoryQaRequest {
            operation_id: "t6a01-isoqa".into(),
            session_id: sid.clone(),
            expected_matter_id: Some(matter_a.id.clone()),
            scope: flowy_memory::DialogueScope::MatterAndGlobal {
                matter_id: matter_a.id.clone(),
            },
            expected_service_epoch: agent.service_epoch(),
            expected_route_revision: agent.route_revision(),
            expected_destination: agent.isolated_qa_destination(),
            question: "确认试算红线".into(),
            items: vec![flowy_memory::ConfirmedMemoryRef {
                item_id: saved.id.clone(),
                expected_rev: saved.row_rev,
                expected_title: saved.title.clone(),
                expected_body: saved.body.clone(),
            }],
            timeout: Duration::from_secs(5),
        };
        agent
            .runtime_handle()
            .block_on(agent.run_isolated_memory_qa(&memory, req))
            .expect("isolated Q&A succeeds")
    });
    assert_eq!(qa_outcome.answer, "PROVENANCE_QA_ACK");
    assert_eq!(spy.request_count(), posts_before_qa + 1);
    let qa_body = spy.captured_bodies().pop().expect("qa body");
    assert!(qa_body.contains("T6A01_SAFE_SUMMARY_BODY"));
    assert!(
        !qa_body.contains("T6A01_EXCERPT_CANARY_8301"),
        "source_excerpt must NEVER leave local device in outbound HTTP"
    );

    drop(spy);
    drop(app);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[gpui::test]
fn t6b_12_app_profile_frozen_not_injected_and_preview_zero_http_requests(
    cx: &TestAppContext,
) {
    let root = test_root("t6b-12-profile-frozen-and-preview");
    let profile = crate::persona::Profile {
        nickname: "PROFILE_NICKNAME_CANARY_4401".into(),
        occupation: "PROFILE_OCCUPATION_CANARY_4402".into(),
        about: "PROFILE_ABOUT_CANARY_4403".into(),
        instructions: "PROFILE_INSTRUCTIONS_CANARY_4404".into(),
        knowledge: Vec::new(),
    };
    crate::persona::save_checked(&root, &profile).expect("save profile");

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let spy = AppHttpSpyServer::start("APP_ORDINARY_REPLY");
    let memory = app
        .read_with(&vcx, |a, cx| {
            a.personalization.read(cx).memory_service(cx).0
        })
        .expect("MemoryService");

    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "T6B12 事项".into(),
        contact_org: None,
    }))
    .unwrap();
    let mem_global = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Redline,
        title: "T6B12_MEM_GLOBAL_TITLE".into(),
        body: "T6B12_MEM_GLOBAL_SECRET_4405".into(),
    }))
    .unwrap();
    let mem_matter = block_on_memory(memory.create_item_with_excerpt(
        CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Fact,
            title: "T6B12_MEM_MATTER_TITLE".into(),
            body: "T6B12_MEM_MATTER_SECRET_4406".into(),
        },
        Some("T6B12_MEM_EXCERPT_4407".into()),
    ))
    .unwrap();

    let sid = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        agent
            .apply_config_with_route(spy.llm(), Some(spy.route("uid:t6b12")))
            .expect("apply spy route");
        let sid = agent.create_router_session().unwrap();
        agent.bind_opus_for_test(&sid).expect("bind opus");
        agent.rename_session(&sid, "T6B12 Thread").unwrap();
        block_on_memory(agent.bind_session_matter(
            &memory,
            &sid,
            Some(matter_a.id.clone()),
        ))
        .unwrap();
        app.studio.update(cx, |panel, cx| {
            panel.cloud_ready = true;
            panel.catalog.replace(vec![flowy_agent::CatalogModel {
                id: "app-spy-model".into(),
                name: "App Spy".into(),
                ..Default::default()
            }]);
            panel.open_session(&sid, cx);
        });
        cx.notify();
        sid
    });
    settle_frames(&mut vcx);

    select_picker_item(&mut vcx, &mem_global.id);
    app.update(
        &mut vcx,
        super::FlowyApp::open_memory_management_from_studio,
    );
    settle_frames(&mut vcx);
    app.update(&mut vcx, super::FlowyApp::return_from_memory_management);
    settle_frames(&mut vcx);
    assert_eq!(
        spy.request_count(),
        0,
        "App-level memory picker, preview, and management roundtrip must emit 0 model requests"
    );

    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.fill_prompt("普通消息：请列出本周三项重点", cx);
            panel.send_prompt(cx);
        });
    });
    wait_until(&mut vcx, "ordinary submit reached app spy", |v| {
        spy.request_count() >= 1
            && !app.read_with(v, |a, cx| {
                a.studio.read(cx).agent.session_status(&sid).is_busy()
            })
    });

    let bodies = spy.captured_bodies();
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].contains("普通消息：请列出本周三项重点"));
    for canary in [
        "PROFILE_NICKNAME_CANARY_4401",
        "PROFILE_OCCUPATION_CANARY_4402",
        "PROFILE_ABOUT_CANARY_4403",
        "PROFILE_INSTRUCTIONS_CANARY_4404",
        mem_global.id.as_str(),
        "T6B12_MEM_GLOBAL_TITLE",
        "T6B12_MEM_GLOBAL_SECRET_4405",
        mem_matter.id.as_str(),
        "T6B12_MEM_MATTER_TITLE",
        "T6B12_MEM_MATTER_SECRET_4406",
        "T6B12_MEM_EXCERPT_4407",
    ] {
        assert!(
            !bodies[0].contains(canary),
            "BLOCKED.md §4 / T6b violation: canary `{canary}` leaked into outbound HTTP POST"
        );
    }

    drop(spy);
    drop(app);
    let _ = flowy_core::fs::remove_dir_all(&root);
}
