use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use flowy_agent::{LlmConfig, ServiceRouteDescriptor};
use flowy_memory::{
    CreateItemInput, CreateSubjectInput, DialogueScope, ForgetItemInput,
    ManageScope, MemoryCategory, MemoryService, MemoryStatus, SELF_SUBJECT_ID,
    SetItemStatusInput, SubjectKind, UpdateItemInput,
};
use gpui::{Bounds, VisualTestContext, WindowBounds, WindowOptions, px, size};

use super::*;
use crate::dialogue_memory::MATTER_SWITCH_CONFIRM_SCOPE;

pub(super) fn block_on_memory<F: std::future::Future>(future: F) -> F::Output {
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

pub(super) fn wait_until(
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

pub(super) fn open_memory_panel(
    cx: &TestAppContext,
    tag: &str,
) -> (
    Entity<StudioPanel>,
    VisualTestContext,
    PathBuf,
    MemoryService,
) {
    let root =
        crate::test_support::temp_test_path(&format!("flowy-studio-mem-{tag}"));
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
                        Bounds::centered(None, size(px(1080.), px(760.)), cx),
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
    panel.update(&mut vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        panel.process_agent_updates(updates, cx);
        panel.initialized = true;
        panel.sync_dialogue_memory_context(false, cx);
    });
    (panel, vcx, root, memory)
}

#[gpui::test]
fn dm17_unbound_global_only_bind_switch_confirm_and_revalidation(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "dm17-full");

    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "Matter Alpha".into(),
        contact_org: None,
    }))
    .unwrap();
    let matter_b = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "Matter Beta".into(),
        contact_org: None,
    }))
    .unwrap();
    let archived_m =
        block_on_memory(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "Matter Archived".into(),
            contact_org: None,
        }))
        .unwrap();
    block_on_memory(
        memory.archive_subject(archived_m.id.clone(), archived_m.row_rev),
    )
    .unwrap();

    let item_global = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Preference,
        title: "Global tone".into(),
        body: "Always answer concisely.".into(),
    }))
    .unwrap();
    let item_a = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_a.id.clone(),
        matter_id: Some(matter_a.id.clone()),
        category: MemoryCategory::Redline,
        title: "Alpha confidentiality CLIENT_SECRET_88".into(),
        body: "Do not disclose RMB 9,876,543.".into(),
    }))
    .unwrap();
    let item_a2 = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_a.id.clone(),
        matter_id: Some(matter_a.id.clone()),
        category: MemoryCategory::Fact,
        title: "Alpha deadline".into(),
        body: "Due Friday 18:00.".into(),
    }))
    .unwrap();
    let item_a_muted = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_a.id.clone(),
        matter_id: Some(matter_a.id.clone()),
        category: MemoryCategory::Note,
        title: "Muted note".into(),
        body: "Hidden from dialogue".into(),
    }))
    .unwrap();
    block_on_memory(memory.set_item_status(SetItemStatusInput {
        scope: ManageScope::Matter {
            matter_id: matter_a.id.clone(),
        },
        item_id: item_a_muted.id.clone(),
        expected_rev: item_a_muted.row_rev,
        status: MemoryStatus::Muted,
    }))
    .unwrap();
    let item_b = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_b.id.clone(),
        matter_id: Some(matter_b.id.clone()),
        category: MemoryCategory::Fact,
        title: "Beta fact".into(),
        body: "Beta only".into(),
    }))
    .unwrap();

    // 1. Unbound draft session is strictly global-only (never leaks Matter A/B or muted).
    panel.update(&mut vcx, |panel, cx| {
        panel.open_popover(ActivePopover::MemoryPicker);
        panel.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "unbound picker ready", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let (matter_ids, global_ids) =
            p.dialogue_memory.read(cx).test_picker_ids();
        assert!(
            matter_ids.is_empty(),
            "unbound draft must have 0 matter items"
        );
        assert_eq!(global_ids, vec![item_global.id.clone()]);
    });

    // 2. Create root session and bind Matter A; picker shows grouped Matter A + Global,
    //    never Matter B, never muted items.
    let sid = panel.update(&mut vcx, |panel, cx| {
        let sid = panel.agent.create_router_session().unwrap();
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.sync_dialogue_memory_context(false, cx);
        sid
    });
    panel.update(&mut vcx, |panel, cx| {
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_a.id.clone()), 0, cx);
        });
    });
    wait_until(&mut vcx, "bind matter A", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });
    assert_eq!(
        panel
            .read_with(&vcx, |p, _| p.agent.session_matter_id(&sid))
            .as_deref(),
        Some(matter_a.id.as_str())
    );

    panel.update(&mut vcx, |panel, cx| {
        panel.open_popover(ActivePopover::MemoryPicker);
        panel.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "matter A picker ready", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let (matter_ids, global_ids) =
            p.dialogue_memory.read(cx).test_picker_ids();
        assert!(matter_ids.contains(&item_a.id));
        assert!(matter_ids.contains(&item_a2.id));
        assert!(
            !matter_ids.contains(&item_a_muted.id),
            "muted must never appear"
        );
        assert!(
            !matter_ids.contains(&item_b.id),
            "other matter must never appear"
        );
        assert_eq!(global_ids, vec![item_global.id.clone()]);
    });

    // 3. Stale search reply guard: rapid search A -> B leaves only B's result.
    panel.update(&mut vcx, |panel, cx| {
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_set_search("confidentiality", cx);
            dm.test_set_search("deadline", cx);
        });
    });
    wait_until(&mut vcx, "search deadline ready", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let (matter_ids, _) = p.dialogue_memory.read(cx).test_picker_ids();
        assert_eq!(matter_ids, vec![item_a2.id.clone()]);
    });

    // 4. Select item_a and item_a2 (full body fetched via resolve_dialogue_preview).
    panel.update(&mut vcx, |panel, cx| {
        panel.fill_prompt("Keep this plain draft", cx);
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_a.id,
                item_a.row_rev,
                true,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "item_a added", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.update(&mut vcx, |panel, cx| {
        panel.dialogue_memory.update(cx, |dm, cx| {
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
    wait_until(&mut vcx, "item_a2 added", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 2
        })
    });

    // 5. Revalidation: update item_a2 -> prompt「内容已更新，请重新选择」& drop;
    //    forget item_a -> drop with generic notice containing NO title/client/amount.
    block_on_memory(memory.update_item(UpdateItemInput {
        scope: ManageScope::Matter {
            matter_id: matter_a.id.clone(),
        },
        item_id: item_a2.id.clone(),
        expected_rev: item_a2.row_rev,
        category: MemoryCategory::Fact,
        title: "Alpha deadline updated".into(),
        body: "Due Monday.".into(),
    }))
    .unwrap();
    panel.update(&mut vcx, StudioPanel::revalidate_dialogue_memory);
    wait_until(&mut vcx, "revalidation drops updated item_a2", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let key = p.dialogue_memory.read(cx).preview_notice().unwrap();
        assert_eq!(p.i18n.t(key), "内容已更新，请重新选择");
    });

    block_on_memory(memory.forget_item(ForgetItemInput {
        scope: ManageScope::Matter {
            matter_id: matter_a.id.clone(),
        },
        item_id: item_a.id.clone(),
        expected_rev: item_a.row_rev,
        include_archived: false,
    }))
    .unwrap();
    panel.update(&mut vcx, StudioPanel::revalidate_dialogue_memory);
    wait_until(&mut vcx, "revalidation drops forgotten item_a", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().is_empty()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let key = p.dialogue_memory.read(cx).preview_notice().unwrap();
        let text = p.i18n.t(key);
        assert!(!text.contains("CLIENT_SECRET_88"));
        assert!(!text.contains("9,876,543"));
        assert!(!text.contains("Alpha"));
    });

    // 6. Select global item, then request switch to Matter B -> opens confirm modal
    //    (cancel via dismiss_overlay keeps Matter A & preview & draft; confirm clears preview & binds B).
    panel.update(&mut vcx, |panel, cx| {
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_global.id,
                item_global.row_rev,
                false,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "global added", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.update(&mut vcx, |panel, cx| {
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_b.id.clone()), 1, cx);
        });
    });
    assert_eq!(
        panel.read_with(&vcx, StudioPanel::active_board_modal_scope),
        Some(MATTER_SWITCH_CONFIRM_SCOPE)
    );
    // Dismiss modal (Esc) keeps Matter A and preview intact.
    assert!(panel.update(&mut vcx, |p, cx| {
        p.dismiss_overlay(MATTER_SWITCH_CONFIRM_SCOPE, cx)
    }));
    assert_eq!(
        panel.read_with(&vcx, StudioPanel::active_board_modal_scope),
        None
    );
    assert_eq!(
        panel.read_with(&vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len()
        }),
        1
    );
    assert_eq!(
        panel
            .read_with(&vcx, |p, _| p.agent.session_matter_id(&sid))
            .as_deref(),
        Some(matter_a.id.as_str())
    );

    // Re-open confirm modal and confirm -> clears preview, binds Matter B, preserves plain draft.
    panel.update(&mut vcx, |panel, cx| {
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_b.id.clone()), 1, cx);
            dm.test_confirm_switch(cx);
        });
    });
    wait_until(&mut vcx, "confirm switch to B", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_b.id.as_str())
        })
    });
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(p.composer.read(cx).memory_preview_entries(), []);
        assert_eq!(visible_prompt(p, cx), "Keep this plain draft");
    });

    // 7. Route change clears selected preview while preserving plain draft & memory.sqlite.
    panel.update(&mut vcx, |panel, cx| {
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_global.id,
                item_global.row_rev,
                false,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "global re-added", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.update(&mut vcx, |panel, cx| {
        let _ = panel.agent.set_service_route(Some(ServiceRouteDescriptor {
            channel: "flowy_cloud".into(),
            issuer: "https://issuer.example.com".into(),
            service: "flowy".into(),
            endpoint: "http://127.0.0.1:9/v1".into(),
            verified_subject: Some("uid:new".into()),
            billing_identity: "jwt".into(),
            credential_ref_version: None,
        }));
        panel.sync_dialogue_memory_context(false, cx);
    });
    panel.read_with(&vcx, |p, cx| {
        assert!(
            p.composer.read(cx).memory_preview_entries().is_empty(),
            "route change must clear preview selections"
        );
        assert_eq!(visible_prompt(p, cx), "Keep this plain draft");
    });

    // 8. Sign-out clears selection & preserves draft and memory.sqlite.
    panel.update(&mut vcx, |panel, cx| {
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_global.id,
                item_global.row_rev,
                false,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "global added before sign-out", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.update(&mut vcx, |panel, cx| {
        panel.prepare_for_sign_out(LlmConfig::default(), cx);
    });
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(p.composer.read(cx).memory_preview_entries(), []);
        assert_eq!(visible_prompt(p, cx), "Keep this plain draft");
    });
    assert!(
        flowy_core::fs::exists(root.join("memory.sqlite")).unwrap_or(false)
    );

    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn l2_review_guards_cache_verify_bind_race_and_popover_sync(
    cx: &TestAppContext,
) {
    use gpui_kit::test::TestQueryExt as _;

    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "l2-guards");
    let mk_matter = |name: &str| {
        block_on_memory(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: name.into(),
            contact_org: None,
        }))
        .unwrap()
    };
    let mk_fact = |mid: Option<&str>, title: &str, body: &str| {
        block_on_memory(memory.create_item(CreateItemInput {
            subject_id: mid.unwrap_or(SELF_SUBJECT_ID).into(),
            matter_id: mid.map(str::to_owned),
            category: MemoryCategory::Fact,
            title: title.into(),
            body: body.into(),
        }))
        .unwrap()
    };
    let matter_a = mk_matter("Matter Alpha");
    let matter_b = mk_matter("Matter Beta");
    let item_g1 = mk_fact(None, "Global one", "First global fact");
    let item_a = mk_fact(
        Some(&matter_a.id),
        "Alpha secret row",
        "Must never leak to Beta",
    );

    let has_label = |vcx: &mut VisualTestContext, text: &str| {
        vcx.update(|w, _| !w.find_all_by_label(text).is_empty())
    };
    let (err_label, unbound_label, loading_label) =
        panel.read_with(&vcx, |p, _| {
            (
                p.i18n.t("memory.load_failed"),
                p.i18n.t("memory.matter_unbound_label"),
                p.i18n.t("memory.matter_loading_label"),
            )
        });

    let (sid1, sid2) = panel.update(&mut vcx, |panel, cx| {
        let s1 = panel.agent.create_router_session().unwrap();
        let s2 = panel.agent.create_router_session().unwrap();
        block_on_memory(panel.agent.bind_session_matter(
            &memory,
            &s2,
            Some(matter_b.id.clone()),
        ))
        .unwrap();
        panel.open_session(&s1, cx);
        panel.surface = StudioSurface::Chat;
        panel.sync_dialogue_memory_context(false, cx);
        panel.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_a.id.clone()), 0, cx);
        });
        (s1, s2)
    });
    wait_until(&mut vcx, "sid1 bound to matter A", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });

    // 1. Finding #4: close_all_popovers() and sibling toggle_popover() reconcile
    //    visibility from `self.popover` so reopening reloads newly inserted rows.
    panel.update(&mut vcx, |p, _| p.open_popover(ActivePopover::MemoryPicker));
    wait_until(&mut vcx, "picker initial load", |vcx| {
        panel.read_with(vcx, |p, cx| {
            let dm = p.dialogue_memory.read(cx);
            dm.test_popover_flags() == (false, true) && dm.test_picker_ready()
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.close_all_popovers();
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        panel.read_with(&vcx, |p, cx| p
            .dialogue_memory
            .read(cx)
            .test_popover_flags()),
        (false, false)
    );
    let item_g2 = mk_fact(None, "Global two", "Added while closed");
    panel.update(&mut vcx, |p, _| p.open_popover(ActivePopover::MemoryPicker));
    wait_until(
        &mut vcx,
        "picker reloaded after close_all_popovers",
        |vcx| {
            panel.read_with(vcx, |p, cx| {
                let dm = p.dialogue_memory.read(cx);
                dm.test_picker_ready()
                    && dm.test_picker_ids().1.contains(&item_g2.id)
            })
        },
    );

    panel.update(&mut vcx, |p, _| {
        p.open_popover(ActivePopover::MatterSelector);
    });
    wait_until(&mut vcx, "selector opened", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_popover_flags() == (true, false)
        })
    });
    panel.update(&mut vcx, |p, _| p.toggle_popover(ActivePopover::ModelMenu));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        panel.read_with(&vcx, |p, cx| p
            .dialogue_memory
            .read(cx)
            .test_popover_flags()),
        (false, false)
    );
    let _matter_c = mk_matter("Matter Gamma");
    panel.update(&mut vcx, |p, _| {
        p.open_popover(ActivePopover::MatterSelector);
    });
    wait_until(&mut vcx, "selector reloaded Matter Gamma", |vcx| {
        has_label(vcx, "Matter Gamma")
    });

    // 2. Finding #1: LoadPhase::Error is never masked by cached items/matters,
    //    and switching sessions immediately clears picker cache + search text.
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_set_load_error("memory.load_failed", cx);
        });
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    assert!(has_label(&mut vcx, &err_label), "selector error must show");
    panel.update(&mut vcx, |p, cx| {
        p.open_popover(ActivePopover::MemoryPicker);
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "picker has Matter A row", |vcx| {
        panel.read_with(vcx, |p, cx| {
            let dm = p.dialogue_memory.read(cx);
            dm.test_picker_ready()
                && dm.test_picker_ids().0.as_slice() == [item_a.id.as_str()]
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_set_search("alpha", cx);
            dm.test_set_load_error("memory.load_failed", cx);
        });
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    assert!(has_label(&mut vcx, &err_label), "picker error must show");

    panel.update(&mut vcx, |p, cx| {
        p.close_all_popovers();
        p.open_session(&sid2, cx);
        p.surface = StudioSurface::Chat;
        p.sync_dialogue_memory_context(false, cx);
        let dm = p.dialogue_memory.read(cx);
        assert_eq!(dm.test_picker_ids(), (Vec::new(), Vec::new()));
        assert_eq!(dm.test_search_text(), "");
    });

    // 3. Finding #3: in-flight Matter-A resolve_task cancelled when bind A -> B
    //    starts with selected_preview_count == 0; failed bind keeps preview.
    panel.update(&mut vcx, |p, cx| {
        p.open_session(&sid1, cx);
        p.surface = StudioSurface::Chat;
        p.sync_dialogue_memory_context(false, cx);
    });
    wait_until(&mut vcx, "sid1 matter A re-verified", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_a.id,
                item_a.row_rev,
                true,
                false,
                0,
                cx,
            );
            dm.test_trigger_select_matter(Some(matter_b.id.clone()), 0, cx);
        });
    });
    wait_until(&mut vcx, "mid-bind switch to B", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_b.id.as_str())
        })
    });
    for _ in 0..4 {
        vcx.executor().advance_clock(Duration::from_millis(16));
        vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(4));
    }
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(p.composer.read(cx).memory_preview_entries(), []);
    });

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_g1.id,
                item_g1.row_rev,
                false,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "global item selected on B", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(
                Some("sub-missing-matter".into()),
                1,
                cx,
            );
            dm.test_confirm_switch(cx);
        });
    });
    wait_until(&mut vcx, "invalid bind error recorded", |vcx| {
        panel.read_with(vcx, |p, cx| {
            p.dialogue_memory.read(cx).test_bind_error().is_some()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(
            p.dialogue_memory.read(cx).test_verified_matter_id(),
            Some(matter_b.id.as_str())
        );
        assert_eq!(p.composer.read(cx).memory_preview_entries().len(), 1);
    });

    // 4. Finding #2: archiving bound matter exits verify_pending and renders
    //    unbound label instead of staying stuck on `事项 · 校验中…`.
    block_on_memory(memory.archive_subject(matter_b.id, matter_b.row_rev))
        .unwrap();
    panel.update(&mut vcx, StudioPanel::revalidate_dialogue_memory);
    wait_until(&mut vcx, "archived matter verification settled", |vcx| {
        panel.read_with(vcx, |p, cx| {
            let dm = p.dialogue_memory.read(cx);
            !dm.test_is_verifying_matter()
                && dm.test_verified_matter_id().is_none()
        })
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(
            p.dialogue_memory.read(cx).effective_dialogue_scope(),
            DialogueScope::Global
        );
    });
    assert!(
        has_label(&mut vcx, &unbound_label),
        "must show unbound label"
    );
    assert!(
        !has_label(&mut vcx, &loading_label),
        "must not stay verifying"
    );

    panel.update(&mut vcx, |p, cx| p.set_memory_service(None, true, cx));
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    assert!(!panel.read_with(&vcx, |p, cx| {
        p.dialogue_memory.read(cx).test_is_verifying_matter()
    }));
    assert!(!has_label(&mut vcx, &loading_label));

    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

struct MockHttpSpyServer {
    addr: std::net::SocketAddr,
    base_url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MockHttpSpyServer {
    fn start(reply_text: &'static str) -> Self {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };

        let listener =
            TcpListener::bind("127.0.0.1:0").expect("bind mock spy server");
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
                        "id": "spy-1",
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

    fn llm(&self) -> LlmConfig {
        LlmConfig {
            api_key: Some("spy-key".into()),
            base_url: self.base_url.clone(),
            model: "spy-model".into(),
            provider: "openai".into(),
            context_window: 32_768,
            max_tokens: 256,
            supports_vision: Some(false),
        }
    }

    fn route(&self, subject: &str) -> ServiceRouteDescriptor {
        ServiceRouteDescriptor {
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

impl Drop for MockHttpSpyServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn configure_live_studio_spy(
    panel: &Entity<StudioPanel>,
    vcx: &mut VisualTestContext,
    spy: &MockHttpSpyServer,
    subject: &str,
) -> String {
    let sid = panel.update(vcx, |panel, cx| {
        panel
            .agent
            .apply_config_with_route(spy.llm(), Some(spy.route(subject)))
            .expect("apply spy route");
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "spy-model".into(),
            name: "Spy Model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        let sid = panel.agent.create_router_session().expect("create router");
        panel
            .agent
            .rename_session(&sid, "T6 Studio Thread")
            .expect("rename");
        if let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation,
            ..
        } = panel.agent.session_route_status(&sid)
        {
            panel
                .agent
                .confirm_session_route(&confirmation)
                .expect("confirm route");
        }
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.sync_dialogue_memory_context(false, cx);
        sid
    });
    vcx.run_until_parked();
    sid
}

#[gpui::test]
fn t6a_02_matter_switch_cancel_confirm_unbind_and_namesake_isolation(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "t6a-02-matter");
    let spy = MockHttpSpyServer::start("UNUSED_SPY_REPLY");
    let sid = configure_live_studio_spy(&panel, &mut vcx, &spy, "uid:t6a02");

    let matter_a1 =
        block_on_memory(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾同名项目".into(),
            contact_org: None,
        }))
        .unwrap();
    let matter_a2 =
        block_on_memory(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾同名项目".into(),
            contact_org: None,
        }))
        .unwrap();
    let matter_b = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "星辰独立项目".into(),
        contact_org: None,
    }))
    .unwrap();
    let item_g = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Preference,
        title: "全局约定".into(),
        body: "T6A02_GLOBAL_BODY".into(),
    }))
    .unwrap();
    let item_a1 = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_a1.id.clone(),
        matter_id: Some(matter_a1.id.clone()),
        category: MemoryCategory::Fact,
        title: "甲一报价".into(),
        body: "T6A02_A1_SECRET".into(),
    }))
    .unwrap();
    let item_a2 = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_a2.id.clone(),
        matter_id: Some(matter_a2.id),
        category: MemoryCategory::Fact,
        title: "甲二报价".into(),
        body: "T6A02_A2_SECRET".into(),
    }))
    .unwrap();
    let item_b = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: matter_b.id.clone(),
        matter_id: Some(matter_b.id.clone()),
        category: MemoryCategory::Fact,
        title: "星辰条款".into(),
        body: "T6A02_B_SECRET".into(),
    }))
    .unwrap();

    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("保留草稿文本", cx);
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_a1.id.clone()), 0, cx);
        });
    });
    wait_until(&mut vcx, "bound A1", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a1.id.as_str())
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.open_popover(ActivePopover::MemoryPicker);
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "A1 picker ready", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let (m_ids, g_ids) = p.dialogue_memory.read(cx).test_picker_ids();
        assert_eq!(m_ids, vec![item_a1.id.clone()]);
        assert!(!m_ids.contains(&item_a2.id), "namesake A2 must not leak");
        assert!(!m_ids.contains(&item_b.id), "matter B must not leak");
        assert_eq!(g_ids, vec![item_g.id.clone()]);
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
        });
    });
    wait_until(&mut vcx, "A1 selected", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_b.id.clone()), 1, cx);
        });
    });
    assert_eq!(
        panel.read_with(&vcx, StudioPanel::active_board_modal_scope),
        Some(MATTER_SWITCH_CONFIRM_SCOPE)
    );
    assert!(panel.update(&mut vcx, |p, cx| {
        p.dismiss_overlay(MATTER_SWITCH_CONFIRM_SCOPE, cx)
    }));
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(
            p.agent.session_matter_id(&sid).as_deref(),
            Some(matter_a1.id.as_str())
        );
        assert_eq!(p.composer.read(cx).memory_preview_entries().len(), 1);
        assert_eq!(visible_prompt(p, cx), "保留草稿文本");
    });

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_b.id.clone()), 1, cx);
            dm.test_confirm_switch(cx);
        });
    });
    wait_until(&mut vcx, "switched to B", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_b.id.as_str())
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.open_popover(ActivePopover::MemoryPicker);
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "B picker ready", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(p.composer.read(cx).memory_preview_entries(), []);
        assert_eq!(visible_prompt(p, cx), "保留草稿文本");
        let (m_ids, g_ids) = p.dialogue_memory.read(cx).test_picker_ids();
        assert_eq!(m_ids, vec![item_b.id.clone()]);
        assert_eq!(g_ids, vec![item_g.id.clone()]);
    });

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(None, 0, cx);
        });
    });
    wait_until(&mut vcx, "unbound to global", |v| {
        panel.read_with(v, |p, cx| {
            p.agent.session_matter_id(&sid).is_none()
                && p.dialogue_memory
                    .read(cx)
                    .test_verified_matter_id()
                    .is_none()
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.open_popover(ActivePopover::MemoryPicker);
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "global-only picker ready", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let (m_ids, g_ids) = p.dialogue_memory.read(cx).test_picker_ids();
        assert_eq!(m_ids, Vec::<String>::new());
        assert_eq!(g_ids, vec![item_g.id.clone()]);
    });
    assert_eq!(
        spy.request_count(),
        0,
        "matter switch and preview workflow must emit 0 model requests"
    );

    drop(spy);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[gpui::test]
fn t6a_03_correction_revalidates_preview_blocks_stale_send_and_records_history(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) =
        open_memory_panel(cx, "t6a-03-correction");
    let spy = MockHttpSpyServer::start("CORRECTION_QA_OK");
    let _sid = configure_live_studio_spy(&panel, &mut vcx, &spy, "uid:t6a03");

    let item_v1 = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Fact,
        title: "报价口径".into(),
        body: "T6A03_OLD_BODY_32W".into(),
    }))
    .unwrap();

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_v1.id,
                item_v1.row_rev,
                false,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "v1 selected", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });

    let item_v2 = block_on_memory(memory.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: item_v1.id.clone(),
        expected_rev: item_v1.row_rev,
        category: MemoryCategory::Fact,
        title: "报价口径".into(),
        body: "T6A03_NEW_BODY_35W".into(),
    }))
    .unwrap();
    assert_eq!(item_v2.row_rev, 2);

    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("确认最新报价口径", cx);
        p.request_isolated_memory_qa(cx);
    });
    wait_until(&mut vcx, "stale v1 evicted by revalidation", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().is_empty()
        })
    });
    assert_eq!(
        spy.request_count(),
        0,
        "stale v1 Q&A attempt must send 0 HTTP requests"
    );
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(
            p.dialogue_memory.read(cx).preview_notice(),
            Some("memory.preview_item_updated")
        );
        assert_eq!(p.active_board_modal_scope(cx), None);
    });

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &item_v2.id,
                item_v2.row_rev,
                false,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "v2 selected", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.request_isolated_memory_qa(cx);
    });
    wait_until(&mut vcx, "v2 QA confirm modal open", |v| {
        panel.read_with(v, |p, cx| {
            p.active_board_modal_scope(cx)
                == Some(crate::dialogue_memory::ISOLATED_QA_CONFIRM_SCOPE)
        })
    });
    assert_eq!(
        spy.request_count(),
        0,
        "opening confirm modal preview must emit 0 HTTP requests"
    );
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.confirm_isolated_qa_send(cx);
        });
    });
    wait_until(&mut vcx, "v2 QA answered", |_| spy.request_count() == 1);
    let sent = &spy.captured_bodies()[0];
    assert!(sent.contains("T6A03_NEW_BODY_35W"));
    assert!(
        !sent.contains("T6A03_OLD_BODY_32W"),
        "old pre-correction body must never be sent"
    );

    let hist = block_on_memory(memory.list_manage_item_history(
        ManageScope::SelfGlobal,
        item_v2.id,
        false,
        memory.current_query_generation(),
    ))
    .unwrap();
    match hist {
        flowy_memory::ScopedReadOutcome::Fresh { value, .. } => {
            assert_eq!(value.len(), 1);
            assert_eq!(value[0].prev_body, "T6A03_OLD_BODY_32W");
        }
        flowy_memory::ScopedReadOutcome::Stale { .. } => {
            panic!("expected fresh history");
        }
    }

    drop(spy);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[gpui::test]
