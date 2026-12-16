use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use flowy_agent::memory::{
    CreateItemInput, CreateSubjectInput, MemoryCategory, MemoryService,
    SubjectKind,
};
use flowy_agent::{ChatLine, ServiceRouteDescriptor};
use flowy_composer::{
    ComposerDraftStore, ComposerSurfaceMode, MemoryPreviewDraft,
};
use gpui::{
    AppContext as _, Bounds, Entity, TestAppContext, VisualTestContext,
    WindowBounds, WindowOptions, px, size,
};

use super::super::*;
use super::dialogue_memory_preview::{block_on_memory, wait_until};
use super::ui0b_work_revision::{
    draw_settled, install_revision_recorder, ok_dispatch,
    seed_two_revisable_works, tray_len, wait_ready,
};
use crate::dialogue_memory::DialogueMemoryEvent;

fn open_ab_panel(
    cx: &TestAppContext,
    tag: &str,
) -> (
    Entity<StudioPanel>,
    VisualTestContext,
    PathBuf,
    MemoryService,
) {
    let root = crate::test_support::temp_test_path(&format!("ui0-ab-{tag}"));
    seed_two_revisable_works(&root);
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory service");
    let slot: Rc<RefCell<Option<Entity<StudioPanel>>>> =
        Rc::new(RefCell::new(None));
    let slot_capture = Rc::clone(&slot);
    let mut win_slot = None;
    let store_root = root.clone();
    let mem_clone = memory.clone();
    cx.update(|cx| {
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(
                        Bounds::centered(None, size(px(1240.), px(820.)), cx),
                    )),
                    ..WindowOptions::default()
                },
                move |window, cx| {
                    let ui = UiContext::new(
                        flowy_ui::ThemeOptions::default(),
                        false,
                        cx,
                    );
                    let entity = cx.new(|cx| {
                        let mut panel = StudioPanel::new(
                            crate::test_support::test_studio_config(store_root),
                            ui,
                            window,
                            cx,
                        );
                        panel.cloud_ready = true;
                        panel.set_memory_service(Some(mem_clone), false, cx);
                        panel
                    });
                    *slot_capture.borrow_mut() = Some(entity.clone());
                    entity
                },
            )
            .expect("open studio window");
        win_slot = Some(handle);
    });
    let panel = slot.borrow_mut().take().expect("panel");
    let mut vcx = VisualTestContext::from_window(win_slot.unwrap().into(), cx);
    wait_ready(&panel, &mut vcx);
    panel.update(&mut vcx, |panel, cx| {
        panel.sync_dialogue_memory_context(false, cx);
    });
    (panel, vcx, root, memory)
}

fn route(subject: &str) -> ServiceRouteDescriptor {
    ServiceRouteDescriptor {
        channel: "flowy_cloud".into(),
        issuer: "https://issuer.example.com".into(),
        service: "flowy".into(),
        endpoint: "http://127.0.0.1:9/v1".into(),
        verified_subject: Some(subject.into()),
        billing_identity: "jwt".into(),
        credential_ref_version: None,
    }
}

