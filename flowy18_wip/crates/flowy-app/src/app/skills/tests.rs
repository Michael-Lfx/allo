//! Unit and headless GPUI tests for skill shelf loading, modals, and saved collections.

use super::controller::{
    InstallPhase, InstallUi, MySkillsTab, ShelfCard, SkillsController,
    installed_skill_chips,
};
use super::detail_views::SKILLS;
use super::loader::{
    FollowProbe, ShelfKind, follow_ready, merge_shelf, shelf_kind,
};
use super::shelf_modal::{
    LAST_SHELF_MODAL_TITLE, format_count, format_unix_date, shelf_page_url,
};

fn card(owner: &str, slug: &str, official: bool) -> ShelfCard {
    ShelfCard {
        owner: owner.to_owned(),
        slug: slug.to_owned(),
        version: "1.0.0".to_owned(),
        title: slug.to_owned(),
        summary: String::new(),
        categories: Vec::new(),
        official,
        downloads: None,
        installs: None,
        updated_at_ms: None,
    }
}

#[test]
fn shelf_hides_bundled_skills_and_keeps_other_owners() {
    let merged = merge_shelf(
        vec![card("flowy", "excel", true), card("alice", "excel", false)],
        vec![card("flowy", "pdf", false), card("alice", "excel", false)],
    );
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].owner, "alice");
}

#[test]
fn query_selects_search_even_when_a_category_is_set() {
    assert_eq!(shelf_kind("  ", None), ShelfKind::Trending);
    assert_eq!(shelf_kind("", Some("")), ShelfKind::Trending);
    assert_eq!(shelf_kind("", Some("tools")), ShelfKind::Category("tools"));
    assert_eq!(shelf_kind("pdf", Some("tools")), ShelfKind::Search);
}

#[test]
fn counts_and_dates_format_for_the_detail_meta() {
    assert_eq!(format_count(693), "693");
    assert_eq!(format_count(1_327), "1.3k");
    assert_eq!(format_count(25_400), "25.4k");
    assert_eq!(format_count(495_021), "495k");
    assert_eq!(format_count(1_500_000), "1.5m");
    assert_eq!(
        format_unix_date(1_767_632_598_365).as_deref(),
        Some("2026-01-05")
    );
    assert_eq!(format_unix_date(-1), None);
}

#[test]
fn community_cards_link_to_the_public_page() {
    let mut card = card("clawcall-dev", "clawcall-dev", false);
    assert_eq!(
        shelf_page_url(&card).as_deref(),
        Some("https://clawhub.ai/clawcall-dev/skills/clawcall-dev")
    );
    card.official = true;
    assert_eq!(shelf_page_url(&card), None);
}

fn probe(max_offset: f32, offset_y: f32, auto_pages: u8) -> FollowProbe {
    FollowProbe {
        cards: 24,
        cap: 120,
        viewport_height: 640.,
        max_offset,
        offset_y,
        auto_pages,
    }
}

#[test]
fn follow_waits_for_layout_and_then_the_bottom() {
    let mut hidden = probe(0., 0., 0);
    hidden.viewport_height = 0.;
    assert!(!follow_ready(&hidden));
    let mut empty = probe(0., 0., 0);
    empty.cards = 0;
    assert!(!follow_ready(&empty));
    assert!(follow_ready(&probe(0., 0., 0)));
    assert!(!follow_ready(&probe(0., 0., 2)));
    assert!(!follow_ready(&probe(800., 0., 0)));
    assert!(follow_ready(&probe(800., -500., 2)));
    let mut capped = probe(800., -500., 0);
    capped.cards = capped.cap;
    assert!(!follow_ready(&capped));
}