fn t6a_04_mute_excludes_from_picker_evicts_preview_blocks_qa_and_resume_restores(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "t6a-04-mute");
    let spy = MockHttpSpyServer::start("MUST_NEVER_SEND");
    let _sid = configure_live_studio_spy(&panel, &mut vcx, &spy, "uid:t6a04");

    let item = block_on_memory(memory.create_item(CreateItemInput {
        subject_id: SELF_SUBJECT_ID.into(),
        matter_id: None,
        category: MemoryCategory::Redline,
        title: "T6A04_SECRET_RULE".into(),
        body: "T6A04_MUTE_BODY_8812".into(),
    }))
    .unwrap();

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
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
    wait_until(&mut vcx, "active item selected", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });

    let muted = block_on_memory(memory.set_item_status(SetItemStatusInput {
        scope: ManageScope::SelfGlobal,
        item_id: item.id.clone(),
        expected_rev: item.row_rev,
        status: MemoryStatus::Muted,
    }))
    .unwrap();
    assert_eq!(muted.status, MemoryStatus::Muted);

    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("静音后试探问答", cx);
        p.request_isolated_memory_qa(cx);
    });
    wait_until(&mut vcx, "muted item evicted from preview", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().is_empty()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let notice = p
            .dialogue_memory
            .read(cx)
            .preview_notice()
            .map_or_default(|k| p.i18n.t(k));
        assert!(!notice.contains("T6A04_SECRET_RULE"));
        assert!(!notice.contains("T6A04_MUTE_BODY_8812"));
    });

    panel.update(&mut vcx, |p, cx| {
        p.open_popover(ActivePopover::MemoryPicker);
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "picker refreshed while muted", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let (_, g_ids) = p.dialogue_memory.read(cx).test_picker_ids();
        assert!(!g_ids.contains(&item.id), "muted item must not appear");
    });

    let resumed = block_on_memory(memory.set_item_status(SetItemStatusInput {
        scope: ManageScope::SelfGlobal,
        item_id: muted.id,
        expected_rev: muted.row_rev,
        status: MemoryStatus::Active,
    }))
    .unwrap();
    panel.update(&mut vcx, |p, cx| {
        p.sync_dialogue_memory_context(false, cx);
    });
    wait_until(&mut vcx, "picker shows resumed item", |v| {
        panel.read_with(v, |p, cx| {
            let dm = p.dialogue_memory.read(cx);
            dm.test_picker_ready()
                && dm.test_picker_ids().1.contains(&resumed.id)
        })
    });
    assert_eq!(
        spy.request_count(),
        0,
        "mute/resume/preview cycle must emit strictly 0 HTTP requests"
    );

    drop(spy);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[gpui::test]
