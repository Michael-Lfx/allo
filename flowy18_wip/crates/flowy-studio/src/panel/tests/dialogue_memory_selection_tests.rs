use std::time::Duration;

use flowy_agent::{LlmConfig, ServiceRouteDescriptor};
use flowy_memory::{
    CreateItemInput, CreateSubjectInput, ManageScope, MemoryCategory,
    MemoryItem, MemoryService, SELF_SUBJECT_ID, SubjectKind, UpdateItemInput,
};
use gpui::{Entity, VisualTestContext};

use super::dialogue_memory_preview::{
    block_on_memory, open_memory_panel, wait_until,
};
use super::*;

fn create_global_fact(memory: &MemoryService, key: &str) -> MemoryItem {
    block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Fact,
        title: key.into(),
        body: format!("synthetic-{key}"),
    }))
    .unwrap()
}

fn preview_ids(
    panel: &Entity<StudioPanel>,
    vcx: &VisualTestContext,
) -> Vec<String> {
    panel.read_with(vcx, |p, cx| {
        p.composer
            .read(cx)
            .memory_preview_entries()
            .iter()
            .map(|e| e.item_id.clone())
            .collect()
    })
}

fn wait_for_queue_idle(
    panel: &Entity<StudioPanel>,
    vcx: &mut VisualTestContext,
    label: &str,
) {
    wait_until(vcx, label, |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).pending_selection_count() == 0
        })
    });
    v_settle_after_emit(vcx);
}

fn v_settle_after_emit(vcx: &VisualTestContext) {
    for _ in 0..3 {
        vcx.executor().advance_clock(Duration::from_millis(16));
        vcx.run_until_parked();
    }
}

