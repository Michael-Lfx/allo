use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use flowy_agent::memory::{
    CreateItemInput, CreateSubjectInput, DialogueScope, ForgetItemInput,
    ManageScope, MemoryCategory, MemoryService, MemoryStatus, SELF_SUBJECT_ID,
    SetItemStatusInput, SubjectKind, UpdateItemInput,
};
use flowy_agent::{LlmConfig, ServiceRouteDescriptor};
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
    let _ = std::fs::remove_dir_all(&root);
}