fn t6a_05_delete_forgets_cascades_evicts_preview_survives_reopen_and_zero_leak(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) = open_memory_panel(cx, "t6a-05-delete");
    let spy = MockHttpSpyServer::start("MUST_NEVER_SEND");
    let _sid = configure_live_studio_spy(&panel, &mut vcx, &spy, "uid:t6a05");

    let canary_v1 = "T6A05_DEL_V1_CANARY_7711";
    let canary_v2 = "T6A05_DEL_V2_CANARY_7712";
    let canary_excerpt = "T6A05_DEL_EXCERPT_CANARY_7713";
    let created = block_on_memory(memory.create_item_with_excerpt(
        CreateItemInput {
            subject_id: SELF_SUBJECT_ID.into(),
            matter_id: None,
            category: MemoryCategory::Redline,
            title: "T6A05_SECRET_TITLE".into(),
            body: canary_v1.into(),
        },
        Some(canary_excerpt.into()),
    ))
    .unwrap();
    let updated = block_on_memory(memory.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: created.id,
        expected_rev: created.row_rev,
        category: MemoryCategory::Redline,
        title: "T6A05_SECRET_TITLE".into(),
        body: canary_v2.into(),
    }))
    .unwrap();

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &updated.id,
                updated.row_rev,
                false,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "item selected before delete", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });

    let forget = block_on_memory(memory.forget_item(ForgetItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: updated.id.clone(),
        expected_rev: updated.row_rev,
        include_archived: false,
    }))
    .unwrap();
    assert_eq!(forget.cleanup.state, flowy_memory::CleanupState::Completed);
    assert_eq!(forget.cleanup.wal_bytes, 0);

    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("删除后试探问答", cx);
        p.request_isolated_memory_qa(cx);
    });
    wait_until(&mut vcx, "deleted item evicted", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().is_empty()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        let notice = p
            .dialogue_memory
            .read(cx)
            .preview_notice()
            .map_or_default(|k| p.i18n.t(k));
        assert!(!notice.contains("T6A05_SECRET_TITLE"));
        assert!(!notice.contains(canary_v2));
    });
    assert_eq!(spy.request_count(), 0);

    panel.update(&mut vcx, |p, cx| p.set_memory_service(None, false, cx));
    drop(memory);
    let db_path = MemoryService::default_db_path(&root);
    let db_bytes = flowy_core::fs::read(&db_path).expect("read sqlite bytes");
    for needle in [canary_v1, canary_v2, canary_excerpt] {
        assert!(
            !db_bytes
                .windows(needle.len())
                .any(|w| w == needle.as_bytes()),
            "forgotten canary {needle} must not remain in memory.sqlite"
        );
    }
    let reopened = MemoryService::open(&db_path).expect("reopen memory");
    let gone = block_on_memory(reopened.get_manage_item(
        ManageScope::SelfGlobal,
        updated.id,
        true,
        reopened.current_query_generation(),
    ))
    .unwrap();
    assert!(matches!(
        gone,
        flowy_memory::ScopedReadOutcome::Fresh { value: None, .. }
    ));

    drop(reopened);
    drop(spy);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[gpui::test]
