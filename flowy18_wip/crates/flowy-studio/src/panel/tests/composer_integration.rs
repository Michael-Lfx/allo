//! `StudioPanel` <-> `ComposerView` integration regression tests preserved from
//! `composer/tests.rs` when `flowy-composer` was extracted into its own crate.

use std::cell::RefCell;
use std::rc::Rc;

use flowy_agent::Model;
use flowy_composer::context_chips::ContextChipKind;
use flowy_composer::quote::{ActiveQuote, QuoteRole, compose_quoted_prompt};
use flowy_composer::{
    ComposerDraftSnapshot, ComposerDraftStore, ComposerSurfaceMode,
    ComposerTokenCatalog, ComposerTokenMetadata, DraftAttachmentRecord,
    HOME_DRAFT_KEY, SubmitCommitDisposition,
};
use flowy_ui as theme;
use gpui::{AppContext as _, Role};
use gpui_kit::test::TestQueryExt as _;

fn fake_t(key: &str) -> String {
    format!("<{key}>")
}

#[test]
fn error_status_translates_keys_and_masks_raw_messages() {
    assert_eq!(
        crate::panel::pump::status_error_label("chat.status_error", &fake_t),
        "<chat.status_error>"
    );
    assert_eq!(
        crate::panel::pump::status_error_label("notice.agent_failed", &fake_t),
        "<notice.agent_failed>"
    );
    assert_eq!(
        crate::panel::pump::status_error_label(
            "model reported an error",
            &fake_t
        ),
        "<chat.status_error>"
    );
}

