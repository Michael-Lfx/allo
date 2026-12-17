use crate::app::{
    Screen, Section, state,
    test_support::{
        assert_modal_tier, open_sized_app, settle_frames, test_root,
    },
};
use flowy_ui::ModalSize;
use gpui::{Modifiers, TestAppContext, px};
use gpui_kit::test::TestQueryExt as _;

#[gpui::test]
fn personalization_canvas_pure_flex_and_more_dialogs_use_medium_modal_shell(
    cx: &TestAppContext,
) {
    let root = test_root("flex-and-modals");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (
        nickname_label,
        occupation_label,
        import_card_label,
        cancel_label,
        import_action_label,
        save_label,
    ) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::More;
        cx.notify();
        (
            app.t("more.nickname"),
            app.t("more.occupation"),
            app.t("more.import_card"),
            app.t("more.cancel"),
            app.t("more.import_action"),
            app.t("more.save"),
        )
    });
    settle_frames(&mut vcx);

    let vp = vcx.update(|window, _| window.viewport_size());
    let (nick, occ, card) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing {label:?}"))
                .bounds()
        };
        (
            find(&nickname_label),
            find(&occupation_label),
            find(&import_card_label),
        )
    });
    assert!(nick.right() <= vp.width && occ.right() <= vp.width);
    assert!(
        (nick.top() - occ.top()).abs() <= px(1.),
        "wide viewport keeps nickname & occupation on one flex row: {nick:?} vs {occ:?}"
    );

    vcx.simulate_click(card.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |app, _| app.active_dialog),
        state::ActiveDialog::Import
    );
    let import_bounds = vcx
        .debug_bounds("import-memory-dialog-bounds")
        .expect("import modal bounds");
    assert_modal_tier(import_bounds, vp, ModalSize::Medium, "import-dialog");

    let (cancel_b, import_b) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("footer button visible")
                .bounds()
        };
        (find(&cancel_label), find(&import_action_label))
    });
    assert!(
        cancel_b.right() < import_b.left(),
        "alternative cancel must sit left of primary action: {cancel_b:?} vs {import_b:?}"
    );

    app.update(&mut vcx, |app, cx| {
        app.open_knowledge_dialog(cx);
    });
    settle_frames(&mut vcx);
    let knowledge_bounds = vcx
        .debug_bounds("add-knowledge-dialog-bounds")
        .expect("knowledge modal bounds");
    assert_modal_tier(
        knowledge_bounds,
        vp,
        ModalSize::Medium,
        "knowledge-dialog",
    );

    let (cancel_k, save_k) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("knowledge footer button visible")
                .bounds()
        };
        (find(&cancel_label), find(&save_label))
    });
    assert!(
        cancel_k.right() < save_k.left(),
        "alternative cancel must sit left of primary save: {cancel_k:?} vs {save_k:?}"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn personalization_identity_wraps_cleanly_in_narrow_stage(cx: &TestAppContext) {
    let root = test_root("narrow-wrap");
    // Without the retired 248px permanent dock, 460px matches the prior narrow
    // stage width (~432px) so identity inputs must wrap cleanly onto two rows.
    let (app, mut vcx) = open_sized_app(cx, &root, 460., 640.);
    let (nickname_label, occupation_label) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::More;
        app.dock_visible = true;
        cx.notify();
        (app.t("more.nickname"), app.t("more.occupation"))
    });
    settle_frames(&mut vcx);

    let vp = vcx.update(|window, _| window.viewport_size());
    let (nick, occ) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing {label:?}"))
                .bounds()
        };
        (find(&nickname_label), find(&occupation_label))
    });
    assert!(
        occ.top() > nick.bottom(),
        "narrow stage must wrap occupation below nickname: {nick:?} vs {occ:?}"
    );
    assert!(nick.right() <= vp.width && occ.right() <= vp.width);

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm05_duplicate_name_usage_delete_by_id_reloads_stable_and_save_failure_publishes_nothing(
    cx: &TestAppContext,
) {
    let root = test_root("dm05-knowledge-stable-id");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    // 1. Create two entries A & B with identical name and usage.
    let (id_a, id_b) = vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.personalization.update(cx, |ctrl, cx| {
                ctrl.knowledge_name().update(cx, |s, cx| {
                    s.set_value("Tone", window, cx);
                });
                ctrl.knowledge_usage().update(cx, |s, cx| {
                    s.set_value("Engineering", window, cx);
                });
                ctrl.knowledge_body().update(cx, |s, cx| {
                    s.set_value("Body for entry A", window, cx);
                });
                ctrl.commit_knowledge(cx);

                ctrl.knowledge_name().update(cx, |s, cx| {
                    s.set_value("Tone", window, cx);
                });
                ctrl.knowledge_usage().update(cx, |s, cx| {
                    s.set_value("Engineering", window, cx);
                });
                ctrl.knowledge_body().update(cx, |s, cx| {
                    s.set_value("Body for entry B", window, cx);
                });
                ctrl.commit_knowledge(cx);

                let items = ctrl.knowledge();
                assert_eq!(items.len(), 2);
                assert_ne!(items[0].id, "");
                assert_ne!(items[1].id, "");
                assert_ne!(items[0].id, items[1].id);
                (items[0].id.clone(), items[1].id.clone())
            })
        })
    });
    vcx.run_until_parked();

    // 2. Delete A by stable ID -> B's ID stays identical in memory AND after disk reload.
    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.personalization.update(cx, |ctrl, cx| {
                ctrl.remove_knowledge(&id_a, cx);
                assert_eq!(ctrl.knowledge().len(), 1);
                assert_eq!(ctrl.knowledge()[0].id, id_b);
                assert_eq!(ctrl.knowledge()[0].body, "Body for entry B");
            });
        });
    });
    vcx.run_until_parked();

    let reloaded = crate::persona::load_checked(&root);
    assert!(!reloaded.unknown_version && !reloaded.backfill_failed);
    assert_eq!(reloaded.profile.knowledge.len(), 1);
    assert_eq!(
        reloaded.profile.knowledge[0].id, id_b,
        "reloading profile.json after deleting A must preserve B's stable ID"
    );

    // 3. Save failure (simulated via unknown-version profile.json) MUST NOT mutate
    //    in-memory knowledge or publish a newly generated ID.
    let future_payload = r#"{"version":99,"nickname":"Future","knowledge":[]}"#;
    std::fs::write(root.join("profile.json"), future_payload).unwrap();
    vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.personalization.update(cx, |ctrl, cx| {
                let before_len = ctrl.knowledge().len();
                ctrl.knowledge_name().update(cx, |s, cx| {
                    s.set_value("Blocked Entry", window, cx);
                });
                ctrl.knowledge_body().update(cx, |s, cx| {
                    s.set_value("Must not publish", window, cx);
                });
                ctrl.commit_knowledge(cx);
                assert_eq!(
                    ctrl.knowledge().len(),
                    before_len,
                    "save failure must not mutate or publish newly generated knowledge ID"
                );
                let (seeds, bodies) = ctrl.knowledge_catalog_projection();
                assert!(
                    !seeds.iter().any(|s| s.name == "Blocked Entry"),
                    "save failure must not project unpersisted knowledge"
                );
                assert_eq!(bodies.len(), before_len);
            });
        });
    });
    assert_eq!(
        std::fs::read_to_string(root.join("profile.json")).unwrap(),
        future_payload,
        "unknown profile.json version must stay intact after rejected save"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn l2_unreadable_or_incompatible_profile_stays_read_only_and_import_never_emits_saved(
    cx: &TestAppContext,
) {
    let root = test_root("l2-profile-readonly-import");
    std::fs::create_dir_all(&root).unwrap();
    let malformed = "{broken-json-keep-intact";
    std::fs::write(root.join("profile.json"), malformed).unwrap();

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let notices =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::<&'static str>::new()));
    let notices_sub = std::rc::Rc::clone(&notices);
    let _sub = app.update(&mut vcx, |app, cx| {
        cx.subscribe(
            &app.personalization,
            move |_app, _, event: &crate::app::personalization::PersonalizationEvent, _| {
                if let crate::app::personalization::PersonalizationEvent::Notice(key) =
                    event
                {
                    notices_sub.borrow_mut().push(*key);
                }
            },
        )
    });

    vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.personalization.update(cx, |ctrl, cx| {
                ctrl.import_paste().update(cx, |s, cx| {
                    s.set_value("Nickname: Alice", window, cx);
                });
                let labels =
                    crate::app::personalization::controller::ImportLabels {
                        nickname: "Nickname".into(),
                        occupation: "Occupation".into(),
                        about: "About".into(),
                        instructions: "Instructions".into(),
                        none: "None".into(),
                    };
                ctrl.apply_import(&labels, cx);
                ctrl.touch_profile(cx);
            });
        });
    });
    vcx.run_until_parked();

    let emitted = notices.borrow().clone();
    assert!(
        !emitted.contains(&"more.import_saved"),
        "failed apply_import must NEVER emit more.import_saved; got {emitted:?}"
    );
    assert!(
        emitted.contains(&"notice.session_storage_failed"),
        "failed apply_import/touch_profile must emit notice.session_storage_failed; got {emitted:?}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("profile.json")).unwrap(),
        malformed,
        "malformed profile.json must be preserved intact on disk"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