#[gpui::test]
fn ab_memory_work_isolation_fifo_and_plain_send_boundary(cx: &TestAppContext) {
    let (panel, mut vcx, root, memory) = open_ab_panel(cx, "mem-work-iso");
    let (calls, senders) = install_revision_recorder(&panel, &mut vcx);

    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "Alpha Project".into(),
        contact_org: None,
    }))
    .unwrap();
    let item_a1 = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_a.id.clone(),
        matter_id: Some(matter_a.id.clone()),
        category: MemoryCategory::Redline,
        title: "Alpha secret".into(),
        body: "CLIENT_SECRET_9911".into(),
    }))
    .unwrap();
    let item_a2 = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_a.id.clone(),
        matter_id: Some(matter_a.id.clone()),
        category: MemoryCategory::Fact,
        title: "Alpha date".into(),
        body: "SHIP_DATE_2027".into(),
    }))
    .unwrap();

    let other_root = panel.update(&mut vcx, |p, cx| {
        let other = p.agent.create_router_session().expect("create other root");
        block_on_memory(p.agent.bind_session_matter(
            &memory,
            "r-rev",
            Some(matter_a.id.clone()),
        ))
        .unwrap();
        p.open_session("r-rev", cx);
        p.surface = StudioSurface::Chat;
        p.sync_dialogue_memory_context(false, cx);
        other
    });
    wait_until(&mut vcx, "matter A verified", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });

    // Rapid back-to-back FIFO multi-select on Router must keep both items.
    panel.update(&mut vcx, |p, cx| {
        p.open_popover(ActivePopover::MemoryPicker);
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "picker ready", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_a1.id,
                item_a1.row_rev,
                true,
                false,
                0,
                cx,
            );
            dm.test_select_candidate(
                &item_a2.id,
                item_a2.row_rev,
                true,
                false,
                1,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "both FIFO selections landed", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 2
        })
    });

    // Seed Router text + attachment alongside memory preview, then enter Work.
    let router_file = root.join("router-ref.txt");
    std::fs::write(&router_file, "ref").unwrap();
    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("Router draft", cx);
        p.insert_local_file_and_focus(router_file, cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
    });
    draw_settled(&mut vcx);

    // Work stage clears transient memory preview, hides memory/matter triggers,
    // and drops late async AddPreviewItem events.
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(p.composer.read(cx).memory_preview_entries().len(), 0);
        assert_eq!(tray_len(p, cx), 0);
    });
    assert!(
        vcx.debug_bounds("composer-memory-trigger").is_none(),
        "Work stage must hide composer memory picker trigger"
    );
    assert!(
        vcx.debug_bounds(crate::dialogue_memory::MATTER_SELECTOR_ANCHOR_ID)
            .is_none(),
        "Work stage must hide Router matter selector trigger"
    );
    panel.update(&mut vcx, |p, cx| {
        p.handle_dialogue_memory_event(
            DialogueMemoryEvent::AddPreviewItem {
                seq: 99,
                draft: MemoryPreviewDraft {
                    item_id: item_a1.id.clone(),
                    row_rev: item_a1.row_rev,
                    scope_label: "Alpha".into(),
                    is_matter_scoped: true,
                    title: item_a1.title.clone(),
                    body: item_a1.body.clone(),
                },
            },
            cx,
        );
    });
    assert_eq!(
        panel.read_with(&vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len()
        }),
        0,
        "late AddPreviewItem must be dropped while Work stage is active"
    );

    // Submit Work revision: payload must carry zero memory content.
    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("Revise W1 only", cx);
        p.send_prompt(cx);
    });
    draw_settled(&mut vcx);
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].body, "Revise W1 only");
        assert!(!recorded[0].body.contains(&item_a1.id));
        assert!(!recorded[0].body.contains("CLIENT_SECRET_9911"));
        drop(recorded);
    }

    // Return to Router: draft & attachment restored, memory preview follows
    // transient contract (clean), matter binding preserved, trigger back.
    panel.update(&mut vcx, StudioPanel::return_to_router_stage);
    draw_settled(&mut vcx);
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(super::visible_prompt(p, cx), "Router draft");
        assert_eq!(tray_len(p, cx), 1);
        assert_eq!(p.composer.read(cx).memory_preview_entries().len(), 0);
        assert_eq!(
            p.agent.session_matter_id("r-rev").as_deref(),
            Some(matter_a.id.as_str())
        );
    });
    assert!(vcx.debug_bounds("composer-memory-trigger").is_some());

    // Select item_a2 on Router, then settle W1 Accepted in background:
    // Router's draft, attachment, AND memory preview must stay untouched,
    // while W1's accepted draft is wiped from disk.
    panel.update(&mut vcx, |p, cx| {
        p.composer.update(cx, |c, cx| {
            let _ = c.add_memory_preview(
                MemoryPreviewDraft {
                    item_id: item_a2.id.clone(),
                    row_rev: item_a2.row_rev,
                    scope_label: "Alpha".into(),
                    is_matter_scoped: true,
                    title: item_a2.title.clone(),
                    body: item_a2.body.clone(),
                },
                cx,
            );
        });
    });
    draw_settled(&mut vcx);
    let tx = senders.lock().unwrap().remove(0);
    tx.resolve(Ok(ok_dispatch("w-ok", "rcpt-ab-1")));
    draw_settled(&mut vcx);
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(super::visible_prompt(p, cx), "Router draft");
        assert_eq!(tray_len(p, cx), 1);
        assert_eq!(p.composer.read(cx).memory_preview_entries().len(), 1);
        assert_eq!(
            p.composer.read(cx).memory_preview_entries()[0].item_id,
            item_a2.id
        );
    });
    let w1_key = crate::work_stage::work_draft_key("r-rev", "w-ok");
    let (store, _) = ComposerDraftStore::load(&root);
    assert!(store.chat_draft_for(&w1_key).is_none());

    // Plain send with active memory preview must not leak memory into history.
    panel.update(&mut vcx, StudioPanel::send_prompt);
    draw_settled(&mut vcx);
    panel.read_with(&vcx, |p, _| {
        let history = p.agent.chat_history();
        let has_user = history.rows.iter().any(|line| {
            matches!(line, ChatLine::User { text, .. } if text == "Router draft")
        });
        assert!(has_user, "plain send must record user message");
        for line in &history.rows {
            let serialized = format!("{line:?}");
            assert!(!serialized.contains(&item_a2.id));
            assert!(!serialized.contains("SHIP_DATE_2027"));
        }
    });

    // Switching root & signing out leave zero stale memory preview.
    panel.update(&mut vcx, |p, cx| {
        p.composer.update(cx, |c, cx| {
            let _ = c.add_memory_preview(
                MemoryPreviewDraft {
                    item_id: item_a2.id.clone(),
                    row_rev: item_a2.row_rev,
                    scope_label: "Alpha".into(),
                    is_matter_scoped: true,
                    title: item_a2.title.clone(),
                    body: item_a2.body.clone(),
                },
                cx,
            );
        });
        p.open_session(&other_root, cx);
    });
    draw_settled(&mut vcx);
    assert_eq!(
        panel.read_with(&vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len()
        }),
        0
    );

    drop(panel);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ab_unbound_home_queued_attachment_and_surface_flip_epoch(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, _memory) = open_ab_panel(cx, "home-queue");

    // Seed an existing __home__ recovery draft on disk.
    panel.update(&mut vcx, |p, cx| {
        p.composer.update(cx, |c, _| {
            c.sync_draft_context(ComposerSurfaceMode::HomeDraft, None);
            c.host_mut().record_draft_edit(
                &flowy_ui::InputContent::new("Keep prior home draft"),
                None,
            );
            c.host_mut().flush_drafts();
        });
        p.new_task(cx);
    });
    draw_settled(&mut vcx);

    // 1. Empty Home Fresh Desk -> session switch must preserve __home__.
    panel.update(&mut vcx, |p, cx| {
        p.open_session("r-rev", cx);
    });
    draw_settled(&mut vcx);
    assert_eq!(
        ComposerDraftStore::load(&root)
            .0
            .recoverable_home_draft()
            .map(|s| s.text.as_str()),
        Some("Keep prior home draft")
    );

    // 2. Unbound Home with queued missing/invalid file -> switch preserves __home__.
    let missing = root.join("missing-home-file.txt");
    panel.update(&mut vcx, |p, cx| {
        p.new_task(cx);
        p.insert_local_file_and_focus(missing, cx);
        p.open_session("r-rev", cx);
    });
    draw_settled(&mut vcx);
    assert_eq!(
        ComposerDraftStore::load(&root)
            .0
            .recoverable_home_draft()
            .map(|s| s.text.as_str()),
        Some("Keep prior home draft")
    );
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);

    // 3. Unbound Home with queued valid attachment + workspace @note.md in same
    // update persists to __home__ without spuriously bumping surface_flip_epoch
    // during stash and without leaking into the target session.
    let ws = root.join("home-ws");
    std::fs::create_dir_all(&ws).unwrap();
    let note = ws.join("note.md");
    std::fs::write(&note, "hello").unwrap();
    let ext = root.join("home-doc.txt");
    std::fs::write(&ext, "doc").unwrap();
    panel.update(&mut vcx, StudioPanel::new_task);
    draw_settled(&mut vcx);
    let epoch_before = panel.read_with(&vcx, |p, cx| {
        p.composer.read(cx).host().surface_flip_epoch()
    });
    let epoch_after_stash = panel.update(&mut vcx, |p, cx| {
        p.apply_draft_workspace(Some(ws));
        p.fill_prompt("Home note", cx);
        p.insert_local_file_and_focus(ext, cx);
        p.insert_local_file_and_focus(note, cx);
        assert!(p.has_queued_attachment_inputs());
        p.stash_active_view_draft(cx);
        let mid = p.composer.read(cx).host().surface_flip_epoch();
        p.open_session("r-rev", cx);
        mid
    });
    draw_settled(&mut vcx);
    assert_eq!(
        epoch_after_stash, epoch_before,
        "stashing HOME_DRAFT_KEY must keep HomeDraft mode without bumping surface_flip_epoch"
    );
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(tray_len(p, cx), 0);
        assert_eq!(p.prompt.read(cx).tokens(), []);
    });
    let (reloaded, _) = ComposerDraftStore::load(&root);
    let snap = reloaded
        .recoverable_home_draft()
        .expect("queued Home attachment must persist to __home__");
    assert_eq!(snap.text, "Home note @note.md ");
    assert_eq!(snap.tokens.len(), 1);
    assert_eq!(snap.attachments.len(), 1);

    drop(panel);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ab_route_status_epoch_route_rev_and_inactive_remove_fence(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, _memory) = open_ab_panel(cx, "route-fence");
    let (calls, senders) = install_revision_recorder(&panel, &mut vcx);

    let target = crate::composer::ActiveRevisionTarget {
        root_session_id: "r-rev".into(),
        work_id: "w-ok".into(),
        label: "W1".into(),
    };
    panel.update(&mut vcx, |p, cx| {
        let _ = p.agent.set_service_route(Some(route("uid:a")));
        p.open_session("r-rev", cx);
        if let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation,
            ..
        } = p.agent.session_route_status("r-rev")
        {
            p.confirm_session_route(&confirmation, cx)
                .expect("confirm route uid:a for legacy seeded r-rev");
        }
        assert!(
            p.agent
                .session_route_status("r-rev")
                .rejection_notice()
                .is_none(),
            "r-rev must be confirmed on uid:a before initial dispatch"
        );
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
        p.fill_prompt("First try", cx);
        p.send_prompt(cx);
    });
    draw_settled(&mut vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    let tx1 = senders.lock().unwrap().remove(0);
    tx1.resolve(Err("notice.agent_failed"));
    draw_settled(&mut vcx);

    // Unverified route blocks direct RetryRevision path (dispatch_work_revision).
    panel.update(&mut vcx, |p, cx| {
        p.agent.set_service_route(None);
        let ok = p.dispatch_work_revision(
            target.clone(),
            "First try".into(),
            "First try".into(),
            cx,
        );
        assert!(!ok, "unverified route must reject direct retry dispatch");
        assert!(p.notice.is_some());
    });
    assert_eq!(calls.lock().unwrap().len(), 1);

    // Restore route, dispatch again, then bump route_revision before callback
    // resolves: stale callback must be fenced off and keep existing phase/draft.
    panel.update(&mut vcx, |p, cx| {
        let _ = p.agent.set_service_route(Some(route("uid:a")));
        if let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation,
            ..
        } = p.agent.session_route_status("r-rev")
        {
            p.confirm_session_route(&confirmation, cx)
                .expect("re-confirm route uid:a after reconnect");
        }
        assert!(
            p.dispatch_work_revision(
                target,
                "First try".into(),
                "First try".into(),
                cx,
            ),
            "retry dispatch must succeed after re-confirming route, notice={:?}",
            p.notice
        );
        let _ = p.agent.set_service_route(Some(route("uid:b")));
    });
    draw_settled(&mut vcx);
    assert_eq!(calls.lock().unwrap().len(), 2);
    let tx2 = senders.lock().unwrap().remove(0);
    tx2.resolve(Ok(ok_dispatch("w-ok", "rcpt-stale-route")));
    draw_settled(&mut vcx);
    panel.read_with(&vcx, |p, _| {
        assert!(
            !matches!(
                p.work_stage.revisions.phase("r-rev", "w-ok"),
                Some(crate::work_stage::WorkRevisionPhase::Accepted { receipt_id, .. })
                    if receipt_id == "rcpt-stale-route"
            ),
            "stale route_revision callback must be ignored"
        );
    });

    // remove_inactive_draft must leave active view's memory_preview intact.
    let w2_key = crate::work_stage::work_draft_key("r-rev", "w-ok-2");
    panel.update(&mut vcx, |p, cx| {
        p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx);
        p.fill_prompt("Inactive W2", cx);
        p.stash_active_view_draft(cx);
        p.return_to_router_stage(cx);
        p.composer.update(cx, |c, cx| {
            let _ = c.add_memory_preview(
                MemoryPreviewDraft {
                    item_id: "m-keep".into(),
                    row_rev: 1,
                    scope_label: "Global".into(),
                    is_matter_scoped: false,
                    title: "Keep".into(),
                    body: "Body".into(),
                },
                cx,
            );
            assert!(c.remove_inactive_draft(&w2_key));
            assert_eq!(c.memory_preview_entries().len(), 1);
            assert_eq!(c.memory_preview_entries()[0].item_id, "m-keep");
        });
    });

    // Signing out while inside a WorkSession stashes its revision draft under
    // its own __work__:* key and clears the Home composer (no cross-view leak).
    panel.update(&mut vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
        p.fill_prompt("Unsent W2 before signout", cx);
    });
    draw_settled(&mut vcx);
    panel.update(&mut vcx, |p, cx| {
        p.prepare_for_sign_out(flowy_agent::LlmConfig::default(), cx);
        p.reset_session(cx);
    });
    draw_settled(&mut vcx);
    panel.read_with(&vcx, |p, cx| {
        assert!(!p.work_stage.is_active());
        assert_eq!(p.surface, crate::StudioSurface::Home);
        assert_eq!(
            p.prompt.read(cx).value().as_str(),
            "",
            "sign-out from WorkSession must clear Home composer"
        );
    });
    let (reloaded, _) = ComposerDraftStore::load(&root);
    let w2_snap = reloaded
        .chat_draft_for(&w2_key)
        .expect("sign-out from WorkSession must persist its draft");
    assert_eq!(w2_snap.text, "Unsent W2 before signout");

    drop(panel);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}
