use std::time::{Duration, Instant};

use flowy_memory::{
    CreateItemInput, CreateSubjectInput, ForgetItemInput, ManageScope,
    MemoryCategory, SELF_SUBJECT_ID, SubjectKind, UpdateItemInput,
};
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use gpui_kit::test::TestQueryExt as _;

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