#[gpui::test]
fn composer_icon_popovers_anchor_6px_above_triggers_without_floating_above_card(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root =
        crate::test_support::temp_test_dir("flowy-composer-anchor");

    let (panel, vcx) = cx.add_window_view({
        let store_root = store_root.clone();
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let config = crate::StudioConfig {
                drawer_width: 340.0,
                ..crate::test_support::test_studio_config(store_root)
            };
            let mut panel = crate::StudioPanel::new(config, ui, window, cx);
            panel.cloud_ready = true;
            panel.set_tiers(
                vec![
                    crate::TierView {
                        tier: Model::Lite,
                        pro_badge: false,
                        locked: false,
                        unavailable: false,
                        selected: true,
                    },
                    crate::TierView {
                        tier: Model::Standard,
                        pro_badge: false,
                        locked: false,
                        unavailable: false,
                        selected: false,
                    },
                ],
                cx,
            );
            panel
        }
    });

    // First draw measures trigger anchor bounds.
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let cases = [
        (
            crate::panel::ActivePopover::AddMenu,
            "composer-add-trigger",
            "composer-add-menu",
        ),
        (
            crate::panel::ActivePopover::WorkspacePicker,
            "composer-workspace-trigger",
            "composer-workspace-picker",
        ),
        (
            crate::panel::ActivePopover::ModelMenu,
            "composer-model-trigger",
            "model-list",
        ),
    ];

    for (popover_kind, trigger_selector, popover_selector) in cases {
        vcx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.open_popover(popover_kind);
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        for _ in 0..40 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(32));
            let pending = vcx.update(gpui::Window::simulate_next_frame);
            vcx.run_until_parked();
            if pending == 0 {
                break;
            }
        }
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let trigger = vcx
            .debug_bounds(trigger_selector)
            .unwrap_or_else(|| panic!("missing trigger {trigger_selector}"));
        let popover = vcx
            .debug_bounds(popover_selector)
            .unwrap_or_else(|| panic!("missing popover {popover_selector}"));
        let card = vcx
            .debug_bounds("composer-card")
            .expect("missing composer-card");

        let gap = f32::from(trigger.top() - popover.bottom());
        assert!(
            (gap - 6.0).abs() <= 1.0,
            "{popover_selector} must open tightly 6px directly above {trigger_selector}, got gap={gap}px (trigger={trigger:?}, popover={popover:?}, card={card:?})"
        );
        assert!(
            popover.bottom() > card.top(),
            "{popover_selector} must anchor directly to its trigger icon, not float above the whole composer card (popover={popover:?}, card={card:?})"
        );
        assert!(
            f32::from(popover.top()) >= 4.0,
            "{popover_selector} must not clip above window top: {popover:?}"
        );
    }

    // Selecting a model from the native dropdown must emit TierSelected,
    // close the popover, and emit ZERO toast/notice.
    let model_events: Rc<RefCell<Vec<crate::panel::StudioEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let model_events_sub = Rc::clone(&model_events);
    vcx.update(|_, cx| {
        cx.subscribe(&panel, move |_, ev: &crate::panel::StudioEvent, _| {
            model_events_sub.borrow_mut().push(ev.clone());
        })
        .detach();
    });
    let standard_label =
        vcx.read_entity(&panel, |p, _| p.t(Model::Standard.name_key()));
    let standard_row = vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window
            .find_all_by_role(Role::Button)
            .into_iter()
            .find(|el| {
                el.visible() && el.label().is_some_and(|l| l == standard_label)
            })
            .map(|el| el.bounds())
    });
    let bounds = standard_row.expect("visible Standard tier row in model-list");
    vcx.simulate_click(bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        model_events.borrow().iter().any(|ev| {
            matches!(
                ev,
                crate::panel::StudioEvent::TierSelected(Model::Standard)
            )
        }),
        "selecting Standard tier must emit TierSelected(Model::Standard)"
    );
    vcx.read_entity(&panel, |p, _| {
        assert_eq!(
            p.popover,
            crate::panel::ActivePopover::None,
            "selecting Standard tier must close model-list popover"
        );
        assert_eq!(
            p.notice, None,
            "switching model must emit zero reminder notice"
        );
    });

    // WorkspacePicker is Home-only and must close cleanly when leaving Home.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_popover(crate::panel::ActivePopover::WorkspacePicker);
            p.set_surface(crate::panel::StudioSurface::Chat, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.read_entity(&panel, |p, _| {
        assert_eq!(
            p.popover,
            crate::panel::ActivePopover::None,
            "WorkspacePicker must close when surface switches away from Home"
        );
    });

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn cross_session_and_home_draft_isolation_preserves_disk_drafts_without_reopening_popup(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root =
        crate::test_support::temp_test_dir("flowy-composer-draft-iso");

    let (panel, vcx) = cx.add_window_view({
        let store_root = store_root.clone();
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let config = crate::StudioConfig {
                drawer_width: 340.0,
                ..crate::test_support::test_studio_config(store_root)
            };
            crate::StudioPanel::new(config, ui, window, cx)
        }
    });

    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (session_a, session_b) = vcx.update(|window, cx| {
        let (a, b) = panel.update(cx, |p, cx| {
            // Seed Home Fresh Desk recovery draft on disk.
            p.composer.update(cx, |composer, _| {
                composer
                    .sync_draft_context(ComposerSurfaceMode::HomeDraft, None);
                composer.host_mut().record_draft_edit(
                    &theme::InputContent::new("Home recovery draft intact"),
                    None,
                );
                composer.host_mut().flush_drafts();
            });

            let a = p.agent.create_router_session().expect("create session A");
            let b = p.agent.create_router_session().expect("create session B");
            p.open_session(&a, cx);
            (a, b)
        });
        window.draw(cx).clear(cx);
        panel.update(cx, |p, cx| {
            p.composer.update(cx, |composer, _| {
                composer.sync_draft_context(
                    ComposerSurfaceMode::ActiveChat,
                    Some(&a),
                );
                composer.host_mut().record_draft_edit(
                    &theme::InputContent::new("Inspect @report now"),
                    None,
                );
                composer.host_mut().flush_drafts();
            });
            p.set_prompt_content(
                theme::InputContent::new("Inspect @report now"),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        (a, b)
    });

    // Switch Chat A -> empty Chat B, draw, and flush: neither Chat A nor
    // __home__ may be overwritten or deleted.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_session(&session_b, cx);
        });
        window.draw(cx).clear(cx);
        panel.update(cx, |p, cx| {
            p.composer.update(cx, |composer, _| {
                composer.host_mut().flush_drafts();
            });
        });
    });

    let (reloaded, _) = ComposerDraftStore::load(&store_root);
    assert_eq!(
        reloaded.chat_draft_for(&session_a).map(|d| d.text.as_str()),
        Some("Inspect @report now"),
        "switching from Chat A to empty Chat B must preserve Chat A draft on disk"
    );
    assert_eq!(
        reloaded.recoverable_home_draft().map(|d| d.text.as_str()),
        Some("Home recovery draft intact"),
        "switching between sessions must preserve Home Fresh Desk recovery draft"
    );
    assert!(
        reloaded.chat_draft_for(&session_b).is_none(),
        "empty Chat B must not persist an empty draft entry"
    );

    // Switching back to Chat A restores "@report" text WITHOUT auto-opening
    // the mention popup.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_session(&session_a, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).value(), "Inspect @report now");
        assert!(
            !p.composer.read(cx).host().is_popup_open(),
            "programmatic draft restore containing @ must not auto-open mention popup"
        );
    });

    // Home Fresh Desk -> Chat B transition must also preserve __home__ on disk.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.new_task(cx);
        });
        window.draw(cx).clear(cx);
        panel.update(cx, |p, cx| {
            p.open_session(&session_b, cx);
        });
        window.draw(cx).clear(cx);
        panel.update(cx, |p, cx| {
            p.composer.update(cx, |composer, _| {
                composer.host_mut().flush_drafts();
            });
        });
    });
    let (reloaded_after_home, _) = ComposerDraftStore::load(&store_root);
    assert_eq!(
        reloaded_after_home
            .recoverable_home_draft()
            .map(|d| d.text.as_str()),
        Some("Home recovery draft intact"),
        "Home Fresh Desk -> Chat switch must never erase __home__ draft on disk"
    );
    assert_eq!(
        reloaded_after_home
            .chat_draft_for(&session_a)
            .map(|d| d.text.as_str()),
        Some("Inspect @report now"),
        "Home Fresh Desk -> Chat switch must preserve existing session drafts"
    );

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn queued_prompt_pending_content_preserves_inline_tokens_on_submit_and_switch_before_draw(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root =
        crate::test_support::temp_test_dir("flowy-composer-pending-rich");

    let (panel, vcx) = cx.add_window_view({
        let store_root = store_root.clone();
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let config = crate::StudioConfig {
                drawer_width: 340.0,
                ..crate::test_support::test_studio_config(store_root)
            };
            crate::StudioPanel::new(config, ui, window, cx)
        }
    });

    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (session_a, session_b) = vcx.update(|window, cx| {
        let (a, b) = panel.update(cx, |p, cx| {
            let a = p.agent.create_router_session().expect("create session A");
            let b = p.agent.create_router_session().expect("create session B");
            p.open_session(&a, cx);
            (a, b)
        });
        window.draw(cx).clear(cx);
        (a, b)
    });

    // Queue rich InputContent with an inline token and DO NOT draw yet.
    vcx.update(|_window, cx| {
        panel.update(cx, |p, cx| {
            let meta = ComposerTokenMetadata {
                kind: ContextChipKind::WorkspaceFile,
                display_label: "main.rs".to_owned(),
                canonical_text: "@main.rs".to_owned(),
                skill: None,
                reference: Some(flowy_agent::ContextReference::WorkspaceFile {
                    path: std::path::PathBuf::from("src/main.rs"),
                    display_label: Some("main.rs".to_owned()),
                    is_dir: false,
                }),
                attachment: None,
            };
            let token =
                ComposerTokenCatalog::build_inline_token("tok-src-main", &meta);
            p.composer.update(cx, |composer, _| {
                composer
                    .host_mut()
                    .token_catalog_mut()
                    .register("tok-src-main", meta);
            });
            let rich = theme::InputContent::new("Inspect @main.rs")
                .with_token(8..16, token)
                .expect("valid inline token span");
            p.set_prompt_content(rich, cx);

            // (a) Before window.draw, compile_submission must see the
            // queued rich token instead of stale empty TextareaState.
            let pending = p.pending_prompt_content();
            let compiled = p.composer.read(cx).compile_submission(
                pending.as_ref(),
                None,
                cx,
            );
            assert_eq!(compiled.references.len(), 1);
            assert!(matches!(
                &compiled.references[0],
                flowy_agent::ContextReference::WorkspaceFile {
                    path,
                    is_dir: false,
                    ..
                } if path == std::path::Path::new("src/main.rs")
            ));

            // (b) Rapid switch to Session B BEFORE draw must stash Session
            // A's queued rich token draft into Session A without leaking
            // it into Session B.
            p.open_session(&session_b, cx);
        });
    });

    let (reloaded, _) = ComposerDraftStore::load(&store_root);
    let saved_a = reloaded
        .chat_draft_for(&session_a)
        .expect("Session A queued rich draft must persist on rapid switch");
    assert_eq!(saved_a.text, "Inspect @main.rs");
    assert_eq!(saved_a.tokens.len(), 1);
    assert_eq!(saved_a.tokens[0].token_id, "tok-src-main");
    assert!(
        reloaded.chat_draft_for(&session_b).is_none(),
        "Session B must stay clean after rapid switch from Session A"
    );

    // Switching back to Session A and drawing restores the inline token.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_session(&session_a, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).value(), "Inspect @main.rs");
        assert_eq!(p.prompt.read(cx).tokens().len(), 1);
    });

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn submission_transaction_deferred_commit_invalidate_and_followup_draft_guard(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root =
        crate::test_support::temp_test_dir("flowy-composer-submit-tx");

    let (panel, vcx) = cx.add_window_view({
        let store_root = store_root.clone();
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let config = crate::StudioConfig {
                drawer_width: 340.0,
                ..crate::test_support::test_studio_config(store_root)
            };
            crate::StudioPanel::new(config, ui, window, cx)
        }
    });

    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // (a) Deferred submission clears persisted draft on disk, increments
    // send_launch_epoch, and arms STOP_AFTER_SEND_GUARD.
    vcx.update(|_window, cx| {
        panel.update(cx, |p, cx| {
            p.cloud_ready = false;
            p.catalog_loading = true;
            p.composer.update(cx, |composer, _| {
                composer
                    .sync_draft_context(ComposerSurfaceMode::HomeDraft, None);
                composer.host_mut().record_draft_edit(
                    &theme::InputContent::new("Deferred kickoff"),
                    None,
                );
                composer.host_mut().flush_drafts();
            });
            p.fill_prompt("Deferred kickoff", cx);
            p.send_prompt(cx);

            let host = p.composer.read(cx).host();
            assert_eq!(
                host.send_launch_epoch(),
                1,
                "deferred submit must increment send_launch_epoch"
            );
            assert!(
                host.within_stop_after_send_guard(),
                "deferred submit must arm STOP_AFTER_SEND_GUARD"
            );
            assert!(
                !host.has_pending_transaction(),
                "deferred submit must commit its transaction immediately"
            );
        });
    });

    let (reloaded_deferred, _) = ComposerDraftStore::load(&store_root);
    assert!(
        reloaded_deferred.recoverable_home_draft().is_none(),
        "deferred submit must clear persisted __home__ draft on disk"
    );

    // (b) invalidate_submission clears any active submit transaction.
    // (c) PreserveFollowUp keeps an in-flight follow-up draft on disk while
    // ClearActiveSession clears the submitted draft slot.
    let session_id = vcx.update(|_window, cx| {
        panel.update(cx, |p, cx| {
            let sid = p
                .agent
                .create_router_session()
                .expect("create session for tx guard");
            p.open_session(&sid, cx);
            p.composer.update(cx, |composer, cx| {
                composer.sync_draft_context(
                    ComposerSurfaceMode::ActiveChat,
                    Some(&sid),
                );
                composer.begin_submit_transaction(
                    Some(&theme::InputContent::new("Pending live send")),
                    None,
                    cx,
                );
            });
            assert!(
                p.composer.read(cx).host().has_pending_transaction(),
                "begin_submit_transaction must arm pending transaction"
            );

            p.invalidate_submission(cx);
            assert!(
                !p.composer.read(cx).host().has_pending_transaction(),
                "invalidate_submission must roll back pending submit transaction"
            );

            // In-flight follow-up draft guard:
            p.composer.update(cx, |composer, cx| {
                composer.host_mut().record_draft_edit(
                    &theme::InputContent::new("First submitted turn"),
                    None,
                );
                composer.host_mut().flush_drafts();
                composer.begin_submit_transaction(
                    Some(&theme::InputContent::new("First submitted turn")),
                    None,
                    cx,
                );
                // User starts typing a follow-up draft while send is in flight.
                composer.host_mut().record_draft_edit(
                    &theme::InputContent::new("In-flight follow-up draft"),
                    None,
                );
                composer.host_mut().flush_drafts();
                // draft_matches == false -> keep follow-up draft intact!
                composer.commit_submit_transaction(
                    SubmitCommitDisposition::PreserveFollowUp,
                    cx,
                );
            });
            sid
        })
    });

    let (reloaded_followup, _) = ComposerDraftStore::load(&store_root);
    assert_eq!(
        reloaded_followup
            .chat_draft_for(&session_id)
            .map(|d| d.text.as_str()),
        Some("In-flight follow-up draft"),
        "PreserveFollowUp must preserve in-flight follow-up draft on disk"
    );

    vcx.update(|_window, cx| {
        panel.update(cx, |p, cx| {
            p.composer.update(cx, |composer, cx| {
                composer.begin_submit_transaction(
                    Some(&theme::InputContent::new(
                        "In-flight follow-up draft",
                    )),
                    None,
                    cx,
                );
                composer.commit_submit_transaction(
                    SubmitCommitDisposition::ClearActiveSession,
                    cx,
                );
            });
        });
    });

    let (reloaded_cleared, _) = ComposerDraftStore::load(&store_root);
    assert!(
        reloaded_cleared.chat_draft_for(&session_id).is_none(),
        "ClearActiveSession must clear the submitted draft on disk"
    );

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn slice3_add_menu_four_groups_model_quiet_and_home_sparkle_easter_egg(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root =
        crate::test_support::temp_test_dir("flowy-composer-slice3");

    let (panel, vcx) = cx.add_window_view({
        let store_root = store_root.clone();
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let config = crate::StudioConfig {
                drawer_width: 340.0,
                ..crate::test_support::test_studio_config(store_root)
            };
            let mut panel = crate::StudioPanel::new(config, ui, window, cx);
            panel.cloud_ready = true;
            panel.set_installed_skills(
                vec![crate::ports::SkillChip {
                    id: "flowy/excel".into(),
                    title: "Excel Helper".into(),
                    summary: "Spreadsheets & CSV".into(),
                    argument_hint: None,
                    official: true,
                }],
                cx,
            );
            panel.set_tiers(
                vec![
                    crate::TierView {
                        tier: Model::Lite,
                        pro_badge: false,
                        locked: false,
                        unavailable: false,
                        selected: true,
                    },
                    crate::TierView {
                        tier: Model::Standard,
                        pro_badge: false,
                        locked: false,
                        unavailable: false,
                        selected: false,
                    },
                ],
                cx,
            );
            panel
        }
    });

    // 1. Open `+` menu: verify fixed 5-row scrollbar-free Root page,
    //    in-place Skills sub-page (multi-select stays open + back/close reset),
    //    non-interactive Connectors, semantic verify toggle, and programmatic `@`.
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        panel.update(cx, |p, cx| {
            p.open_popover(crate::panel::ActivePopover::AddMenu);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    for _ in 0..40 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(32));
        let pending = vcx.update(gpui::Window::simulate_next_frame);
        vcx.run_until_parked();
        if pending == 0 {
            break;
        }
    }
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("composer-add-menu-root").is_some(),
        "+ menu must open on Root page"
    );
    assert!(
        vcx.debug_bounds("composer-add-menu-scroll").is_none(),
        "+ menu Root page must remain fixed without a scroll area"
    );
    assert!(
        vcx.debug_bounds("composer-add-menu-skills").is_none(),
        "+ menu Root page must not render Skills sub-page inline"
    );

    let (
        skills_entry_center,
        mention_center,
        files_seen,
        prefs_seen,
        connectors_interactive,
        flat_skill_seen,
    ) = vcx.update(|window, cx| {
        let p = panel.read(cx);
        let files_lbl = p.t("composer.add_local_files");
        let mention_lbl = p.t("composer.add_mention_context");
        let skills_lbl = p.t("composer.add_skills_entry");
        let prefs_lbl = p.t("env.toggle_l3_label");
        let conn_lbl = p.t("composer.add_connectors_heading");
        let buttons = window.find_all_by_role(Role::Button);
        let files_seen = buttons
            .iter()
            .any(|b| b.label().is_some_and(|l| l == files_lbl));
        let prefs_seen = buttons
            .iter()
            .any(|b| b.label().is_some_and(|l| l.contains(&prefs_lbl)));
        let conn_btn = buttons
            .iter()
            .any(|b| b.label().is_some_and(|l| l.contains(&conn_lbl)));
        let flat_skill_seen = buttons
            .iter()
            .any(|b| b.label().is_some_and(|l| l.contains("Excel Helper")));
        let skills_entry = buttons
            .iter()
            .find(|b| b.label().is_some_and(|l| l == skills_lbl))
            .expect("Skills entry button in + menu Root");
        let mention_btn = buttons
            .iter()
            .find(|b| b.label().is_some_and(|l| l == mention_lbl))
            .expect("Mention context button in + menu Root");
        (
            skills_entry.bounds().center(),
            mention_btn.bounds().center(),
            files_seen,
            prefs_seen,
            conn_btn,
            flat_skill_seen,
        )
    });
    assert!(files_seen, "+ menu Root must include Local files row");
    assert!(prefs_seen, "+ menu Root must include Preferences toggle");
    assert!(
        !connectors_interactive,
        "Connectors Coming soon row must stay non-interactive"
    );
    assert!(
        !flat_skill_seen,
        "+ menu Root must not flatten installed skills into Root"
    );

    // 1a. Clicking Skills entry switches in-place to AddMenuPage::Skills
    //     without closing the popover; selecting a skill stays open for multi-select.
    vcx.simulate_click(skills_entry_center, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("composer-add-menu-skills").is_some(),
        "Skills sub-page must render after clicking Skills entry"
    );
    assert!(
        vcx.debug_bounds("composer-add-menu-scroll").is_some(),
        "Skills sub-page must host the scrollable skills list"
    );
    let skill_center = vcx.update(|window, _cx| {
        window
            .find_all_by_role(Role::Button)
            .into_iter()
            .find(|b| b.label().is_some_and(|l| l.contains("Excel Helper")))
            .expect("Excel Helper button in Skills sub-page")
            .bounds()
            .center()
    });
    vcx.simulate_click(skill_center, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.read_entity(&panel, |p, cx| {
        assert!(
            p.is_add_menu_open(),
            "selecting a skill inside Skills sub-page must keep popover open for multi-select"
        );
        assert_eq!(
            p.add_menu_page,
            crate::panel::AddMenuPage::Skills,
            "selecting a skill must remain on Skills sub-page"
        );
        assert_eq!(
            p.composer.read(cx).mounted_skill_ids(cx),
            vec!["flowy/excel".to_owned()]
        );
    });

    // 1b. Clicking Back returns to Root; closing from Skills resets to Root on reopen.
    let back_bounds = vcx
        .debug_bounds("composer-add-skills-back")
        .expect("Back button in Skills sub-page");
    vcx.simulate_click(back_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&panel, |p, _| {
        assert!(p.is_add_menu_open());
        assert_eq!(p.add_menu_page, crate::panel::AddMenuPage::Root);
    });
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.add_menu_page = crate::panel::AddMenuPage::Skills;
            p.close_all_popovers();
            p.open_popover(crate::panel::ActivePopover::AddMenu);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    vcx.read_entity(&panel, |p, _| {
        assert_eq!(
            p.add_menu_page,
            crate::panel::AddMenuPage::Root,
            "reopening + menu after closing from Skills must reset to Root"
        );
    });

    // 1c. Clicking Mention context closes `+` menu, inserts `@`, and opens `@` completion.
    vcx.simulate_click(mention_center, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&panel, |p, cx| {
        assert!(
            !p.is_add_menu_open(),
            "clicking Mention context must close the + menu"
        );
        let composer = p.composer.read(cx);
        assert!(
            p.prompt.read(cx).value().contains('@'),
            "programmatic @ trigger must insert `@` while preserving existing skill token"
        );
        assert!(
            composer.host().is_popup_open(),
            "programmatic @ trigger must open completion popover"
        );
        assert_eq!(
            composer.mounted_skill_ids(cx),
            vec!["flowy/excel".to_owned()],
            "programmatic @ trigger must preserve existing mounted skill token"
        );
    });

    // 1d. Re-triggering `@` after Esc dismissal, after email `alice@`, and over
    //     a non-empty selection (`abc   ` with spaces selected) still opens `@`.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            let prompt = p.prompt.clone();
            p.composer.update(cx, |c, cx| {
                c.host_mut().dismiss_popup();
                assert!(!c.host().is_popup_open());
                let before_retrigger = prompt.read(cx).value().to_string();
                c.trigger_at_mention(window, cx);
                assert!(
                    c.host().is_popup_open(),
                    "explicit trigger_at_mention must clear Esc dismissal memory"
                );
                assert_eq!(
                    prompt.read(cx).value().as_ref(),
                    before_retrigger,
                    "re-triggering @ right after existing @ must not duplicate sigil"
                );
                prompt.update(cx, |ed, cx| {
                    ed.set_value("alice@", window, cx);
                    ed.set_selected_range(6..6, cx);
                });
                c.host_mut().close_popup();
                c.trigger_at_mention(window, cx);
                assert!(
                    c.host().is_popup_open(),
                    "email-like `alice@` must insert ` @` and open completion"
                );
                assert!(prompt.read(cx).value().ends_with("alice@ @"));

                prompt.update(cx, |ed, cx| {
                    ed.set_value("abc   ", window, cx);
                    ed.set_selected_range(3..6, cx);
                });
                c.host_mut().close_popup();
                c.trigger_at_mention(window, cx);
                assert!(
                    c.host().is_popup_open(),
                    "non-empty selection after `abc` must insert ` @` and open completion"
                );
                assert_eq!(prompt.read(cx).value().as_ref(), "abc @");
            });
        });
    });

    // 1e. Switching sessions closes an open + menu and resets add_menu_page to Root.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            let s1 = p.agent.create_router_session().expect("s1");
            let s2 = p.agent.create_router_session().expect("s2");
            p.open_session(&s1, cx);
            p.open_popover(crate::panel::ActivePopover::AddMenu);
            p.add_menu_page = crate::panel::AddMenuPage::Skills;
            p.open_session(&s2, cx);
            assert!(
                !p.is_add_menu_open(),
                "switching sessions must close + menu"
            );
            assert_eq!(
                p.add_menu_page,
                crate::panel::AddMenuPage::Root,
                "switching sessions must reset add_menu_page to Root"
            );
            p.new_task(cx);
        });
        window.draw(cx).clear(cx);
    });

    // 2. Home Sparkle badge click cycles greeting (1x) -> warm-ink easter
    //    egg (3x) -> default title (4x).
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let sparkle_bounds = vcx
        .debug_bounds("home-sparkle-badge")
        .expect("home sparkle badge bounds");
    for expected_clicks in [1_u8, 2, 3, 0] {
        vcx.simulate_click(sparkle_bounds.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let p = panel.read(cx);
            assert_eq!(p.home_hero.sparkle_clicks, expected_clicks);
            if expected_clicks == 1 {
                let default_title = p.t("home.title");
                let badge_labels: Vec<_> = window
                    .find_all_by_role(Role::Button)
                    .into_iter()
                    .filter_map(|b| b.label().map(str::to_owned))
                    .collect();
                assert!(
                    !badge_labels.iter().any(|l| l == &default_title),
                    "1x Sparkle click must cycle greeting away from default home.title"
                );
            }
        });
    }
    // Check 3x easter egg title directly on rendered `home-sparkle-badge`.
    for _ in 0..3 {
        vcx.simulate_click(sparkle_bounds.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
    }
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let p = panel.read(cx);
        assert_eq!(p.home_hero.sparkle_clicks, 3);
        let egg = p.t("home.sparkle_easter_egg");
        assert!(
            window
                .find_all_by_role(Role::Button)
                .into_iter()
                .any(|b| b.label() == Some(egg.as_str())),
            "3x Sparkle click must render warm-ink easter egg title"
        );
    });

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn slice4_home_restart_recovery_pill_and_missing_attachment_guard(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root =
        crate::test_support::temp_test_dir("flowy-slice4-recovery");
    let keep_file = store_root.join("keep.txt");
    let gone_file = store_root.join("gone.txt");
    std::fs::write(&keep_file, b"keep payload").expect("write keep");

    let mut store = ComposerDraftStore::load(&store_root).0;
    store.upsert(
        HOME_DRAFT_KEY,
        ComposerDraftSnapshot {
            text: "Saved Home idea".into(),
            tokens: Vec::new(),
            active_quote: None,
            attachments: vec![
                DraftAttachmentRecord {
                    path: keep_file,
                    mime: "text/plain".into(),
                    display_name: "keep.txt".into(),
                    byte_len: 12,
                    staged: false,
                },
                DraftAttachmentRecord {
                    path: gone_file,
                    mime: "text/plain".into(),
                    display_name: "gone.txt".into(),
                    byte_len: 9,
                    staged: false,
                },
            ],
            updated_at_ms: 99,
        },
    );
    store.save().expect("save home draft");

    fn mk_panel<'a>(
        cx: &'a mut gpui::TestAppContext,
        store_root: &std::path::Path,
    ) -> (
        gpui::Entity<crate::StudioPanel>,
        &'a mut gpui::VisualTestContext,
    ) {
        let root_clone = store_root.to_path_buf();
        cx.add_window_view(move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let config = crate::StudioConfig {
                drawer_width: 340.0,
                ..crate::test_support::test_studio_config(root_clone)
            };
            let mut panel = crate::StudioPanel::new(config, ui, window, cx);
            panel.cloud_ready = true;
            panel
        })
    }

    // 1. Fresh Desk starts empty while showing the recovery banner.
    let (panel, vcx) = mk_panel(cx, &store_root);
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&panel, |p, cx| {
        assert!(p.composer.read(cx).is_editor_empty(cx));
        assert!(p.home_recovery_available);
    });
    assert!(
        vcx.debug_bounds("composer-home-draft-recovery-banner")
            .is_some(),
        "Home restart must display recovery banner when __home__ exists"
    );

    // 2. Click restore -> restores text & tray, flags missing file invalid,
    //    and blocks submit until missing attachment is removed.
    let restore_lbl =
        vcx.read_entity(&panel, |p, _| p.t("composer.restore_home_draft"));
    let restore_center = vcx.update(|window, _cx| {
        window
            .find_all_by_role(Role::Button)
            .into_iter()
            .find(|b| b.label() == Some(restore_lbl.as_str()))
            .expect("Restore draft button")
            .bounds()
            .center()
    });
    vcx.simulate_click(restore_center, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            assert_eq!(p.prompt_text(cx), "Saved Home idea");
            let composer = p.composer.read(cx);
            assert!(composer.has_invalid_attachments());
            let items = composer.host().attachment_tray().items();
            assert_eq!(items.len(), 2);
            assert!(!items[0].missing_or_unsafe);
            assert!(items[1].missing_or_unsafe);
            let sub = composer.compile_submission(None, None, cx);
            assert_eq!(
                sub.attachments.len(),
                1,
                "invalid attachment must be excluded from PromptSubmission"
            );
            p.send_prompt(cx);
            assert_eq!(
                p.notice,
                Some("composer.attachment_invalid_notice"),
                "send must block cleanly while invalid attachment remains"
            );
        });
    });

    // Remove invalid card and verify dismiss on a fresh boot clears __home__.
    let (panel2, vcx2) = mk_panel(cx, &store_root);
    vcx2.update(|window, cx| window.draw(cx).clear(cx));
    let dismiss_lbl =
        vcx2.read_entity(&panel2, |p, _| p.t("composer.dismiss_home_draft"));
    let dismiss_center = vcx2.update(|window, _cx| {
        window
            .find_all_by_role(Role::Button)
            .into_iter()
            .find(|b| b.label() == Some(dismiss_lbl.as_str()))
            .expect("Dismiss draft button")
            .bounds()
            .center()
    });
    vcx2.simulate_click(dismiss_center, gpui::Modifiers::none());
    vcx2.run_until_parked();
    let (reloaded, _) = ComposerDraftStore::load(&store_root);
    assert!(
        reloaded.recoverable_home_draft().is_none(),
        "dismissing recovery pill must clear __home__ on disk"
    );

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn slice4_session_switch_and_new_task_clear_tray_without_losing_disk_draft(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root =
        crate::test_support::temp_test_dir("flowy-slice4-session-isolation");
    let brief = store_root.join("brief.pdf");
    std::fs::write(&brief, b"%PDF-1.4\n").expect("write brief.pdf");

    let root_clone = store_root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let config = crate::StudioConfig {
            drawer_width: 340.0,
            ..crate::test_support::test_studio_config(root_clone)
        };
        let mut panel = crate::StudioPanel::new(config, ui, window, cx);
        panel.cloud_ready = true;
        panel
    });

    let (sid_a, sid_b) = vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        panel.update(cx, |p, cx| {
            let a = p.agent.create_router_session().expect("session a");
            let b = p.agent.create_router_session().expect("session b");
            p.open_session(&a, cx);
            (a, b)
        })
    });
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        panel.update(cx, |p, cx| {
            p.composer.update(cx, |view, cx| {
                view.insert_local_files(vec![brief.clone()], window, cx);
                assert_eq!(view.host().attachment_tray().items().len(), 1);
            });
        });
        window.draw(cx).clear(cx);
    });

    // 1. Switch from Session A to empty Session B -> tray cleared, submission empty.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| p.open_session(&sid_b, cx));
        window.draw(cx).clear(cx);
        let composer = panel.read(cx).composer.read(cx);
        assert!(
            composer.host().attachment_tray().is_empty(),
            "empty Session B must clear Session A's attachment tray"
        );
        assert!(
            composer
                .compile_submission(None, None, cx)
                .attachments
                .is_empty(),
            "Session B must not inherit Session A's attachments on submit"
        );
    });

    // 2. Switch back to Session A -> attachment restores from persisted draft.
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| p.open_session(&sid_a, cx));
        window.draw(cx).clear(cx);
        let composer = panel.read(cx).composer.read(cx);
        assert_eq!(
            composer.host().attachment_tray().items().len(),
            1,
            "Session A attachment must remain persisted on disk"
        );
    });

    // 3. `new_task` -> clears live tray on Home while leaving Session A intact.
    vcx.update(|window, cx| {
        panel.update(cx, crate::StudioPanel::new_task);
        window.draw(cx).clear(cx);
        let composer = panel.read(cx).composer.read(cx);
        assert!(
            composer.host().attachment_tray().is_empty(),
            "new_task must clear attachment tray"
        );
    });
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| p.open_session(&sid_a, cx));
        window.draw(cx).clear(cx);
        assert_eq!(
            panel
                .read(cx)
                .composer
                .read(cx)
                .host()
                .attachment_tray()
                .items()
                .len(),
            1
        );
    });

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn composer_card_stays_centered_on_home_and_after_home_to_chat_flip(
    cx: &gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    cx.update(|cx| cx.set_reduce_motion(false));
    let store_root =
        crate::test_support::temp_test_dir("flowy-composer-center");

    let root_clone = store_root.clone();
    let (panel, mut vcx) = crate::test_support::open_sized_window(
        cx,
        1280.0,
        720.0,
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let config = crate::StudioConfig {
                drawer_width: 340.0,
                ..crate::test_support::test_studio_config(root_clone)
            };
            let mut panel = crate::StudioPanel::new(config, ui, window, cx);
            panel.cloud_ready = true;
            panel
        },
    );

    let assert_card_centered = |vcx: &mut gpui::VisualTestContext,
                                stage: &str| {
        let parent = vcx
            .debug_bounds("chat-composer")
            .expect("chat-composer bounds");
        let card = vcx
            .debug_bounds("composer-card")
            .expect("composer-card bounds");
        let left_margin = f32::from(card.left() - parent.left());
        let right_margin = f32::from(parent.right() - card.right());
        assert!(
            (left_margin - right_margin).abs() <= 2.0,
            "{stage}: composer-card must stay horizontally centered (left_margin={left_margin}px, right_margin={right_margin}px, parent={parent:?}, card={card:?})"
        );
        assert!(
            left_margin > 100.0 && right_margin > 100.0,
            "{stage}: wide 1280px window must leave symmetric side margins (left={left_margin}, right={right_margin})"
        );
    };

    // 1. Home stage (`surface_flip_epoch == 0`).
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|_, cx| {
        assert_eq!(
            panel.read(cx).composer.read(cx).host().surface_flip_epoch(),
            0
        );
    });
    assert_card_centered(&mut vcx, "Home");

    // 2. Home -> Chat transition (`surface_flip_epoch > 0`, active FLIP animation).
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.set_surface(crate::StudioSurface::Chat, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.update(|_, cx| {
        assert!(
            panel.read(cx).composer.read(cx).host().surface_flip_epoch() > 0,
            "Home -> Chat transition must trigger home_to_chat_flip"
        );
    });
    assert_card_centered(&mut vcx, "Chat FLIP frame 0");

    for frame in 1..=20 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        vcx.update(gpui::Window::simulate_next_frame);
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert_card_centered(&mut vcx, &format!("Chat FLIP frame {frame}"));
    }

    let _ = std::fs::remove_dir_all(&store_root);
}