fn open_picker_and_wait(
    panel: &Entity<StudioPanel>,
    vcx: &mut VisualTestContext,
) {
    panel.update(vcx, |p, cx| {
        p.sync_dialogue_memory_context(false, cx);
        p.open_popover(ActivePopover::MemoryPicker);
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(vcx, "picker ready", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
}

#[gpui::test]
fn codex_a_two_selections_before_resolve(cx: &TestAppContext) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "codex-burst");
    let one = create_global_fact(&memory, "first");
    let two = create_global_fact(&memory, "second");
    open_picker_and_wait(&panel, &mut vcx);

    for item in [&one, &two] {
        panel.update(&mut vcx, |p, cx| {
            p.dialogue_memory.update(cx, |dm, cx| {
                assert!(dm.test_picker_ids().1.contains(&item.id));
                dm.test_select_candidate(
                    &item.id,
                    item.row_rev,
                    false,
                    false,
                    0,
                    cx,
                );
            });
        });
    }
    wait_until(&mut vcx, "both burst selections resolved", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).pending_selection_count() == 0
                && p.composer.read(cx).memory_preview_entries().len() == 2
        })
    });
    assert_eq!(preview_ids(&panel, &vcx), vec![one.id, two.id]);
    panel.read_with(&vcx, |p, cx| {
        let names: Vec<_> = p
            .composer
            .read(cx)
            .memory_preview_entries()
            .iter()
            .map(|e| e.title.as_str())
            .collect();
        println!(
            "selected first then second before callback, retained {names:?}"
        );
        assert_eq!(names, ["first", "second"]);
    });

    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn burst_five_selections_and_sixth_cap_plus_duplicate_dedup(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "burst-five");
    let items: Vec<MemoryItem> = (1..=6)
        .map(|i| create_global_fact(&memory, &format!("item-{i}")))
        .collect();
    open_picker_and_wait(&panel, &mut vcx);

    // Burst 5 distinct + 1 duplicate of item-2 + 6th distinct, all with committed count 0.
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            for item in &items[..5] {
                dm.test_select_candidate(
                    &item.id,
                    item.row_rev,
                    false,
                    false,
                    0,
                    cx,
                );
            }
            dm.test_select_candidate(
                &items[1].id,
                items[1].row_rev,
                false,
                false,
                0,
                cx,
            );
            assert_eq!(dm.pending_selection_count(), 5);
            assert_eq!(dm.preview_notice(), None);
            dm.test_select_candidate(
                &items[5].id,
                items[5].row_rev,
                false,
                false,
                0,
                cx,
            );
            assert_eq!(dm.pending_selection_count(), 5);
            assert_eq!(
                dm.preview_notice(),
                Some("memory.preview_limit_reached")
            );
        });
    });

    wait_until(&mut vcx, "five burst items resolved", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).pending_selection_count() == 0
                && p.composer.read(cx).memory_preview_entries().len() == 5
        })
    });
    let expected: Vec<String> =
        items[..5].iter().map(|i| i.id.clone()).collect();
    assert_eq!(preview_ids(&panel, &vcx), expected);

    // Attempting 6th again after commit still enforces cap without dropping existing 5.
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &items[5].id,
                items[5].row_rev,
                false,
                false,
                5,
                cx,
            );
            assert_eq!(
                dm.preview_notice(),
                Some("memory.preview_limit_reached")
            );
        });
    });
    assert_eq!(preview_ids(&panel, &vcx), expected);

    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn cancel_queued_and_in_flight_selection_and_reselect_same_item(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "burst-cancel");
    let i1 = create_global_fact(&memory, "first");
    let i2 = create_global_fact(&memory, "second");
    let i3 = create_global_fact(&memory, "third");
    open_picker_and_wait(&panel, &mut vcx);

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            for item in [&i1, &i2, &i3] {
                dm.test_select_candidate(
                    &item.id,
                    item.row_rev,
                    false,
                    false,
                    0,
                    cx,
                );
            }
            assert_eq!(dm.pending_selection_count(), 3);
            // Cancel in-flight i1 via picker toggle (`already_selected = true`),
            // cancel queued i2 via `cancel_pending_selection`, then re-select i1.
            dm.test_select_candidate(&i1.id, i1.row_rev, false, true, 0, cx);
            assert!(dm.cancel_pending_selection(&i2.id, cx));
            assert_eq!(dm.pending_selection_count(), 1);
            dm.test_select_candidate(&i1.id, i1.row_rev, false, false, 0, cx);
            assert_eq!(dm.pending_selection_count(), 2);
        });
    });

    wait_until(&mut vcx, "i3 and reselected i1 resolved", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).pending_selection_count() == 0
                && p.composer.read(cx).memory_preview_entries().len() == 2
        })
    });
    v_settle_after_emit(&vcx);
    assert_eq!(preview_ids(&panel, &vcx), vec![i3.id, i1.id]);

    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn context_switches_clear_pending_and_in_flight_selections(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "burst-fence");
    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "Alpha".into(),
        contact_org: None,
    }))
    .unwrap();
    let matter_b = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "Beta".into(),
        contact_org: None,
    }))
    .unwrap();
    let i1 = create_global_fact(&memory, "g1");
    let i2 = create_global_fact(&memory, "g2");

    let (sid1, sid2) = panel.update(&mut vcx, |p, cx| {
        let s1 = p.agent.create_router_session().unwrap();
        let s2 = p.agent.create_router_session().unwrap();
        block_on_memory(p.agent.bind_session_matter(
            &memory,
            &s1,
            Some(matter_a.id.clone()),
        ))
        .unwrap();
        p.open_session(&s1, cx);
        p.surface = StudioSurface::Chat;
        p.sync_dialogue_memory_context(false, cx);
        (s1, s2)
    });
    wait_until(&mut vcx, "matter A verified", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });

    let enqueue_both = |panel: &Entity<StudioPanel>,
                        vcx: &mut VisualTestContext| {
        panel.update(vcx, |p, cx| {
            p.dialogue_memory.update(cx, |dm, cx| {
                dm.test_select_candidate(
                    &i1.id, i1.row_rev, false, false, 0, cx,
                );
                dm.test_select_candidate(
                    &i2.id, i2.row_rev, false, false, 0, cx,
                );
                assert_eq!(dm.pending_selection_count(), 2);
            });
        });
    };

    // 1. Session switch clears queued + in-flight without backfill.
    enqueue_both(&panel, &mut vcx);
    panel.update(&mut vcx, |p, cx| {
        p.open_session(&sid2, cx);
        p.surface = StudioSurface::Chat;
        p.sync_dialogue_memory_context(false, cx);
    });
    wait_for_queue_idle(&panel, &mut vcx, "after session switch");
    assert_eq!(preview_ids(&panel, &vcx), Vec::<String>::new());

    // 2. Matter switch clears queued + in-flight without backfill.
    panel.update(&mut vcx, |p, cx| {
        p.open_session(&sid1, cx);
        p.surface = StudioSurface::Chat;
        p.sync_dialogue_memory_context(false, cx);
    });
    wait_until(&mut vcx, "matter A re-verified", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });
    enqueue_both(&panel, &mut vcx);
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_b.id.clone()), 0, cx);
        });
    });
    wait_until(&mut vcx, "switched to matter B", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_b.id.as_str())
        })
    });
    v_settle_after_emit(&vcx);
    assert_eq!(preview_ids(&panel, &vcx), Vec::<String>::new());

    // 3. Route change clears queued + in-flight without backfill.
    enqueue_both(&panel, &mut vcx);
    panel.update(&mut vcx, |p, cx| {
        let _ = p.agent.set_service_route(Some(ServiceRouteDescriptor {
            channel: "flowy_cloud".into(),
            issuer: "https://issuer.example.com".into(),
            service: "flowy".into(),
            endpoint: "http://127.0.0.1:9/v1".into(),
            verified_subject: Some("uid:burst".into()),
            billing_identity: "jwt".into(),
            credential_ref_version: None,
        }));
        p.sync_dialogue_memory_context(false, cx);
    });
    wait_for_queue_idle(&panel, &mut vcx, "after route switch");
    assert_eq!(preview_ids(&panel, &vcx), Vec::<String>::new());

    // 4. Sign-out (epoch bump) clears queued + in-flight without backfill.
    enqueue_both(&panel, &mut vcx);
    panel.update(&mut vcx, |p, cx| {
        p.prepare_for_sign_out(LlmConfig::default(), cx);
    });
    wait_for_queue_idle(&panel, &mut vcx, "after sign-out");
    assert_eq!(preview_ids(&panel, &vcx), Vec::<String>::new());

    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn accepted_send_blocks_late_pending_and_mid_flight_resolved_backfill(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "burst-send");
    let i1 = create_global_fact(&memory, "before-send-1");
    let i2 = create_global_fact(&memory, "before-send-2");
    let i3 = create_global_fact(&memory, "after-send-followup");

    let sid = panel.update(&mut vcx, |p, cx| {
        let sid = p.agent.create_router_session().unwrap();
        p.open_session(&sid, cx);
        p.surface = StudioSurface::Chat;
        p.sync_dialogue_memory_context(false, cx);
        sid
    });

    // 1. Real synchronous `Defer` accept via `send_prompt` clears pending queue.
    panel.update(&mut vcx, |p, cx| {
        p.catalog_loading = true;
        p.agent.bind_opus_for_test(&sid).unwrap();
        p.fill_prompt("Send while pending", cx);
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(&i1.id, i1.row_rev, false, false, 0, cx);
            dm.test_select_candidate(&i2.id, i2.row_rev, false, false, 0, cx);
            assert_eq!(dm.pending_selection_count(), 2);
        });
        p.send_prompt(cx);
        assert_eq!(p.dialogue_memory.read(cx).pending_selection_count(), 0);
        p.catalog_loading = false;
        assert_eq!(p.agent.active_session_id().as_deref(), Some(sid.as_str()));
    });
    v_settle_after_emit(&vcx);
    assert_eq!(preview_ids(&panel, &vcx), Vec::<String>::new());

    // 2. Item queued before send that resolves mid-flight is evicted on commit,
    //    while a follow-up selected AFTER send starts is retained.
    let seq_at_send = panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(&i1.id, i1.row_rev, false, false, 0, cx);
            let seq = dm.selection_seq();
            dm.test_select_candidate(&i3.id, i3.row_rev, false, false, 0, cx);
            seq
        })
    });
    wait_until(&mut vcx, "i1 resolved mid-flight", |v| {
        panel.read_with(v, |p, cx| {
            p.composer
                .read(cx)
                .memory_preview_entries()
                .iter()
                .any(|e| e.item_id == i1.id)
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.test_commit_active_submission(seq_at_send, false, cx);
    });
    wait_until(&mut vcx, "follow-up i3 retained after commit", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).pending_selection_count() == 0
                && p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    assert_eq!(preview_ids(&panel, &vcx), vec![i3.id]);

    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn queued_selection_failure_preserves_draft_and_drains_remaining(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "burst-fail");
    let stale = create_global_fact(&memory, "will-update");
    let valid_a = create_global_fact(&memory, "valid-a");
    let valid_b = create_global_fact(&memory, "valid-b");
    let _ = block_on_memory(memory.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: stale.id.clone(),
        expected_rev: stale.row_rev,
        category: MemoryCategory::Fact,
        title: "updated-v2".into(),
        body: "newer body".into(),
    }))
    .unwrap();

    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("Draft must survive failure", cx);
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &stale.id,
                stale.row_rev,
                false,
                false,
                0,
                cx,
            );
            dm.test_select_candidate("mem-missing-id", 1, false, false, 0, cx);
            dm.test_select_candidate(
                &valid_a.id,
                valid_a.row_rev,
                false,
                false,
                0,
                cx,
            );
            dm.test_select_candidate(
                &valid_b.id,
                valid_b.row_rev,
                false,
                false,
                0,
                cx,
            );
            assert_eq!(dm.pending_selection_count(), 4);
        });
    });

    wait_until(&mut vcx, "remaining valid items drained", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).pending_selection_count() == 0
                && p.composer.read(cx).memory_preview_entries().len() == 2
        })
    });
    assert_eq!(preview_ids(&panel, &vcx), vec![valid_a.id, valid_b.id]);
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(
            p.dialogue_memory.read(cx).preview_notice(),
            Some("memory.preview_item_unavailable")
        );
        assert_eq!(visible_prompt(p, cx), "Draft must survive failure");
    });

    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}
