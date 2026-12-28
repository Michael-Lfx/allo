use crate::app::{
    FlowyApp, Screen,
    state::{ActiveDialog, LegalDoc, LoginPhase, LoginStep},
    test_support::{
        assert_selector_centered, open_sized_app, settle_frames, test_root,
    },
};
use crate::session::SessionStore;
use flowy_ui::{ControlSize, ModalSize};
use gpui::{TestAppContext, px};
use gpui_kit::test::TestQueryExt as _;

#[gpui::test]
fn login_legal_modal_centers_with_24px_inset_and_closes_cleanly(
    cx: &mut TestAppContext,
) {
    let root = test_root("login-modal");
    let (app, vcx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    vcx.run_until_parked();

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            assert_eq!(app.screen, Screen::Login);
            app.active_dialog = ActiveDialog::Legal(LegalDoc::Terms);
            cx.notify();
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "legal-dialog",
        ModalSize::Medium.max_width(),
    );

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.close_legal(cx);
            assert_eq!(app.active_dialog, ActiveDialog::None);
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn otp_is_locked_while_verifying_and_login_buttons_match_large_control_height(
    cx: &TestAppContext,
) {
    let root = test_root("login-otp-lock");
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    let (send_label, resend_label, expected_large_h) =
        app.update(&mut vcx, |app, _cx| {
            assert_eq!(app.screen, Screen::Login);
            (
                app.t("login.send_code"),
                app.t("login.resend_code"),
                app.theme.control_height(ControlSize::Large),
            )
        });
    settle_frames(&mut vcx);

    let sign_in_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&send_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("sign-in button visible")
            .bounds()
    });
    assert_eq!(sign_in_bounds.size.height, expected_large_h);
    assert!(
        sign_in_bounds.size.width >= px(280.),
        "form CTA crushed at 900x640: {sign_in_bounds:?}"
    );

    app.update(&mut vcx, |app, cx| {
        let code = app.auth.update(cx, |auth, _| {
            auth.set_otp_state_for_test(
                LoginStep::Otp,
                LoginPhase::Idle,
                0,
                Some("req-1".into()),
                "123456".into(),
            );
            auth.code().clone()
        });
        app.set_input_text(&code, "123456", cx);
        cx.notify();
    });
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("otp-editable").is_some());
    assert!(vcx.debug_bounds("otp-locked").is_none());

    let resend_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&resend_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("resend button visible")
            .bounds()
    });
    assert_eq!(resend_bounds.size.height, expected_large_h);

    vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.auth.update(cx, |auth, cx| {
                auth.set_phase_for_test(LoginPhase::Verifying);
                let code = auth.code().clone();
                code.update(cx, |state, cx| {
                    state.set_value("123456", window, cx);
                });
            });
            cx.notify();
        });
    });
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("otp-locked").is_some());
    assert!(vcx.debug_bounds("otp-editable").is_none());

    vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let (before_gen, before_attempted, code) = {
                let auth = app.auth.read(cx);
                (
                    auth.generation_for_test(),
                    auth.attempted_code_for_test().to_owned(),
                    auth.code().clone(),
                )
            };
            code.update(cx, |state, cx| {
                state.set_value("999999abc", window, cx);
            });
            app.on_otp_changed(cx);
            let auth = app.auth.read(cx);
            assert_eq!(auth.generation_for_test(), before_gen);
            assert_eq!(auth.attempted_code_for_test(), before_attempted);
            assert_eq!(auth.code().read(cx).value(), "999999abc");
        });
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn sign_out_pauses_enabled_automations_so_relogin_does_not_auto_revive(
    cx: &TestAppContext,
) {
    let root = test_root("sign-out-pauses-auto");
    let store = SessionStore::new(root.clone());
    store
        .save(&crate::session::Session {
            access_token: "jwt-account-a".into(),
            email: "a@example.com".into(),
            display_name: "Alice".into(),
            user_id: Some(101),
        })
        .unwrap();
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    let auto_id = app.update(&mut vcx, |app, cx| {
        let router_id = app
            .studio
            .read(cx)
            .agent
            .create_router_session()
            .expect("create router session");
        let service = app
            .automations
            .read(cx)
            .service()
            .expect("automation service running")
            .clone();
        let created = service
            .create(
                &router_id,
                flowy_automation::AutomationInput {
                    title: "Daily Brief".into(),
                    action: flowy_automation::Action::Reminder {
                        text: "Ping".into(),
                    },
                    trigger: flowy_automation::schedule::TriggerSpec::Calendar(
                        flowy_automation::schedule::CalendarRule {
                            time_zone: "Etc/UTC".parse().unwrap(),
                            local_time: chrono::NaiveTime::from_hms_opt(
                                9, 0, 0,
                            )
                            .unwrap(),
                            frequency: flowy_automation::schedule::CalendarFrequency::Daily,
                        },
                    ),
                    access: flowy_automation::Access::Read,
                },
            )
            .expect("create automation");
        assert!(created.enabled, "new reminder automation starts enabled");
        assert!(created.owner_key.is_some());
        app.sign_out(cx);
        created.id
    });
    vcx.run_until_parked();

    app.read_with(&vcx, |app, cx| {
        let service = app
            .automations
            .read(cx)
            .service()
            .expect("automation service still open");
        let persisted = service
            .list()
            .expect("list automations")
            .into_iter()
            .find(|item| item.id == auto_id)
            .expect("automation remains stored locally");
        assert!(
            !persisted.enabled,
            "sign_out must pause enabled automations so re-login never auto-revives them"
        );
    });

    // Re-signing in via `A -> B -> A` advances monotonic service_epoch, keeps
    // local data on disk, keeps prior automations paused, and rejects stale
    // epoch-1 cloud catalog events in epoch 3+.
    let (epoch_before_b, catalog_gen_before_b, session_id_on_disk) = app
        .read_with(&vcx, |app, cx| {
            let sid = app
                .studio
                .read(cx)
                .agent
                .list_sessions()
                .first()
                .map(|s| s.id.clone())
                .expect("local session preserved on disk across sign-out");
            (
                app.service_epoch,
                app.cloud_sync.read(cx).catalog_generation(),
                sid,
            )
        });

    let session_b = crate::session::Session {
        access_token: "jwt-account-b".into(),
        email: "b@example.com".into(),
        display_name: "Bob".into(),
        user_id: Some(202),
    };
    let session_a_again = crate::session::Session {
        access_token: "jwt-account-a".into(),
        email: "a@example.com".into(),
        display_name: "Alice".into(),
        user_id: Some(101),
    };

    app.update(&mut vcx, |app, cx| {
        app.auth.update(cx, |auth, _| {
            auth.set_session_for_test(Some(session_b.clone()));
        });
        app.on_auth_event(
            &crate::app::auth::AuthEvent::SignedIn(session_b),
            cx,
        );
    });
    vcx.run_until_parked();

    let epoch_b = app.read_with(&vcx, |app, _| app.service_epoch);
    assert!(epoch_b > epoch_before_b);
    app.read_with(&vcx, |app, cx| {
        let service = app.automations.read(cx).service().unwrap();
        // Account B has its own store. It must not see even the revoked A task.
        assert!(matches!(
            service.get(auto_id),
            Err(flowy_automation::ServiceError::NotFound)
        ));
        assert!(
            service
                .list()
                .unwrap()
                .iter()
                .all(|task| task.id != auto_id)
        );
        assert!(service.resume(auto_id).is_err());
        assert!(service.retry_run(auto_id).is_err());
    });

    app.update(&mut vcx, |app, cx| {
        app.auth.update(cx, |auth, _| {
            auth.set_session_for_test(Some(session_a_again.clone()));
        });
        app.on_auth_event(
            &crate::app::auth::AuthEvent::SignedIn(session_a_again),
            cx,
        );
    });
    vcx.run_until_parked();

    app.update(&mut vcx, |app, cx| {
        assert!(
            app.service_epoch > epoch_b,
            "A -> B -> A switch must strictly advance runtime service_epoch"
        );
        // Late epoch-1 CloudSyncEvent carrying Account A's old token + old
        // generation MUST be rejected in epoch 3 despite identical access_token!
        app.on_cloud_sync_event(
            &crate::app::runtime::cloud_sync::CloudSyncEvent::CatalogLoaded {
                generation: catalog_gen_before_b,
                expected_token: "jwt-account-a".into(),
                effective_tier: 2,
                plan: flowy_agent::Plan::Pro,
                models: vec![flowy_agent::CatalogModel::default()],
                model_account: "stale-epoch1-a".into(),
            },
            cx,
        );
        assert_eq!(
            app.cloud_sync.read(cx).effective_tier(),
            0,
            "stale epoch-1 catalog callback must be rejected in epoch 3 (A -> B -> A)"
        );
        // Local session remains preserved on disk across A -> B -> A.
        assert!(
            app.studio
                .read(cx)
                .agent
                .list_sessions()
                .iter()
                .any(|s| s.id == session_id_on_disk),
            "local sessions must remain intact across sign-out and A -> B -> A"
        );
        // Automation remains paused (never auto-revived by re-login).
        let service = app
            .automations
            .read(cx)
            .service()
            .expect("automation service");
        let persisted = service
            .list()
            .expect("list automations")
            .into_iter()
            .find(|item| item.id == auto_id)
            .expect("automation still present");
        assert!(persisted.grant.is_none());
        assert!(service.resume(auto_id).is_err());
        assert!(service.retry_run(auto_id).is_err());
        assert!(
            !persisted.enabled,
            "re-signing into Account A (A -> B -> A) must NOT auto-revive paused automations"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn l2_cold_boot_flowy_app_starts_destination_unverified_and_local_engine_key_rotation_triggers_dm08(
    cx: &TestAppContext,
) {
    let root = test_root("l2-cold-boot-and-local-rotation");
    let store = SessionStore::new(root.clone());
    store
        .save(&crate::session::Session {
            access_token: "jwt-account-a".into(),
            email: "a@example.com".into(),
            display_name: "Alice".into(),
            user_id: Some(101),
        })
        .unwrap();
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    // 1. Fix #1: Cold-boot `FlowyApp` MUST start in `DestinationUnverified`
    //    (NOT permissive `Unconfigured`) and block existing sessions & unbound
    //    deferred accepts until a verified route is configured.
    let sid = app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        assert!(
            !agent.can_send_new_session_route(),
            "cold-boot FlowyApp must start fail-closed (DestinationUnverified)"
        );
        let sid = agent.create_router_session().expect("create session");
        assert_eq!(
            agent.session_route_status(&sid),
            flowy_agent::SessionRouteStatus::DestinationUnverified
        );
        assert_eq!(
            agent.accept_deferred_router(&sid, "blocked before verified route"),
            Err("notice.route_identity_unverified")
        );
        app.studio.update(cx, |panel, cx| {
            panel.open_session(&sid, cx);
            panel.catalog_loading = false;
            panel.cloud_ready = false;
            panel.fill_prompt("blocked on cold boot", cx);
            panel.send_prompt(cx);
            assert_eq!(panel.notice, Some("notice.route_identity_unverified"));
        });
        sid
    });

    // 2. Fix #2: Same-`base_url` local-engine credential rotation via
    //    `apply_selected_tier` MUST NOT short-circuit on `base_url` equality;
    //    it must update `active_route` and require DM-08 confirmation.
    let route_key_1 = flowy_agent::LlmConfig {
        provider: "openai".into(),
        base_url: "http://127.0.0.1:18080/v1".into(),
        model: "local-test-model".into(),
        api_key: Some("local-secret-v1".into()),
        ..flowy_agent::LlmConfig::default()
    };
    let route_key_2 = flowy_agent::LlmConfig {
        provider: "openai".into(),
        base_url: "http://127.0.0.1:18080/v1".into(),
        model: "local-test-model".into(),
        api_key: Some("local-secret-v2".into()),
        ..flowy_agent::LlmConfig::default()
    };
    app.update(&mut vcx, |app, cx| {
        app.prefs.model = flowy_agent::Model::Local;
        app.local_engine.update(cx, |rt, _| {
            rt.set_ready_route_for_test(Some(route_key_1.clone()));
        });
        app.apply_selected_tier(cx);
        let agent = app.studio.read(cx).agent.clone();
        assert_eq!(
            agent.current_config().api_key.as_deref(),
            Some("local-secret-v1")
        );
        // Confirm `sid` under v1 so `sid` is allowed on v1.
        let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation: confirm_v1,
            ..
        } = agent.session_route_status(&sid)
        else {
            panic!("expected ConfirmationRequired under local engine v1");
        };
        let _ = agent
            .confirm_session_route(&confirm_v1)
            .expect("confirm v1");
        assert!(matches!(
            agent.session_route_status(&sid),
            flowy_agent::SessionRouteStatus::Confirmed { .. }
        ));

        // Rotate ONLY `api_key` on the EXACT same `base_url` and call `apply_selected_tier`.
        app.local_engine.update(cx, |rt, _| {
            rt.set_ready_route_for_test(Some(route_key_2.clone()));
        });
        app.apply_selected_tier(cx);
        assert_eq!(
            agent.current_config().api_key.as_deref(),
            Some("local-secret-v2"),
            "apply_selected_tier must not short-circuit on base_url when api_key rotates"
        );
        assert!(
            matches!(
                agent.session_route_status(&sid),
                flowy_agent::SessionRouteStatus::ConfirmationRequired { .. }
            ),
            "same-endpoint local-engine api_key rotation must trigger DM-08 ConfirmationRequired"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn codex_r2_select_tier_install_failure_preserves_route_config_and_ui_consistency_until_retry(
    cx: &TestAppContext,
) {
    let root = test_root("codex-r2-tier-apply-atomic");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    app.update(&mut vcx, |app, cx| {
        // Inject session after construction so startup never launches an
        // async catalog fetch that keeps `catalog_loading == true`.
        app.auth.update(cx, |auth, _| {
            auth.set_session_for_test(Some(crate::session::Session {
                access_token: "jwt-account-a".into(),
                email: "a@example.com".into(),
                display_name: "Alice".into(),
                user_id: Some(101),
            }));
        });
        app.cloud_sync.update(cx, |rt, _| rt.set_effective_tier(0));
        let catalog_model = |endpoint: &str| flowy_agent::CatalogModel {
            id: "AIPC-deepseek-v4.1-flash".into(),
            name: "DeepSeek V4.1 Flash".into(),
            endpoint: endpoint.into(),
            ..flowy_agent::CatalogModel::default()
        };
        app.studio.update(cx, |panel, _| {
            panel.catalog.replace(vec![catalog_model(
                "https://server.flowyaipc.com/claw/v1-lite",
            )]);
        });

        // 1. Apply the default Lite tier as a free account after catalog load.
        assert_eq!(app.prefs.model, flowy_agent::Model::Lite);
        app.apply_selected_tier(cx);
        let agent = app.studio.read(cx).agent.clone();
        assert_eq!(agent.current_config().model, "AIPC-deepseek-v4.1-flash");
        assert_eq!(
            agent.current_config().base_url,
            "https://server.flowyaipc.com/claw/v1-lite"
        );
        assert_eq!(app.prefs.model, flowy_agent::Model::Lite);
        assert!(app.studio.read(cx).cloud_ready);
        assert_eq!(app.studio.read(cx).model, flowy_agent::Model::Lite);

        let sid = agent.create_router_session().expect("create router");
        let lite_status = agent.session_route_status(&sid);
        let flowy_agent::SessionRouteStatus::NewSession {
            route_key: lite_route_key,
        } = lite_status.clone()
        else {
            panic!("expected NewSession on Lite route, got {lite_status:?}");
        };
        let epoch_before_fail = agent.service_epoch();

        // 2. Lite and Standard share a model. Simulate a catalog endpoint
        //    change so a failed upgrade still tests a distinct route key.
        app.cloud_sync.update(cx, |rt, _| rt.set_effective_tier(1));
        app.studio.update(cx, |panel, _| {
            panel.catalog.replace(vec![catalog_model(
                "https://server.flowyaipc.com/claw/v1-std",
            )]);
        });
        agent.set_load_failed_for_test(true);
        app.select_cloud_tier(flowy_agent::Model::Standard, cx);

        // Agent config, route status, and service_epoch MUST remain strictly
        // consistent on Lite (NEVER new Standard route + old Lite config!).
        assert_eq!(agent.current_config().model, "AIPC-deepseek-v4.1-flash");
        assert_eq!(
            agent.current_config().base_url,
            "https://server.flowyaipc.com/claw/v1-lite"
        );
        assert_eq!(
            agent.session_route_status(&sid),
            flowy_agent::SessionRouteStatus::NewSession {
                route_key: lite_route_key.clone(),
            },
            "failed tier apply must keep old route matching old config"
        );
        assert_eq!(agent.service_epoch(), epoch_before_fail);
        assert_eq!(app.prefs.model, flowy_agent::Model::Lite);
        let panel = app.studio.read(cx);
        assert_eq!(panel.model, flowy_agent::Model::Lite);
        assert!(!panel.cloud_ready);
        assert_eq!(panel.notice, Some("notice.session_storage_failed"));
        assert!(
            panel
                .tiers
                .iter()
                .any(|t| t.tier == flowy_agent::Model::Lite && t.selected),
            "tier chips must keep previous Lite selection on failure"
        );
        assert!(
            panel
                .tiers
                .iter()
                .all(|t| t.tier != flowy_agent::Model::Standard || !t.selected),
            "failed Standard tier must NOT appear selected"
        );

        // 3. Clear failure and retry Standard -> BOTH config + route switch
        //    atomically and UI recovers cleanly.
        agent.set_load_failed_for_test(false);
        app.select_cloud_tier(flowy_agent::Model::Standard, cx);
        assert_eq!(agent.current_config().model, "AIPC-deepseek-v4.1-flash");
        assert_eq!(
            agent.current_config().base_url,
            "https://server.flowyaipc.com/claw/v1-std"
        );
        assert!(agent.service_epoch() > epoch_before_fail);
        let std_status = agent.session_route_status(&sid);
        assert!(
            matches!(
                std_status,
                flowy_agent::SessionRouteStatus::ConfirmationRequired {
                    ref confirmation,
                    ..
                } if confirmation.current_route_key != lite_route_key
            ),
            "successful retry must publish new Standard route alongside Standard config: {std_status:?}"
        );
        assert_eq!(app.prefs.model, flowy_agent::Model::Standard);
        let panel = app.studio.read(cx);
        assert_eq!(panel.model, flowy_agent::Model::Standard);
        assert!(panel.cloud_ready);
        assert_eq!(panel.notice, None);
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn t8a_switch_does_not_import_previous_accounts_runs(cx: &TestAppContext) {
    check_account_run_recovery(cx, RunLogin::Switch);
}

#[gpui::test]
fn review_r1_cold_boot_after_session_save_does_not_import_foreign_runs(
    cx: &TestAppContext,
) {
    check_account_run_recovery(cx, RunLogin::ColdSwitch);
}

#[gpui::test]
fn review_r4_relogin_recovers_unpolled_own_run(cx: &TestAppContext) {
    check_account_run_recovery(cx, RunLogin::Same);
}

#[gpui::test]
fn review_r10_incomplete_profile_never_opens_an_email_automation_store(
    cx: &TestAppContext,
) {
    check_account_run_recovery(cx, RunLogin::Incomplete);
}

#[gpui::test]
fn review_r15_verified_title_survives_six_new_runs_and_inbox_reload(
    cx: &TestAppContext,
) {
    check_account_run_recovery(cx, RunLogin::Historical);
}

#[derive(Clone, Copy)]
enum RunLogin {
    Incomplete,
    Historical,
    Switch,
    ColdSwitch,
    Same,
}

fn check_account_run_recovery(cx: &TestAppContext, login: RunLogin) {
    use crate::notifications::{
        NotificationItem, NotificationStore, NotificationTab,
    };
    use flowy_automation::{
        Access, Action, AutomationInput, AutomationStore, Run, RunStatus,
        schedule::TriggerSpec,
    };
    use flowy_studio::AutomationView;

    let root = test_root("switch-run-inbox");
    let account = |id| crate::session::Session {
        access_token: format!("test-{id}"),
        email: format!("{id}@example.com"),
        display_name: format!("User {id}"),
        user_id: Some(id),
    };
    let a = account(101);
    let b = account(202);
    let store = NotificationStore::new(root.clone());
    for session in [&a, &b] {
        let key = crate::app::verified_account_key(session).unwrap();
        let _ = store.load_or_init(&key, 1);
    }
    SessionStore::new(root.clone()).save(&a).unwrap();
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    app.update(&mut vcx, |app, cx| {
        let owner = app.studio.read(cx).agent.create_router_session().unwrap();
        let service = app.automations.read(cx).service().unwrap().clone();
        let task = service
            .create_pending_in_scope(
                &owner,
                AutomationInput {
                    title: "A only".into(),
                    action: Action::Reminder {
                        text: "Private".into(),
                    },
                    trigger: TriggerSpec::Once {
                        scheduled_at_ms: 9_000_000_000_000,
                    },
                    access: Access::Read,
                },
                &serde_json::to_string(&flowy_agent::TurnScope::project(
                    None,
                    root.clone(),
                ))
                .unwrap(),
            )
            .unwrap();
        let db = AutomationStore::open(
            &crate::app::runtime::automation_runtime::automation_store_path(
                &root,
                crate::app::verified_account_key(&a).as_deref(),
            ),
        )
        .unwrap();
        db.bind_host(task.owner_key.as_deref().unwrap()).unwrap();
        let mut run = Run::started(task.id, 10);
        run.status = RunStatus::Succeeded;
        run.finished_at_ms = Some(11);
        db.save_run(&run).unwrap();
        let key = NotificationItem::automation_run_key(&run.id.to_string());
        let has_run = |app: &FlowyApp| {
            app.notifications
                .items(NotificationTab::All)
                .iter()
                .any(|item| item.event_key == key)
        };
        if matches!(login, RunLogin::Same) {
            // Finished in SQLite, but not yet observed by the polling loop.
            assert!(!has_run(app));
            app.sign_out(cx);
            app.auth.update(cx, |auth, _| {
                auth.set_session_for_test(Some(a.clone()));
            });
            app.on_auth_event(&super::AuthEvent::SignedIn(a), cx);
            assert!(has_run(app), "same-account re-login lost a completed run");
            assert_eq!(app.notifications.unread_count(), 1);
            return;
        }
        app.load_account_notifications(cx);
        assert!(has_run(app));
        if matches!(login, RunLogin::Incomplete) {
            let incomplete = crate::session::Session {user_id: None, ..a.clone()};
            let fallback = crate::disk::account_storage_key(None, &incomplete.email);
            let path = crate::app::runtime::automation_runtime::automation_store_path(&root, Some(&fallback));
            assert!(!flowy_core::fs::exists(&path).unwrap());
            // An inbox written by an older email-fallback build must stay
            // untouched until ownership can be established.
            let mut old = store.load_or_init(&fallback, 1);
            let item = app.notifications.items(NotificationTab::All).into_iter()
                .find(|item| item.event_key == key).unwrap().clone();
            assert!(old.ingest(item, false));
            store.save_if_dirty(&mut old).unwrap();
            let old_path = store.path_for_account(&fallback);
            let original = std::fs::read(&old_path).unwrap();
            app.auth.update(cx, |auth, _| auth.set_session_for_test(Some(incomplete.clone())));
            app.on_auth_event(&super::AuthEvent::SignedIn(incomplete), cx);
            assert!(!flowy_core::fs::exists(&path).unwrap(), "missing profile split a single account's tasks into an email store");
            assert!(app.automations.read(cx).service().is_none());
            assert!(!has_run(app));
            assert_eq!(app.visible_notification_count(cx), 0);
            app.activate_notification_by_key(&key, cx);
            app.mark_all_notifications_read(cx);
            assert_eq!(std::fs::read(&old_path).unwrap(), original);
            assert_eq!(app.automations.read(cx).test_page().view, AutomationView::List);
            app.auth.update(cx, |auth, _| auth.set_session_for_test(Some(a.clone())));
            app.on_auth_event(&super::AuthEvent::SignedIn(a), cx);
            assert!(has_run(app));
            let restored = app.automations.read(cx).service().unwrap();
            assert_eq!(restored.get(task.id).unwrap().title, task.title);
            assert_eq!(restored.run(run.id).unwrap(), Some(run));
            return;
        }
        if matches!(login, RunLogin::Historical) {
            for i in 1..=6 {
                let mut later = Run::started(task.id, 10 + i * 10);
                later.status = RunStatus::Succeeded;
                later.finished_at_ms = Some(11 + i * 10);
                db.save_run(&later).unwrap();
            }
            app.load_account_notifications(cx);
            let items = app.notification_items_for_display(NotificationTab::All, cx);
            // 1 already-persisted notification plus the most recent 5.
            // The unseen intervening run must not be backfilled here.
            assert_eq!(items.iter().filter(|i| i.kind == crate::notifications::NotificationKind::AutomationFinished).count(), 6);
            let item = items.iter().find(|item| item.event_key == key).unwrap();
            assert!(!item.read);
            assert_eq!(item.title, task.title);
            app.activate_notification_by_key(&key, cx);
            assert_eq!(app.automations.read(cx).test_page().view, AutomationView::Run(run.id));
            assert_eq!(app.notifications.unread_count(), 5);
            return;
        }
        if matches!(login, RunLogin::ColdSwitch) {
            // A crash after auth persistence leaves B's older notification file intact.
            let sessions = SessionStore::new(root.clone());
            sessions.save(&b).unwrap();
            app.stop_automation_runtime(cx);
            app.auth.update(cx, |auth, _| {
                auth.set_session_for_test(sessions.load());
            });
            app.start_automation(cx);
            app.load_account_notifications(cx);
            assert!(!has_run(app), "B imported A's result on cold startup");
            assert!(
                app.automations
                    .read(cx)
                    .service()
                    .unwrap()
                    .run(run.id)
                    .unwrap()
                    .is_none()
            );
            return;
        }
        app.activate_notification_by_key(&key, cx);
        assert_eq!(
            app.automations.read(cx).test_page().view,
            AutomationView::Run(run.id)
        );

        app.auth
            .update(cx, |auth, _| auth.set_session_for_test(Some(b.clone())));
        app.on_auth_event(&super::AuthEvent::SignedIn(b), cx);
        assert!(!has_run(app));
        app.load_account_notifications(cx);
        assert!(!has_run(app));
        app.activate_notification_by_key(&key, cx);
        assert_eq!(
            app.automations.read(cx).test_page().view,
            AutomationView::List
        );
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

fn pending_profile() -> crate::session::Session {
    crate::session::Session {
        email: "local@example.test".into(),
        display_name: "Local".into(),
        user_id: None,
        access_token: "profile-retry-test".into(),
    }
}

#[test]
fn review_r19_profile_and_account_bound_to_origin() {
    const PARENT: &str = "FLOWY_TEST_ORIGIN_868";
    let user = crate::session::Session {
        user_id: Some(42),
        ..pending_profile()
    };
    if let Some(root) = std::env::var_os(PARENT) {
        let store = SessionStore::new(root.into());
        let key = crate::app::verified_account_key(&user).unwrap();
        assert_ne!(key, std::env::var("FLOWY_TEST_PARENT_KEY_868").unwrap());
        assert_ne!(
            key,
            crate::disk::account_storage_key(Some(42), &user.email)
        );
        assert!(
            store.load().is_none(),
            "different origin reused a bearer token"
        );
        return;
    }
    let root = test_root("origin-868");
    assert_ne!(
        crate::app::verified_account_key(&user).unwrap(),
        crate::disk::account_storage_key(Some(42), &user.email),
        "an unmarked legacy partition cannot establish the original issuer"
    );
    let store = SessionStore::new(root.clone());
    store.save(&user).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "app::auth::tests::review_r19_profile_and_account_bound_to_origin",
        ])
        .env("FLOWY_API_BASE_URL", "https://other.example.test/claw")
        .env(
            "FLOWY_TEST_PARENT_KEY_868",
            crate::app::verified_account_key(&user).unwrap(),
        )
        .env(PARENT, &root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(store.load(), Some(user));
    std::fs::remove_dir_all(root).unwrap();
}

#[gpui::test]
fn review_r17_incomplete_session_recovers_from_transient_me_error(
    cx: &TestAppContext,
) {
    use std::io::{Read, Write};
    use std::time::Duration;
    const CHILD: &str = "FLOWY_TEST_ME_868";
    if std::env::var_os(CHILD).is_some() {
        let root = test_root("me-868");
        let store = SessionStore::new(root.clone());
        store.save(&pending_profile()).unwrap();
        let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
        let deadline = std::time::Instant::now()
            + flowy_core::test_wait_timeout(Duration::from_secs(12));
        while std::time::Instant::now() < deadline {
            vcx.executor().advance_clock(Duration::from_millis(100));
            vcx.run_until_parked();
            if store.load().unwrap().user_id == Some(42) {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(store.load().unwrap().user_id, Some(42));
        app.update(&mut vcx, |app, cx| {
            assert_eq!(app.auth.read(cx).session().unwrap().user_id, Some(42));
            assert!(app.automations.read(cx).service().is_some());
        });
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "app::auth::tests::review_r17_incomplete_session_recovers_from_transient_me_error"])
        .env("FLOWY_API_BASE_URL", format!("http://{}", listener.local_addr().unwrap()))
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env(CHILD, "1")
        .spawn().unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut attempts = 0;
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(Duration::from_secs(45));
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("profile recovery timed out");
        }
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut buf = [0; 4096];
        let mut size = 0;
        while size < buf.len()
            && !buf[..size].windows(4).any(|w| w == b"\r\n\r\n")
        {
            let Ok(n) = stream.read(&mut buf[size..]) else {
                break;
            };
            if n == 0 {
                break;
            }
            size += n;
        }
        let request =
            String::from_utf8_lossy(&buf[..size]).to_ascii_lowercase();
        if request.starts_with("get /user/me ")
            && request.contains("bearer profile-retry-test")
        {
            attempts += 1;
        }
        let body = if attempts >= 2 && request.starts_with("get /user/me ") {
            r#"{"code":200,"msg":"ok","data":{"id":42}}"#
        } else {
            r#"{"code":503,"msg":"temporary"}"#
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
    }
    assert!(child.wait().unwrap().success());
    assert_eq!(attempts, 2);
}