fn canonical_temp_dir(tag: &str) -> std::path::PathBuf {
    let raw =
        crate::test_support::temp_test_dir(&format!("flowy-composer-{tag}"));
    crate::ports::resolve_safe_local_dir(&raw).expect("canonicalize temp dir")
}

fn mount_tray_panel(
    cx: &mut gpui::TestAppContext,
    store_root: std::path::PathBuf,
    dark: bool,
) -> (
    gpui::Entity<crate::StudioPanel>,
    &mut gpui::VisualTestContext,
    Rc<RefCell<Vec<String>>>,
    gpui::Subscription,
) {
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), dark, cx);
        let config = crate::StudioConfig {
            drawer_width: 340.0,
            ..crate::test_support::test_studio_config(store_root)
        };
        crate::StudioPanel::new(config, ui, window, cx)
    });
    let previews: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let sub = vcx.update(|_, cx| {
        let sink = Rc::clone(&previews);
        cx.subscribe(&panel, move |_, ev: &crate::StudioEvent, _| {
            if let crate::StudioEvent::PreviewLocalFile(req) = ev {
                sink.borrow_mut().push(req.path.clone());
            }
        })
    });
    (panel, vcx, previews, sub)
}

fn attach_and_settle_tray(
    panel: &gpui::Entity<crate::StudioPanel>,
    vcx: &mut gpui::VisualTestContext,
    paths: Vec<std::path::PathBuf>,
) {
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        panel.update(cx, |p, cx| {
            p.composer
                .update(cx, |c, cx| c.insert_local_files(paths, window, cx));
        });
        window.draw(cx).clear(cx);
    });
    vcx.run_until_parked();
    for _ in 0..25 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(32));
        let pending = vcx.update(gpui::Window::simulate_next_frame);
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        if pending == 0 {
            break;
        }
    }
    vcx.update(|w, cx| w.draw(cx).clear(cx));
}