#[test]
fn installed_skill_chips_only_include_real_installed_skills_with_canonical_ids()
{
    assert_eq!(installed_skill_chips(&[]), Vec::new());

    let official = flowy_skills::InstalledSkill {
        id: flowy_skills::SkillId {
            owner_handle: "flowy".into(),
            slug: "xlsx-summary".into(),
            version: "1.0.0".into(),
        },
        name: "Excel Summary".into(),
        description: "Summarize spreadsheets cleanly.".into(),
        argument_hint: Some("<sheet.xlsx>".into()),
        user_invocable: true,
        disable_model_invocation: false,
        root: std::path::PathBuf::from("."),
        skill_path: std::path::PathBuf::from("SKILL.md"),
        content: String::new(),
        auto_invoke: true,
        scripts_enabled: false,
        origin: flowy_skills::InstallOrigin::Official,
        latest_version: None,
    };
    let community = flowy_skills::InstalledSkill {
        id: flowy_skills::SkillId {
            owner_handle: "alice".into(),
            slug: "notes-digest".into(),
            version: "0.2.0".into(),
        },
        name: String::new(),
        description: "Digest notes".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: std::path::PathBuf::from("."),
        skill_path: std::path::PathBuf::from("SKILL.md"),
        content: String::new(),
        auto_invoke: true,
        scripts_enabled: false,
        origin: flowy_skills::InstallOrigin::Community,
        latest_version: None,
    };
    let internal_only = flowy_skills::InstalledSkill {
        id: flowy_skills::SkillId {
            owner_handle: "flowy".into(),
            slug: "internal-helper".into(),
            version: "1.0.0".into(),
        },
        name: "Internal Helper".into(),
        description: "Hidden from user menus.".into(),
        argument_hint: Some("<ignored>".into()),
        user_invocable: false,
        disable_model_invocation: false,
        root: std::path::PathBuf::from("."),
        skill_path: std::path::PathBuf::from("SKILL.md"),
        content: String::new(),
        auto_invoke: true,
        scripts_enabled: false,
        origin: flowy_skills::InstallOrigin::Official,
        latest_version: None,
    };

    assert_eq!(
        installed_skill_chips(std::slice::from_ref(&official)),
        Vec::<flowy_studio::SkillChip>::new()
    );
    let chips = installed_skill_chips(&[
        flowy_skills::InstalledSkill {
            origin: flowy_skills::InstallOrigin::Local,
            ..official
        },
        internal_only,
        community.clone(),
        community,
    ]);
    assert_eq!(chips.len(), 2);
    assert_eq!(chips[0].id, "flowy/xlsx-summary");
    assert_eq!(chips[0].title, "Excel Summary");
    assert_eq!(chips[0].argument_hint.as_deref(), Some("<sheet.xlsx>"));
    assert!(!chips[0].official);
    assert_eq!(chips[1].id, "alice/notes-digest");
    assert_eq!(chips[1].title, "notes-digest");
    assert_eq!(chips[1].argument_hint, None);
    assert!(!chips[1].official);
}