fn t6b_09_studio_preview_full_workflow_emits_strictly_zero_model_requests(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) =
        open_memory_panel(cx, "t6b-09-preview-zero");
    let spy = MockHttpSpyServer::start("MUST_NEVER_BE_CALLED");
    let _sid = configure_live_studio_spy(&panel, &mut vcx, &spy, "uid:t6b09");

    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "T6B09 事项".into(),
        contact_org: None,
    }))
    .unwrap();
    let mut items = Vec::new();
    for idx in 1..=5 {
        let it = block_on_memory(memory.create_item_with_excerpt(
            CreateItemInput {
                subject_id: matter_a.id.clone(),
                matter_id: Some(matter_a.id.clone()),
                category: MemoryCategory::Fact,
                title: format!("预览条目{idx}"),
                body: format!("T6B09_PREVIEW_BODY_{idx}"),
            },
            Some(format!("T6B09_EXCERPT_{idx}")),
        ))
        .unwrap();
        items.push(it);
    }

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_a.id.clone()), 0, cx);
        });
    });
    wait_until(&mut vcx, "matter A bound", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });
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
            dm.test_set_search("T6B09_PREVIEW", cx);
        });
    });
    wait_until(&mut vcx, "search ready", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            for item in &items {
                dm.test_select_candidate(
                    &item.id,
                    item.row_rev,
                    true,
                    false,
                    0,
                    cx,
                );
            }
        });
    });
    wait_until(&mut vcx, "all 5 preview items loaded", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 5
        })
    });

    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("仅打开预览确认后取消", cx);
        p.request_isolated_memory_qa(cx);
    });
    wait_until(&mut vcx, "confirm preview modal open", |v| {
        panel.read_with(v, |p, cx| {
            p.active_board_modal_scope(cx)
                == Some(crate::dialogue_memory::ISOLATED_QA_CONFIRM_SCOPE)
        })
    });
    assert!(panel.update(&mut vcx, |p, cx| {
        p.dismiss_overlay(crate::dialogue_memory::ISOLATED_QA_CONFIRM_SCOPE, cx)
    }));

    block_on_memory(memory.set_item_status(SetItemStatusInput {
        scope: ManageScope::Matter {
            matter_id: matter_a.id.clone(),
        },
        item_id: items[0].id.clone(),
        expected_rev: items[0].row_rev,
        status: MemoryStatus::Muted,
    }))
    .unwrap();
    block_on_memory(memory.forget_item(ForgetItemInput {
        scope: ManageScope::Matter {
            matter_id: matter_a.id,
        },
        item_id: items[1].id.clone(),
        expected_rev: items[1].row_rev,
        include_archived: false,
    }))
    .unwrap();
    panel.update(&mut vcx, StudioPanel::revalidate_dialogue_memory);
    wait_until(&mut vcx, "revalidated to 3 items", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 3
        })
    });

    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(None, 3, cx);
            dm.test_confirm_switch(cx);
        });
    });
    wait_until(&mut vcx, "cleared on unbind", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().is_empty()
        })
    });

    assert_eq!(
        spy.request_count(),
        0,
        "full Studio preview/search/confirm-cancel/revalidate/switch flow must send strictly 0 model requests"
    );

    drop(spy);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[gpui::test]