#[gpui::test]
fn slice5_composer_tray_renders_image_thumbnail_emits_lightbox_and_has_zero_nested_buttons(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root = canonical_temp_dir("tray-thumb");
    let png_path = store_root.join("preview_shot.png");
    image::RgbaImage::from_pixel(400, 200, image::Rgba([44, 130, 210, 255]))
        .save_with_format(&png_path, image::ImageFormat::Png)
        .expect("write png fixture");

    let (panel, vcx, preview_events, _sub) =
        mount_tray_panel(cx, store_root.clone(), true);
    attach_and_settle_tray(&panel, vcx, vec![png_path.clone()]);

    vcx.update(|_, cx| {
        let thumbs = panel.read(cx).thumbnails.clone();
        let state = thumbs
            .update(cx, |cache, cx| cache.request_thumbnail(&png_path, cx));
        assert!(
            matches!(state, crate::media::ThumbnailState::Ready(_)),
            "tray image thumbnail must settle Ready in shared cache, got {state:?}"
        );
    });

    let card_b = vcx.debug_bounds("composer-att-card-0").expect("card-0");
    let thumb_b = vcx.debug_bounds("composer-att-thumb-0").expect("thumb-0");
    let preview_b = vcx
        .debug_bounds("composer-att-preview-0")
        .expect("preview-0");
    let remove_b = vcx.debug_bounds("composer-att-remove-0").expect("remove-0");
    assert!(
        f32::from(thumb_b.size.width) >= 34.0
            && f32::from(thumb_b.size.height) >= 34.0
    );
    assert!(preview_b.right() <= remove_b.left());

    // Strictly 2 sibling Role::Button nodes for the tray card (preview + remove).
    let (in_card, by_label) = vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let all = window.find_all_by_role(Role::Button);
        let in_card = all
            .iter()
            .filter(|el| el.visible() && card_b.contains(&el.bounds().center()))
            .count();
        let by_label = all
            .iter()
            .filter(|el| {
                el.visible()
                    && el
                        .label()
                        .is_some_and(|l| l.contains("preview_shot.png"))
            })
            .count();
        (in_card, by_label)
    });
    assert_eq!((by_label, in_card), (2, 2));

    vcx.simulate_click(preview_b.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(preview_events.borrow().len(), 1);
    assert_eq!(
        crate::ports::canonical_path_key(&preview_events.borrow()[0]),
        crate::ports::canonical_path_key(&png_path.to_string_lossy())
    );

    vcx.simulate_click(remove_b.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|w, cx| {
        w.draw(cx).clear(cx);
        assert!(
            panel
                .read(cx)
                .composer
                .read(cx)
                .host()
                .attachment_tray()
                .is_empty()
        );
    });
    assert_eq!(preview_events.borrow().len(), 1);
    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn slice5_composer_tray_valid_svg_renders_neutrally_and_emits_lightbox_preview(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root = canonical_temp_dir("tray-svg");
    let svg_path = store_root.join("diagram.svg");
    std::fs::write(
        &svg_path,
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32"/></svg>"#,
    )
    .expect("write svg fixture");

    let (panel, vcx, preview_events, _sub) =
        mount_tray_panel(cx, store_root.clone(), false);
    attach_and_settle_tray(&panel, vcx, vec![svg_path.clone()]);

    vcx.update(|_, cx| {
        assert!(!panel.read(cx).composer.read(cx).has_invalid_attachments());
    });
    let preview_b = vcx
        .debug_bounds("composer-att-preview-0")
        .expect("preview-0");
    let remove_b = vcx.debug_bounds("composer-att-remove-0").expect("remove-0");
    assert!(preview_b.right() <= remove_b.left());

    vcx.simulate_click(preview_b.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(preview_events.borrow().len(), 1);
    assert_eq!(
        crate::ports::canonical_path_key(&preview_events.borrow()[0]),
        crate::ports::canonical_path_key(&svg_path.to_string_lossy())
    );
    let _ = std::fs::remove_dir_all(&store_root);
}

#[test]
fn extract_sent_prompt_history_cleans_dedups_and_caps_64() {
    use flowy_agent::{ChatLine, PromptSubmission};

    let mut lines: Vec<ChatLine> = vec![
        ChatLine::User {
            message_id: None,
            text: compose_quoted_prompt(
                Some(&ActiveQuote::plain(QuoteRole::Assistant, "Quoted")),
                "first ask",
            ),
            submission: None,
        },
        ChatLine::Assistant {
            message_id: None,
            text: "reply".into(),
        },
        // Consecutive duplicate after cleaning must collapse.
        ChatLine::User {
            message_id: None,
            text: "first ask".into(),
            submission: None,
        },
        // Attachment-only submission with empty text must be skipped.
        ChatLine::User {
            message_id: None,
            text: String::new(),
            submission: Some(Box::new(PromptSubmission {
                text: String::new(),
                display_text: None,
                skills: Vec::new(),
                references: Vec::new(),
                attachments: vec![flowy_agent::AttachmentReference {
                    path: "a.png".into(),
                    display_name: "a.png".into(),
                    mime: "image/png".into(),
                    byte_len: 10,
                    staged: false,
                }],
                quote: None,
            })),
        },
        ChatLine::User {
            message_id: None,
            text: "/skill:flowy/review".into(),
            submission: None,
        },
        ChatLine::User {
            message_id: None,
            text: "/skill:flowy/review legacy ask".into(),
            submission: None,
        },
        ChatLine::User {
            message_id: None,
            text: "/skill:flowy/review check diff".into(),
            submission: Some(Box::new(PromptSubmission {
                text: "/skill:flowy/review check diff".into(),
                display_text: None,
                skills: Vec::new(),
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            })),
        },
    ];
    let extracted = crate::panel::extract_sent_prompt_history(&lines);
    assert_eq!(extracted, vec!["first ask", "legacy ask", "check diff"]);

    lines.clear();
    for i in 0..80 {
        lines.push(ChatLine::User {
            message_id: None,
            text: format!("msg-{i}"),
            submission: None,
        });
    }
    let capped = crate::panel::extract_sent_prompt_history(&lines);
    assert_eq!(capped.len(), 64);
    assert_eq!(capped.first().map(String::as_str), Some("msg-16"));
    assert_eq!(capped.last().map(String::as_str), Some("msg-79"));
}