#[gpui::test]
fn skill_modals_center_with_24px_inset(cx: &mut gpui::TestAppContext) {
    use crate::app::{
        FlowyApp, Screen,
        state::ActiveDialog,
        test_support::{assert_selector_centered, settle_frames, test_root},
    };
    use crate::session::SessionStore;
    use flowy_ui::ModalSize;

    let root = test_root("skills-modal");
    let (app, vcx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    vcx.run_until_parked();

    let skill_id = SKILLS[0].id;
    let installed = flowy_skills::InstalledSkill {
        id: flowy_skills::SkillId {
            owner_handle: "flowy".into(),
            slug: "xlsx-summary".into(),
            version: "1.0.0".into(),
        },
        name: "Excel Summary".into(),
        description: "Summarize spreadsheets cleanly.".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: std::path::PathBuf::from("."),
        skill_path: std::path::PathBuf::from("SKILL.md"),
        content: String::new(),
        auto_invoke: true,
        scripts_enabled: false,
        origin: flowy_skills::InstallOrigin::Official,
        latest_version: None,
    };
    let confirm_id = installed.id.clone();

    LAST_SHELF_MODAL_TITLE.with(|slot| *slot.borrow_mut() = None);
    let close_label = vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            let mut shelf = card("flowy", "excel", true);
            shelf.title = "Excel Automation Shelf".into();
            app.skills.update(cx, |s, _| s.opened = Some(shelf));
            app.active_dialog = ActiveDialog::RemoteSkill;
            cx.notify();
            app.t("ui.close")
        })
    });
    settle_frames(vcx);
    let shelf_panel = assert_selector_centered(
        vcx,
        "skill-shelf-dialog",
        ModalSize::Medium.max_width(),
    );
    // Verify `ModalShell::title(...)` received the visible skill title
    // during render and the 56px modal header rendered with its close action.
    let rendered_title =
        LAST_SHELF_MODAL_TITLE.with(|slot| slot.borrow().clone());
    assert_eq!(
        rendered_title.as_deref(),
        Some("Excel Automation Shelf"),
        "skill-shelf-dialog must set ModalShell::title for visible header title"
    );
    vcx.update(|window, _| {
        use gpui_kit::test::TestQueryExt as _;
        let close_bounds = window
            .find_all_by_label(&close_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("skill-shelf header close button visible")
            .bounds();
        assert!(
            close_bounds.top() >= shelf_panel.top()
                && close_bounds.bottom()
                    <= shelf_panel.top() + gpui::px(56.)
                && close_bounds.right() <= shelf_panel.right(),
            "close button {close_bounds:?} must sit inside modal header of {shelf_panel:?}"
        );
    });

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.active_dialog = ActiveDialog::Skill(skill_id);
            cx.notify();
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "skill-dialog",
        ModalSize::Medium.max_width(),
    );

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.active_dialog = ActiveDialog::Skill("create");
            cx.notify();
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "skill-stub-dialog",
        ModalSize::Compact.max_width(),
    );

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.active_dialog = ActiveDialog::SkillUnlock(skill_id);
            cx.notify();
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "skill-unlock-card",
        ModalSize::Compact.max_width(),
    );

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.active_dialog = ActiveDialog::SkillDocs(skill_id);
            cx.notify();
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "skill-docs-card",
        ModalSize::Compact.max_width(),
    );

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.skills.update(cx, |s, _| {
                s.installed.push(installed);
                s.script_confirm = Some(confirm_id);
            });
            app.active_dialog = ActiveDialog::SkillScriptConfirm;
            cx.notify();
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "skill-script-confirm",
        ModalSize::Compact.max_width(),
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn my_saved_cards_keep_actions_in_full_width_footer_without_clipping_in_3_col_grid(
    cx: &gpui::TestAppContext,
) {
    use crate::app::{
        Screen, Section,
        test_support::{open_sized_app, settle_frames, test_root},
    };
    use gpui::px;
    use gpui_kit::test::TestQueryExt as _;

    let root = test_root("my-saved-grid");
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    let (install_label, remove_label) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.section = Section::MySkills;
        app.skills.update(cx, |s, _| {
            s.mine_tab = MySkillsTab::Saved;
            s.jobs.install = Some(InstallUi {
                key: "community/very-long-skill-name-alpha".into(),
                phase: InstallPhase::Failed("network".into()),
            });
        });
        app.prefs.skills = vec![
            "flowy/excel".into(),
            "community/very-long-skill-name-alpha".into(),
            "community/second-saved-skill-beta".into(),
            "community/third-saved-skill-gamma".into(),
        ];
        cx.notify();
        (app.t("skills.install"), app.t("skills.remove_saved"))
    });
    settle_frames(&mut vcx);

    for key in [
        "community/very-long-skill-name-alpha",
        "community/second-saved-skill-beta",
        "community/third-saved-skill-gamma",
    ] {
        let card_sel: &'static str =
            Box::leak(format!("my-saved-card-{key}").into_boxed_str());
        let actions_sel: &'static str =
            Box::leak(format!("my-saved-actions-{key}").into_boxed_str());
        let card = vcx
            .debug_bounds(card_sel)
            .unwrap_or_else(|| panic!("missing {card_sel}"));
        let footer = vcx
            .debug_bounds(actions_sel)
            .unwrap_or_else(|| panic!("missing {actions_sel}"));
        // Footer occupies full inner card width below the header row.
        assert!(
            footer.top() > card.top() + px(36.),
            "{key}: actions footer {footer:?} must sit below header row in {card:?}"
        );
        assert!(
            footer.left() >= card.left()
                && footer.right() <= card.right() + px(0.5)
                && footer.bottom() <= card.bottom() + px(0.5),
            "{key}: footer {footer:?} must stay inside card {card:?}"
        );
        assert!(
            footer.size.width >= card.size.width - px(32.),
            "{key}: footer {footer:?} should span full inner card width of {card:?}"
        );
    }

    vcx.update(|window, _| {
        let installs = window.find_all_by_label(&install_label);
        let removes = window.find_all_by_label(&remove_label);
        assert_eq!(
            installs.len(),
            3,
            "all 3 saved cards render install button"
        );
        assert_eq!(removes.len(), 3, "all 3 saved cards render remove button");
        for snap in installs.into_iter().chain(removes) {
            assert!(snap.visible(), "action button must remain visible");
            assert!(snap.bounds().size.width > px(20.));
        }
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn watch_skill_shelf_recovers_from_worker_panic_and_spawn_failure(
    cx: &gpui::TestAppContext,
) {
    use crate::app::runtime::background_worker;
    use crate::app::test_support::{open_sized_app, test_root};
    use std::time::Duration;

    let root = test_root("skills-shelf-worker-hardening");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    // 1. Worker panic resets loading and marks shelf unavailable.
    app.update(&mut vcx, |app, cx| {
        app.skills.update(cx, |s, cx| {
            s.watch_skill_shelf(cx, false, false, |_notes| {
                panic!("simulated shelf panic");
            });
            assert!(s.shelf.loading);
        });
    });
    crate::app::test_support::wait_for_background_worker(
        &vcx,
        Duration::from_secs(5),
        "skill shelf worker panic",
        || app.read_with(&vcx, |app, cx| !app.skills.read(cx).shelf.loading),
    );
    app.read_with(&vcx, |app, cx| {
        let s = app.skills.read(cx);
        assert!(!s.shelf.loading);
        assert!(s.shelf.unavailable);
    });

    // 2. OS thread spawn failure resolves synchronously with no dangling task.
    app.update(&mut vcx, |app, cx| {
        let _guard = background_worker::fail_next_thread_spawn();
        app.skills.update(cx, |s, cx| {
            s.watch_skill_shelf(cx, false, false, |_notes| {});
        });
    });
    app.read_with(&vcx, |app, cx| {
        let s = app.skills.read(cx);
        assert!(!s.shelf.loading);
        assert!(s.shelf.unavailable);
        assert!(s.shelf.task.is_none());
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn non_user_invocable_installed_skill_disables_try_out_in_shelf_and_detail_dialogs(
    cx: &gpui::TestAppContext,
) {
    use crate::app::{
        Screen, Section,
        state::ActiveDialog,
        test_support::{open_sized_app, settle_frames, test_root},
    };
    use gpui_kit::test::TestQueryExt as _;

    let root = test_root("skills-non-user-invocable-dialogs");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(5));
    while std::time::Instant::now() < deadline {
        vcx.run_until_parked();
        let ready = app.read_with(&vcx, |app, cx| {
            !app.studio.read(cx).agent.is_initializing()
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    settle_frames(&mut vcx);

    let hidden_excel = flowy_skills::InstalledSkill {
        id: flowy_skills::SkillId {
            owner_handle: "flowy".into(),
            slug: "excel".into(),
            version: "1.0.0".into(),
        },
        name: "Excel".into(),
        description: "Internal automation skill.".into(),
        argument_hint: None,
        user_invocable: false,
        disable_model_invocation: false,
        root: std::path::PathBuf::from("."),
        skill_path: std::path::PathBuf::from("SKILL.md"),
        content: String::new(),
        auto_invoke: true,
        scripts_enabled: false,
        origin: flowy_skills::InstallOrigin::Official,
        latest_version: Some("1.0.0".into()),
    };

    let (installed_label, try_label) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.section = Section::Skills;
        app.studio.update(cx, |panel, cx| {
            panel.set_skill_catalog(vec![hidden_excel.clone()], cx);
        });
        app.skills.update(cx, |s, _| {
            s.installed = vec![hidden_excel.clone()];
            s.opened = Some(card("flowy", "excel", true));
        });
        app.active_dialog = ActiveDialog::RemoteSkill;
        cx.notify();
        (app.t("skills.library_installed"), app.t("skills.try_out"))
    });
    settle_frames(&mut vcx);

    vcx.update(|window, _| {
        assert!(
            window
                .find_all_by_label(&installed_label)
                .into_iter()
                .any(|snap| snap.visible()),
            "RemoteSkill modal must render Installed label instead of Try out for non-user-invocable skill"
        );
        assert!(
            !window
                .find_all_by_label(&try_label)
                .into_iter()
                .any(|snap| snap.visible()),
            "RemoteSkill modal must not render Try out for non-user-invocable skill"
        );
    });

    app.update(&mut vcx, |app, cx| {
        app.active_dialog = ActiveDialog::Skill("excel");
        cx.notify();
    });
    settle_frames(&mut vcx);

    vcx.update(|window, _| {
        assert!(
            window
                .find_all_by_label(&installed_label)
                .into_iter()
                .any(|snap| snap.visible()),
            "Skill detail modal must render Installed label instead of Try out for non-user-invocable skill"
        );
        assert!(
            !window
                .find_all_by_label(&try_label)
                .into_iter()
                .any(|snap| snap.visible()),
            "Skill detail modal must not render Try out for non-user-invocable skill"
        );
    });

    // Fail-closed: direct try_installed_skill call keeps dialog/section unchanged.
    app.update(&mut vcx, |app, cx| {
        assert!(!app.skills.update(cx, |_, cx| {
            SkillsController::try_installed_skill(&hidden_excel, cx)
        }));
        assert_eq!(app.section, Section::Skills);
        assert_eq!(app.active_dialog, ActiveDialog::Skill("excel"));
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn install_shelf_skill_recovers_from_os_thread_spawn_failure(
    cx: &gpui::TestAppContext,
) {
    use crate::app::runtime::background_worker;
    use crate::app::test_support::{open_sized_app, test_root};

    let root = test_root("skills-install-spawn-fail");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    app.update(&mut vcx, |app, cx| {
        let _guard = background_worker::fail_next_thread_spawn();
        app.skills.update(cx, |s, cx| {
            s.install_shelf_skill(
                "acme",
                "demo-skill",
                "1.0.0",
                "acme/demo-skill@1.0.0",
                cx,
            );
        });
    });
    app.read_with(&vcx, |app, cx| {
        let s = app.skills.read(cx);
        assert!(s.jobs.install_task.is_none());
        assert!(matches!(
            s.jobs.install.as_ref().map(|u| &u.phase),
            Some(InstallPhase::Failed(msg)) if msg.contains("spawn failed")
        ));
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn sync_studio_skills_event_updates_agent_catalog_and_composer_chips(
    cx: &gpui::TestAppContext,
) {
    use super::controller::SkillsEvent;
    use crate::app::test_support::{open_sized_app, settle_frames, test_root};

    let root = test_root("skills-sync-catalog");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(5));
    while std::time::Instant::now() < deadline {
        vcx.run_until_parked();
        if app.read_with(&vcx, |app, cx| {
            !app.studio.read(cx).agent.is_initializing()
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let custom = flowy_skills::InstalledSkill {
        id: flowy_skills::SkillId {
            owner_handle: "acme".into(),
            slug: "release-notes".into(),
            version: "1.2.0".into(),
        },
        name: "Release Notes".into(),
        description: "Generate release notes.".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: root.clone(),
        skill_path: root.join("SKILL.md"),
        content: String::new(),
        auto_invoke: true,
        scripts_enabled: false,
        origin: flowy_skills::InstallOrigin::Community,
        latest_version: None,
    };

    app.update(&mut vcx, |app, cx| {
        app.skills
            .update(cx, |s, _| s.installed.push(custom.clone()));
        app.on_skills_event(&SkillsEvent::SyncStudioSkills, cx);
    });
    settle_frames(&mut vcx);

    app.read_with(&vcx, |app, cx| {
        let studio_catalog = app.studio.read(cx).skill_catalog();
        assert!(
            studio_catalog.iter().any(|s| s.id == custom.id),
            "SkillsEvent::SyncStudioSkills must push updated catalog into StudioPanel/AgentHandle"
        );
        assert!(
            app.skills
                .read(cx)
                .installed()
                .iter()
                .any(|s| s.id == custom.id),
            "deferred StudioEvent::SkillsChanged must not overwrite SkillsController back to stale catalog"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