fn t6b_10_studio_ordinary_submit_and_failed_retry_with_active_preview_zero_leak(
    cx: &TestAppContext,
) {
    let (panel, mut vcx, root, memory) =
        open_memory_panel(cx, "t6b-10-submit-retry");
    let spy = MockHttpSpyServer::start("STUDIO_ORDINARY_OK");
    let sid = configure_live_studio_spy(&panel, &mut vcx, &spy, "uid:t6b10-a");

    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "T6B10 事项".into(),
        contact_org: None,
    }))
    .unwrap();
    let secret = block_on_memory(memory.create_item_with_excerpt(
        CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Redline,
            title: "T6B10_PRIVATE_TITLE".into(),
            body: "T6B10_PRIVATE_BODY_DO_NOT_SEND".into(),
        },
        Some("T6B10_PRIVATE_EXCERPT".into()),
    ))
    .unwrap();

    panel.update(&mut vcx, |p, cx| {
        p.agent.bind_opus_for_test(&sid).expect("bind opus");
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_trigger_select_matter(Some(matter_a.id.clone()), 0, cx);
        });
    });
    wait_until(&mut vcx, "matter bound", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &secret.id,
                secret.row_rev,
                true,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "secret preview active", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });

    panel.update(&mut vcx, |p, cx| {
        p.agent
            .apply_config_with_route(spy.llm(), Some(spy.route("uid:t6b10-b")))
            .expect("switch route");
        p.fill_prompt("普通消息含预览：先失败再重试", cx);
        p.send_prompt(cx);
    });
    vcx.run_until_parked();
    assert_eq!(spy.request_count(), 0, "rejected submit must send 0 HTTP");

    panel.update(&mut vcx, |p, cx| {
        if let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation,
            ..
        } = p.agent.session_route_status(&sid)
        {
            p.agent
                .confirm_session_route(&confirmation)
                .expect("confirm route");
        }
        p.sync_dialogue_memory_context(false, cx);
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &secret.id,
                secret.row_rev,
                true,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "secret preview active before retry", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.send_prompt(cx);
    });
    wait_until(&mut vcx, "retried ordinary submit reached spy", |v| {
        panel.update(v, |p, cx| {
            let updates = p.agent.drain_updates();
            if !updates.is_empty() {
                p.process_agent_updates(updates, cx);
            }
        });
        spy.request_count() >= 1
            && !panel
                .read_with(v, |p, _| p.agent.session_status(&sid).is_busy())
    });

    let bodies = spy.captured_bodies();
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].contains("普通消息含预览：先失败再重试"));
    for canary in [
        secret.id.as_str(),
        "T6B10_PRIVATE_TITLE",
        "T6B10_PRIVATE_BODY_DO_NOT_SEND",
        "T6B10_PRIVATE_EXCERPT",
    ] {
        assert!(
            !bodies[0].contains(canary),
            "ordinary submit / retry leaked private memory canary {canary}"
        );
    }

    drop(spy);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[gpui::test]
fn t6b_11_studio_work_revision_and_retry_with_parent_memory_zero_leak(
    cx: &TestAppContext,
) {
    use super::ui0b_work_revision::{
        draw_settled, install_revision_recorder, ok_dispatch,
        seed_two_revisable_works, wait_ready,
    };

    let root = crate::test_support::temp_test_path("t6b-11-rev-retry");
    seed_two_revisable_works(&root);
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let matter_a = block_on_memory(memory.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "T6B11 事项".into(),
        contact_org: None,
    }))
    .unwrap();
    let secret = block_on_memory(memory.create_item_with_excerpt(
        CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Redline,
            title: "T6B11_PRIVATE_TITLE".into(),
            body: "T6B11_PRIVATE_BODY_9914".into(),
        },
        Some("T6B11_PRIVATE_EXCERPT".into()),
    ))
    .unwrap();

    let slot: Rc<RefCell<Option<Entity<StudioPanel>>>> =
        Rc::new(RefCell::new(None));
    let slot_c = Rc::clone(&slot);
    let mut win_slot = None;
    let store_root = root.clone();
    let mem_c = memory.clone();
    cx.update(|cx| {
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(
                        Bounds::centered(None, size(px(1200.), px(800.)), cx),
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
                        let mut p = StudioPanel::new(
                            crate::test_support::test_studio_config(store_root),
                            ui,
                            window,
                            cx,
                        );
                        p.cloud_ready = true;
                        p.set_memory_service(Some(mem_c), false, cx);
                        p
                    });
                    *slot_c.borrow_mut() = Some(entity.clone());
                    entity
                },
            )
            .expect("open window");
        win_slot = Some(handle);
    });
    let panel = slot.borrow_mut().take().expect("panel");
    let mut vcx = VisualTestContext::from_window(win_slot.unwrap().into(), cx);
    wait_ready(&panel, &mut vcx);

    let (calls, senders) = install_revision_recorder(&panel, &mut vcx);
    panel.update(&mut vcx, |p, cx| {
        if p.agent.is_opus_session("r-rev") {
            p.agent.set_creation_enabled(true);
        } else {
            p.agent.bind_opus_for_test("r-rev").expect("bind opus");
        }
        block_on_memory(p.agent.bind_session_matter(
            &memory,
            "r-rev",
            Some(matter_a.id.clone()),
        ))
        .unwrap();
        p.open_session("r-rev", cx);
        p.sync_dialogue_memory_context(false, cx);
    });
    wait_until(&mut vcx, "matter bound on r-rev", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_verified_matter_id()
                == Some(matter_a.id.as_str())
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &secret.id,
                secret.row_rev,
                true,
                false,
                0,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "parent preview active", |v| {
        panel.read_with(v, |p, cx| {
            p.composer.read(cx).memory_preview_entries().len() == 1
        })
    });

    panel.update(&mut vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
        assert_eq!(p.composer.read(cx).memory_preview_entries(), []);
        p.fill_prompt("工单修订正文：更新页眉编号", cx);
        p.send_prompt(cx);
    });
    draw_settled(&mut vcx);
    let tx1 = senders.lock().unwrap().remove(0);
    tx1.resolve(Err("notice.agent_failed"));
    draw_settled(&mut vcx);

    let (req_id, edit_rev) = panel
        .read_with(&vcx, |p, _| {
            p.work_stage.revisions.retry_target("r-rev", "w-ok")
        })
        .expect("failed revision exposes retry target");
    panel.update(&mut vcx, |p, cx| {
        p.handle_work_stage_action(
            crate::work_stage::WorkStageAction::RetryRevision {
                root_session_id: "r-rev".into(),
                work_id: "w-ok".into(),
                req_id: req_id.clone(),
                edit_rev,
            },
            cx,
        );
    });
    draw_settled(&mut vcx);
    let tx2 = senders.lock().unwrap().remove(0);
    tx2.resolve(Ok(ok_dispatch("w-ok", "rcpt-t6b11-2")));
    draw_settled(&mut vcx);

    let recorded = calls.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2, "expected initial revision + retry");
    assert_eq!(recorded[0].req_id, recorded[1].req_id);
    for (idx, call) in recorded.iter().enumerate() {
        assert_eq!(call.body, "工单修订正文：更新页眉编号");
        for canary in [
            secret.id.as_str(),
            "T6B11_PRIVATE_TITLE",
            "T6B11_PRIVATE_BODY_9914",
            "T6B11_PRIVATE_EXCERPT",
        ] {
            assert!(
                !call.body.contains(canary),
                "work revision attempt #{idx} leaked canary {canary}"
            );
        }
    }

    drop(panel);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}
