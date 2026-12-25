use std::time::{Duration, Instant};

use flowy_agent::{
    AgentHandle, LlmConfig, PromptSubmission, VerifiedDirectUserMessage,
    sha256_bytes,
};
use flowy_memory::{
    CleanupReport, CleanupState, CreateItemInput, CreateSubjectInput,
    DEFAULT_PAGE_LIMIT, ForgetItemInput, ForgetOutcome,
    MAX_SOURCE_EXCERPT_CHARS, ManageScope, MemoryCategory, MemoryService,
    MemoryStatus, SELF_SUBJECT_ID, SubjectKind, UpdateItemInput,
    UpdateSubjectInput,
};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, accesskit};
use gpui_kit::test::TestQueryExt as _;

use super::controller::LocalMemoryController;
use super::picker_menu::format_subject_option_label;
use super::state::{
    ConflictLatestState, DiscardReturnTarget, MemoryEditorMode,
    MemoryEditorTargetKind, MemoryFormError, MemoryLoadState, MemoryPageBanner,
    MemoryPicker, MemoryTab, disambiguated_matter_name_by_id,
    scope_label_for_item, subject_disambiguation_suffix,
};
use crate::app::personalization::controller::Tab;
use crate::app::{
    FlowyApp, Screen, Section,
    shell::conversation_actions::ConversationActionEvent,
    state::ActiveDialog,
    test_support::{open_sized_app, settle_frames, test_root},
};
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
        assert!(Instant::now() < deadline, "memory service op timed out");
        std::thread::sleep(Duration::from_millis(5));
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
        assert!(
            Instant::now() < deadline,
            "{label} timed out after {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn memory_ctrl(
    app: &Entity<FlowyApp>,
    vcx: &VisualTestContext,
) -> Entity<LocalMemoryController> {
    app.read_with(vcx, |app, cx| {
        app.personalization.read(cx).local_memory().clone()
    })
}

fn wait_for_ready(
    ctrl: &Entity<LocalMemoryController>,
    vcx: &mut VisualTestContext,
    label: &str,
) {
    wait_until(vcx, label, |vcx| {
        ctrl.read_with(vcx, |c, _| c.load_state == MemoryLoadState::Ready)
    });
}

fn open_memory_page(
    app: &Entity<FlowyApp>,
    vcx: &mut VisualTestContext,
    locale: Locale,
) -> Entity<LocalMemoryController> {
    app.update(vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::More;
        app.i18n.set_locale(locale);
        app.open_memory_management(cx);
    });
    let ctrl = memory_ctrl(app, vcx);
    wait_for_ready(&ctrl, vcx, "open memory management ready");
    settle_frames(vcx);
    ctrl
}

fn create_item_via_editor(
    ctrl: &Entity<LocalMemoryController>,
    vcx: &mut VisualTestContext,
    category: MemoryCategory,
    title: &str,
    body: &str,
    label: &str,
) {
    ctrl.update(vcx, |c, cx| {
        c.open_add_item_editor(cx);
        c.set_editor_category(category, cx);
    });
    settle_frames(vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title.update(cx, |s, cx| {
                s.set_value(title, window, cx);
            });
            c.item_body.update(cx, |s, cx| {
                s.set_value(body, window, cx);
            });
            c.mark_item_editor_touched(cx);
            c.submit_item_editor(cx);
        });
    });
    wait_until(vcx, label, |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.is_none() && c.load_state == MemoryLoadState::Ready
        })
    });
    settle_frames(vcx);
}

fn create_subject_via_editor(
    ctrl: &Entity<LocalMemoryController>,
    vcx: &mut VisualTestContext,
    kind: SubjectKind,
    name: &str,
    org: Option<&str>,
    label: &str,
) -> String {
    ctrl.update(vcx, |c, cx| {
        c.open_create_subject_editor(kind, cx);
    });
    settle_frames(vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.subject_name.update(cx, |s, cx| {
                s.set_value(name, window, cx);
            });
            if let Some(org_val) = org {
                c.contact_org.update(cx, |s, cx| {
                    s.set_value(org_val, window, cx);
                });
            }
            c.mark_subject_editor_touched(cx);
            c.submit_subject_editor(cx);
        });
    });
    wait_until(vcx, label, |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.subject_editor.is_none() && c.load_state == MemoryLoadState::Ready
        })
    });
    settle_frames(vcx);
    ctrl.read_with(vcx, |c, _| match kind {
        SubjectKind::Matter => c
            .selected_matter_id
            .clone()
            .expect("created matter should be selected"),
        SubjectKind::Contact => c
            .selected_contact_id
            .clone()
            .expect("created contact should be selected"),
        SubjectKind::SelfSubject => {
            panic!("create_subject_via_editor only supports Matter or Contact")
        }
    })
}

fn find_visible_button_bounds(
    vcx: &mut VisualTestContext,
    label: &str,
) -> gpui::Bounds<gpui::Pixels> {
    vcx.update(|window, _| {
        window
            .find_all_by_label(label)
            .into_iter()
            .find(|node| {
                node.role() == Some(accesskit::Role::Button) && node.visible()
            })
            .unwrap_or_else(|| panic!("missing visible button {label:?}"))
            .bounds()
    })
}

#[gpui::test]
fn dm15_entry_preserves_legacy_profile_and_knowledge_and_opens_memory_management(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-entry");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    // MemoryService must be opened at `<store_root>/memory.sqlite`.
    assert!(
        matches!(flowy_core::fs::exists(root.join("memory.sqlite")), Ok(true)),
        "FlowyApp must open memory.sqlite under store_root"
    );

    let (
        manage_zh,
        back_zh,
        title_zh,
        add_zh,
        self_tab,
        matters_tab,
        contacts_tab,
        knowledge_tab,
    ) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::More;
        app.i18n.set_locale(Locale::ZhCn);
        cx.notify();
        (
            app.t("memory.manage_entry"),
            app.t("memory.back"),
            app.t("memory.title"),
            app.t("memory.add_item"),
            app.t("memory.tab_self"),
            app.t("memory.tab_matters"),
            app.t("memory.tab_contacts"),
            app.t("more.knowledge"),
        )
    });
    assert_eq!(manage_zh, "管理记忆");
    assert_eq!(title_zh, "记忆");
    assert_eq!(add_zh, "添加记忆");
    assert_eq!(self_tab, "关于我");
    assert_eq!(matters_tab, "事项");
    assert_eq!(contacts_tab, "联系人");
    settle_frames(&mut vcx);

    // 1. Legacy `@knowledge` add & remove remain 100% functional.
    let legacy_id = vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.personalization.update(cx, |ctrl, cx| {
                ctrl.select_tab(Tab::Knowledge, cx);
                ctrl.knowledge_name().update(cx, |s, cx| {
                    s.set_value("LegacyStyle", window, cx);
                });
                ctrl.knowledge_usage().update(cx, |s, cx| {
                    s.set_value("Docs", window, cx);
                });
                ctrl.knowledge_body().update(cx, |s, cx| {
                    s.set_value("Keep concise", window, cx);
                });
                ctrl.commit_knowledge(cx);
                assert_eq!(ctrl.knowledge().len(), 1);
                ctrl.knowledge()[0].id.clone()
            })
        })
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.personalization.update(cx, |ctrl, cx| {
            ctrl.remove_knowledge(&legacy_id, cx);
            assert_eq!(ctrl.knowledge().len(), 0);
            ctrl.select_tab(Tab::Profile, cx);
        });
    });
    settle_frames(&mut vcx);

    // 2. Clicking「管理记忆」opens standalone Memory Management page.
    let manage_bounds = find_visible_button_bounds(&mut vcx, &manage_zh);
    vcx.simulate_click(manage_bounds.center(), Modifiers::none());
    let ctrl = memory_ctrl(&app, &vcx);
    wait_for_ready(&ctrl, &mut vcx, "memory management opened via button");
    settle_frames(&mut vcx);

    assert!(app.read_with(&vcx, |app, cx| {
        app.personalization.read(cx).is_memory_management_open()
    }));
    vcx.update(|window, _| {
        for label in [&back_zh, &add_zh, &self_tab, &matters_tab, &contacts_tab]
        {
            let found = window
                .find_all_by_label(label)
                .iter()
                .any(gpui_kit::test::ElementSnapshot::visible);
            assert!(
                found,
                "Memory Management view must display visible control {label:?}"
            );
        }
    });

    // 3. Clicking「返回」returns to Personalization Profile/Knowledge shell.
    let back_bounds = find_visible_button_bounds(&mut vcx, &back_zh);
    vcx.simulate_click(back_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(!app.read_with(&vcx, |app, cx| {
        app.personalization.read(cx).is_memory_management_open()
    }));
    vcx.update(|window, _| {
        assert!(
            window
                .find_all_by_label(&knowledge_tab)
                .iter()
                .any(gpui_kit::test::ElementSnapshot::visible),
            "Personalization Knowledge tab must remain reachable after returning"
        );
    });

    // 4. Host entry `open_memory_management` (reusable by PR-5) navigates from Studio to Memory Management.
    app.update(&mut vcx, |app, cx| {
        app.section = Section::Studio;
        app.open_memory_management(cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "host open_memory_management");
    assert_eq!(app.read_with(&vcx, |app, _| app.section), Section::More);
    assert!(app.read_with(&vcx, |app, cx| {
        app.personalization.read(cx).is_memory_management_open()
    }));

    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Studio, cx);
        let paused = ctrl.read(cx).subjects_epoch;
        app.open_memory_management(cx);
        assert_eq!(ctrl.read(cx).subjects_epoch, paused.wrapping_add(1));
        assert_eq!(ctrl.read(cx).load_state, MemoryLoadState::Refreshing);
    });
    wait_for_ready(&ctrl, &mut vcx, "return to memory management");

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_locales_and_dual_theme_render_cleanly_with_honest_copy(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-locale-theme");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    app.update(&mut vcx, |app, _| {
        app.i18n.set_locale(Locale::ZhCn);
        assert_eq!(
            app.t("memory.forget_confirm_body"),
            "将删除这条记忆和修改历史，无法撤销。不会删除原聊天、已交付文件或备份。"
        );
        assert_eq!(
            app.t("memory.empty_initial_title"),
            "还没有记忆，添加第一条"
        );
        assert_eq!(
            app.t("memory.empty_no_match_title"),
            "没有匹配的记忆，清除筛选"
        );
        assert_eq!(app.t("memory.cleanup_pending"), "已忘记，本机清理中");
        assert!(app.t("memory.self_boundary_hint").contains("审批"));

        app.i18n.set_locale(Locale::En);
        for key in [
            "memory.manage_entry",
            "memory.title",
            "memory.forget_confirm_body",
            "memory.empty_initial_title",
            "memory.empty_no_match_title",
            "memory.cleanup_pending",
            "memory.self_boundary_hint",
        ] {
            let translated = app.t(key);
            assert_ne!(
                translated, key,
                "English locale must provide real translation for {key}"
            );
        }
    });

    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Preference,
        "输出语言",
        "默认中文回复",
        "seed item for theme/locale render matrix",
    );

    // Render page + editor + detail + stacked forget confirm across Light/Dark x ZhCn/En.
    let item_id = ctrl.read_with(&vcx, |c, _| c.items[0].id.clone());
    for (locale, dark) in [
        (Locale::ZhCn, false),
        (Locale::ZhCn, true),
        (Locale::En, false),
        (Locale::En, true),
    ] {
        app.update(&mut vcx, |app, cx| {
            app.i18n.set_locale(locale);
            app.prefs.theme = if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            app.theme.dark = dark;
            cx.notify();
        });
        settle_frames(&mut vcx);

        ctrl.update(&mut vcx, |c, cx| {
            c.open_detail(item_id.clone(), cx);
        });
        wait_until(&mut vcx, "detail loaded in theme/locale loop", |vcx| {
            ctrl.read_with(vcx, |c, _| c.detail_item_for_test().is_some())
        });
        settle_frames(&mut vcx);
        assert!(vcx.debug_bounds("memory-detail-dialog-bounds").is_some());

        ctrl.update(&mut vcx, LocalMemoryController::open_forget_confirm);
        settle_frames(&mut vcx);
        assert!(vcx.debug_bounds("memory-forget-confirm-bounds").is_some());

        ctrl.update(&mut vcx, LocalMemoryController::cancel_forget_confirm);
        ctrl.update(&mut vcx, LocalMemoryController::close_detail);
        settle_frames(&mut vcx);
    }

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_self_groups_add_edit_history_and_conflict_preserves_draft(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-self-conflict");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    // 1. Validation failure preserves entered title while reporting empty body.
    ctrl.update(&mut vcx, LocalMemoryController::open_add_item_editor);
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title.update(cx, |s, cx| {
                s.set_value("未填正文草稿", window, cx);
            });
            c.mark_item_editor_touched(cx);
            c.submit_item_editor(cx);
        });
    });
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, cx| {
        let ed = c.editor.as_ref().expect("editor stays open on error");
        assert_eq!(ed.error, Some(MemoryFormError::BodyEmpty));
        assert_eq!(c.item_title.read(cx).value().as_str(), "未填正文草稿");
    });
    ctrl.update(&mut vcx, LocalMemoryController::confirm_discard_draft);
    settle_frames(&mut vcx);

    // 2. Add 1 Redline, 1 Preference, and 1 Fact under「关于我」.
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Redline,
        "禁止自动外发",
        "未确认前不得外发任何客户邮件",
        "create redline item",
    );
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Preference,
        "周报格式",
        "先结论后细节，每点不超过两行",
        "create preference item",
    );
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Fact,
        "合成预算基线",
        "合成示例：报价上限 32万",
        "create fact item",
    );

    // Verify all 3 group sections, redline disclaimer, and item cards are painted & visible.
    let hint_text =
        app.read_with(&vcx, |a, _| a.t("memory.self_boundary_hint"));
    for selector in [
        "memory-group-redlines",
        "memory-group-preferences",
        "memory-group-other",
    ] {
        let bounds = vcx.debug_bounds(selector).unwrap_or_else(|| {
            panic!("expected painted self-tab group {selector}")
        });
        assert!(
            bounds.size.height > gpui::px(0.),
            "group {selector} must have non-zero painted height"
        );
    }
    vcx.update(|window, _| {
        for label in [&hint_text, "禁止自动外发", "周报格式", "合成预算基线"]
        {
            assert!(
                window
                    .find_all_by_label(label)
                    .iter()
                    .any(gpui_kit::test::ElementSnapshot::visible),
                "expected visible self-tab hint/card {label:?}"
            );
        }
    });

    // 3. Open Detail on Fact item, verify rev 1 + manual source, edit rev 1 -> 2.
    let fact_id = ctrl.read_with(&vcx, |c, _| {
        c.items
            .iter()
            .find(|i| i.title == "合成预算基线")
            .expect("fact item exists")
            .id
            .clone()
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.open_detail(fact_id.clone(), cx);
    });
    wait_until(&mut vcx, "detail loaded rev 1", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.detail_item_for_test().is_some_and(|i| i.row_rev == 1)
        })
    });
    settle_frames(&mut vcx);

    ctrl.update(&mut vcx, LocalMemoryController::open_edit_item_from_detail);
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_body.update(cx, |s, cx| {
                s.set_value("合成示例：报价上限 33万", window, cx);
            });
            c.mark_item_editor_touched(cx);
            c.submit_item_editor(cx);
        });
    });
    wait_until(&mut vcx, "edit saved rev 2", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.is_none()
                && c.load_state == MemoryLoadState::Ready
                && c.detail_item_for_test().is_some_and(|i| i.row_rev == 2)
        })
    });
    settle_frames(&mut vcx);

    // List must show ONLY the new body (33万), never stale 32万.
    ctrl.read_with(&vcx, |c, _| {
        let fact = c
            .items
            .iter()
            .find(|i| i.id == fact_id)
            .expect("updated fact in list");
        assert!(fact.body_preview.contains("33万"));
        assert!(!fact.body_preview.contains("32万"));
    });

    // Expand read-only history: newest rev first labeled「当时的内容」with 32万.
    ctrl.update(&mut vcx, LocalMemoryController::toggle_detail_history);
    wait_until(&mut vcx, "history loaded", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.history_entries_for_test().is_some_and(|h| h.len() == 1)
        })
    });
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, _| {
        let hist = c.history_entries_for_test().expect("history loaded");
        assert_eq!(hist[0].row_rev, 1);
        assert!(hist[0].prev_body.contains("32万"));
    });

    // 4. Concurrent edit conflict: open editor at rev 2, user enters unsaved draft,
    // external writer bumps rev 2 -> 3, UI save hits Conflict while preserving draft!
    ctrl.update(&mut vcx, LocalMemoryController::open_edit_item_from_detail);
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_body.update(cx, |s, cx| {
                s.set_value("用户本地草稿：报价上限 34万", window, cx);
            });
            c.mark_item_editor_touched(cx);
        });
    });
    settle_frames(&mut vcx);

    // External update rev 2 -> 3 via independent MemoryService connection.
    let db_path = root.join("memory.sqlite");
    let ext_svc = MemoryService::open(&db_path).expect("open external service");
    let ext_updated = block_on_memory(ext_svc.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: fact_id.clone(),
        expected_rev: 2,
        category: MemoryCategory::Fact,
        title: "合成预算基线".to_owned(),
        body: "外部并发版本：报价上限 35万".to_owned(),
    }))
    .expect("external rev 2->3 succeeds");
    assert_eq!(ext_updated.row_rev, 3);
    drop(ext_svc);

    // Submitting stale rev 2 triggers Conflict, loads latest rev 3, AND keeps user draft!
    ctrl.update(&mut vcx, LocalMemoryController::submit_item_editor);
    wait_until(&mut vcx, "conflict latest fetched", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor
                .as_ref()
                .and_then(|e| e.conflict.as_ref())
                .is_some_and(|cf| {
                    matches!(cf.latest, ConflictLatestState::Loaded(_))
                })
        })
    });
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, cx| {
        let ed = c.editor.as_ref().expect("editor remains open on conflict");
        let cf = ed.conflict.as_ref().expect("conflict state present");
        assert_eq!(cf.expected_rev, 2);
        assert_eq!(cf.current_rev, 3);
        let ConflictLatestState::Loaded(latest) = &cf.latest else {
            panic!("expected loaded latest item");
        };
        assert!(latest.body.contains("35万"));
        assert_eq!(
            c.detail_item_for_test().map(|i| i.row_rev),
            Some(3),
            "loaded conflict latest MUST also sync open Detail"
        );
        assert_eq!(
            c.item_body.read(cx).value().as_str(),
            "用户本地草稿：报价上限 34万",
            "user draft MUST be preserved on optimistic-lock conflict"
        );
    });

    // Rebase onto rev 3 keeping draft -> submit succeeds at rev 4!
    ctrl.update(&mut vcx, LocalMemoryController::rebase_conflict_keep_draft);
    ctrl.update(&mut vcx, LocalMemoryController::submit_item_editor);
    wait_until(&mut vcx, "rebased edit saved rev 4", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.is_none()
                && c.load_state == MemoryLoadState::Ready
                && c.detail_item_for_test().is_some_and(|i| i.row_rev == 4)
        })
    });
    ctrl.update(&mut vcx, LocalMemoryController::toggle_detail_history);
    wait_until(&mut vcx, "3 history entries newest-first", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.history_entries_for_test().is_some_and(|h| h.len() == 3)
        })
    });
    ctrl.read_with(&vcx, |c, _| {
        let hist = c.history_entries_for_test().expect("history");
        assert_eq!(
            hist.iter().map(|h| h.row_rev).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert!(hist[0].prev_body.contains("35万"));
        assert!(hist[1].prev_body.contains("33万"));
        assert!(hist[2].prev_body.contains("32万"));
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_matters_responsive_wide_narrow_crud_search_isolation_and_archive_restore(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-matters");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    // Switch to Matters tab and verify wide split pane via PrepaintBounds.
    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Matters, cx));
    wait_for_ready(&ctrl, &mut vcx, "matters tab ready");
    settle_frames(&mut vcx);
    assert!(!ctrl.read_with(&vcx, |c, _| c.is_narrow));
    assert!(vcx.debug_bounds("memory-wide-split-pane").is_some());

    // Create Matter A & Matter B.
    let matter_a = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Matter,
        "合成事项甲",
        None,
        "create matter A",
    );
    let matter_b = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Matter,
        "合成事项乙",
        None,
        "create matter B",
    );

    // Rename Matter A using expected_rev.
    let matter_a_subject = ctrl.read_with(&vcx, |c, _| {
        c.matters
            .iter()
            .find(|m| m.id == matter_a)
            .expect("matter A exists")
            .clone()
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.open_edit_subject_editor(matter_a_subject, cx);
    });
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.subject_name.update(cx, |s, cx| {
                s.set_value("合成事项甲-已改名", window, cx);
            });
            c.mark_subject_editor_touched(cx);
            c.submit_subject_editor(cx);
        });
    });
    wait_until(&mut vcx, "matter A renamed", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.subject_editor.is_none()
                && c.matters
                    .iter()
                    .any(|m| m.id == matter_a && m.name == "合成事项甲-已改名")
        })
    });

    // Add bound item under Matter A and distinct item under Matter B.
    ctrl.update(&mut vcx, |c, cx| c.select_matter(matter_a.clone(), cx));
    wait_for_ready(&ctrl, &mut vcx, "select matter A");
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Fact,
        "甲专项条款",
        "专属暗号 ALPHA_SCOPE_TOKEN",
        "create item in matter A",
    );
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.items[0].matter_id.clone()),
        Some(matter_a.clone())
    );

    ctrl.update(&mut vcx, |c, cx| c.select_matter(matter_b.clone(), cx));
    wait_for_ready(&ctrl, &mut vcx, "select matter B");
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Fact,
        "乙专项条款",
        "专属暗号 BETA_SCOPE_TOKEN",
        "create item in matter B",
    );

    // Search isolation: searching ALPHA_SCOPE_TOKEN inside Matter B yields 0 hits; inside Matter A yields 1 hit.
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.search_query.update(cx, |s, cx| {
                s.set_value("ALPHA_SCOPE_TOKEN", window, cx);
            });
            c.on_search_changed(cx);
        });
    });
    wait_for_ready(&ctrl, &mut vcx, "search ALPHA in matter B");
    assert!(
        ctrl.read_with(&vcx, |c, _| c.items.is_empty()),
        "Matter B search must NEVER leak Matter A items"
    );

    ctrl.update(&mut vcx, |c, cx| c.select_matter(matter_a.clone(), cx));
    wait_for_ready(&ctrl, &mut vcx, "search ALPHA in matter A");
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.items.len()), 1);
    ctrl.update(&mut vcx, LocalMemoryController::clear_filters);
    wait_for_ready(&ctrl, &mut vcx, "clear filters");

    // Archive Matter A -> disappears from active list -> enable「查看已归档」-> inspect -> Restore.
    let matter_a_rev = ctrl.read_with(&vcx, |c, _| {
        c.matters
            .iter()
            .find(|m| m.id == matter_a)
            .expect("matter A rev")
            .row_rev
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.archive_or_restore_subject(matter_a.clone(), matter_a_rev, true, cx);
    });
    wait_until(&mut vcx, "matter A archived", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.load_state == MemoryLoadState::Ready
                && !c.matters.iter().any(|m| m.id == matter_a)
        })
    });

    // Enable archived browsing -> Matter A visible & archived; restore brings it back.
    ctrl.update(&mut vcx, |c, cx| c.set_show_archived(true, cx));
    wait_until(&mut vcx, "archived matters listed", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.load_state == MemoryLoadState::Ready
                && c.matters.iter().any(|m| m.id == matter_a && m.archived)
        })
    });
    ctrl.update(&mut vcx, |c, cx| c.select_matter(matter_a.clone(), cx));
    wait_for_ready(&ctrl, &mut vcx, "archived matter items loaded");
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.items.len()), 1);

    let archived_rev = ctrl.read_with(&vcx, |c, _| {
        c.matters
            .iter()
            .find(|m| m.id == matter_a)
            .expect("archived matter A")
            .row_rev
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.archive_or_restore_subject(matter_a.clone(), archived_rev, false, cx);
    });
    wait_until(&mut vcx, "matter A restored", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.load_state == MemoryLoadState::Ready
                && c.matters.iter().any(|m| m.id == matter_a && !m.archived)
        })
    });
    drop(app);

    // Narrow layout (680x640): single-column step-in via PrepaintBounds.
    let (narrow_app, mut narrow_vcx) = open_sized_app(cx, &root, 680., 640.);
    let narrow_ctrl =
        open_memory_page(&narrow_app, &mut narrow_vcx, Locale::ZhCn);
    narrow_ctrl.update(&mut narrow_vcx, |c, cx| {
        c.select_tab(MemoryTab::Matters, cx);
    });
    wait_for_ready(&narrow_ctrl, &mut narrow_vcx, "narrow matters ready");
    settle_frames(&mut narrow_vcx);

    assert!(
        narrow_ctrl.read_with(&narrow_vcx, |c, _| c.is_narrow),
        "680px viewport must trigger PrepaintBounds narrow mode"
    );
    assert!(
        narrow_vcx
            .debug_bounds("memory-narrow-subject-list")
            .is_some(),
        "narrow layout starts on single-column subject list"
    );

    narrow_ctrl.update(&mut narrow_vcx, |c, cx| {
        c.select_matter(matter_a.clone(), cx);
    });
    wait_for_ready(&narrow_ctrl, &mut narrow_vcx, "narrow step-in matter A");
    settle_frames(&mut narrow_vcx);
    assert!(
        narrow_vcx
            .debug_bounds("memory-narrow-content-pane")
            .is_some(),
        "selecting a matter in narrow layout steps into content pane"
    );

    narrow_ctrl
        .update(&mut narrow_vcx, LocalMemoryController::leave_narrow_pane);
    settle_frames(&mut narrow_vcx);
    assert!(
        narrow_vcx
            .debug_bounds("memory-narrow-subject-list")
            .is_some(),
        "back button returns to narrow subject list"
    );

    drop(narrow_app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_contacts_duplicate_names_scope_filter_and_global_confirmation(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-contacts");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    // Seed 1 active Matter and 2 Contacts with IDENTICAL name + distinct org.
    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Matters, cx));
    wait_for_ready(&ctrl, &mut vcx, "matters tab");
    let matter_id = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Matter,
        "年度项目",
        None,
        "create matter for contact test",
    );

    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Contacts, cx));
    wait_for_ready(&ctrl, &mut vcx, "contacts tab");
    let contact_1 = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Contact,
        "林总监",
        Some("甲合作方"),
        "create duplicate-name contact 1",
    );
    let contact_2 = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Contact,
        "林总监",
        Some("乙合作方"),
        "create duplicate-name contact 2",
    );
    assert_ne!(
        contact_1, contact_2,
        "duplicate contact names must have distinct stable IDs"
    );
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.contacts.len()), 2);

    // Selecting Contact 1 defaults to Global scope (`matter_id == None`).
    ctrl.update(&mut vcx, |c, cx| c.select_contact(contact_1.clone(), cx));
    wait_for_ready(&ctrl, &mut vcx, "select contact 1");
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.contact_scope_matter_id.clone()),
        None
    );

    // Adding a Global contact memory MUST require explicit global confirmation first.
    ctrl.update(&mut vcx, LocalMemoryController::open_add_item_editor);
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title.update(cx, |s, cx| {
                s.set_value("沟通习惯", window, cx);
            });
            c.item_body.update(cx, |s, cx| {
                s.set_value("喜欢先看三点摘要", window, cx);
            });
            c.mark_item_editor_touched(cx);
            c.submit_item_editor(cx);
        });
    });
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, cx| {
        let ed = c.editor.as_ref().expect("blocked until global confirmed");
        assert_eq!(ed.error, Some(MemoryFormError::GlobalConfirmRequired));
        assert_eq!(c.item_title.read(cx).value().as_str(), "沟通习惯");
    });

    // Confirm global scope -> save succeeds with `matter_id == None`.
    ctrl.update(&mut vcx, |c, cx| {
        c.set_editor_global_contact_confirmed(true, cx);
        c.submit_item_editor(cx);
    });
    wait_until(&mut vcx, "global contact item saved", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.is_none()
                && c.load_state == MemoryLoadState::Ready
                && c.items.len() == 1
        })
    });
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.items[0].matter_id.clone()),
        None
    );

    // Adding a contact item from inside a Matter context defaults scope to THAT Matter!
    ctrl.update(&mut vcx, |c, cx| {
        c.select_tab(MemoryTab::Matters, cx);
        c.select_matter(matter_id.clone(), cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "matter context ready");
    ctrl.update(&mut vcx, |c, cx| {
        c.open_add_item_editor(cx);
        c.set_editor_target_kind(MemoryEditorTargetKind::Contact, cx);
        c.set_editor_subject(contact_1.clone(), cx);
    });
    settle_frames(&mut vcx);
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| {
            c.editor.as_ref().and_then(|e| e.matter_id.clone())
        }),
        Some(matter_id.clone()),
        "contact item added from Matter view must default to that Matter scope"
    );
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title.update(cx, |s, cx| {
                s.set_value("本项目对接窗口", window, cx);
            });
            c.item_body.update(cx, |s, cx| {
                s.set_value("仅在年度项目内负责终审", window, cx);
            });
            c.mark_item_editor_touched(cx);
            c.submit_item_editor(cx);
        });
    });
    wait_until(&mut vcx, "contact-in-matter item saved", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.is_none() && c.load_state == MemoryLoadState::Ready
        })
    });
    assert!(
        ctrl.read_with(&vcx, |c, _| c.items.is_empty()),
        "Matter management list must NOT display Contact notes bound to that Matter"
    );

    // Switch back to Contacts -> Contact 1: Global shows 1 item; switching scope to Matter shows the Matter item.
    ctrl.update(&mut vcx, |c, cx| {
        c.select_tab(MemoryTab::Contacts, cx);
        c.select_contact(contact_1.clone(), cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "contact 1 global scope");
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.items.len()), 1);
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.items[0].title.clone()),
        "沟通习惯"
    );

    ctrl.update(&mut vcx, |c, cx| {
        c.set_contact_scope_matter(Some(matter_id.clone()), cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "contact 1 matter scope");
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.items.len()), 1);
    let scoped_item_id = ctrl.read_with(&vcx, |c, _| c.items[0].id.clone());
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.items[0].title.clone()),
        "本项目对接窗口"
    );

    // Editing NEVER moves subject_id or matter_id even if setters are called.
    ctrl.update(&mut vcx, |c, cx| {
        c.open_detail(scoped_item_id.clone(), cx);
    });
    wait_until(&mut vcx, "contact-in-matter detail loaded", |vcx| {
        ctrl.read_with(vcx, |c, _| c.detail_item_for_test().is_some())
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.open_edit_item_from_detail(cx);
        c.set_editor_target_kind(MemoryEditorTargetKind::SelfSubject, cx);
        c.set_editor_subject(contact_2.clone(), cx);
        c.set_editor_contact_matter_scope(None, cx);
    });
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, _| {
        let ed = c.editor.as_ref().expect("edit modal open");
        assert_eq!(ed.subject_id.as_deref(), Some(contact_1.as_str()));
        assert_eq!(ed.matter_id.as_deref(), Some(matter_id.as_str()));
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_pause_resume_honest_forget_focus_cleanup_pending_and_reopen_persistence(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-forget");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Preference,
        "常驻偏好",
        "保留项：输出保持条理",
        "create keep item",
    );
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Fact,
        "待遗忘条目",
        "敏感旧内容_MUST_VANISH",
        "create victim item",
    );
    let victim_id = ctrl.read_with(&vcx, |c, _| {
        c.items
            .iter()
            .find(|i| i.title == "待遗忘条目")
            .expect("victim exists")
            .id
            .clone()
    });

    // 1. Pause (`Active -> Muted`) removes item from default list; `显示已暂停` reveals it; Resume restores it.
    ctrl.update(&mut vcx, |c, cx| c.open_detail(victim_id.clone(), cx));
    wait_until(&mut vcx, "victim detail loaded", |vcx| {
        ctrl.read_with(vcx, |c, _| c.detail_item_for_test().is_some())
    });
    ctrl.update(&mut vcx, LocalMemoryController::toggle_detail_item_status);
    wait_until(&mut vcx, "victim muted", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.load_state == MemoryLoadState::Ready
                && c.detail_item_for_test()
                    .is_some_and(|i| i.status == MemoryStatus::Muted)
        })
    });
    assert!(
        !ctrl.read_with(&vcx, |c, _| {
            c.items.iter().any(|i| i.id == victim_id)
        }),
        "muted item must disappear from default active list"
    );

    ctrl.update(&mut vcx, |c, cx| c.set_show_muted(true, cx));
    wait_for_ready(&ctrl, &mut vcx, "show muted items");
    assert!(ctrl.read_with(&vcx, |c, _| {
        c.items
            .iter()
            .any(|i| i.id == victim_id && i.status == MemoryStatus::Muted)
    }));

    ctrl.update(&mut vcx, LocalMemoryController::toggle_detail_item_status);
    wait_until(&mut vcx, "victim resumed", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.load_state == MemoryLoadState::Ready
                && c.detail_item_for_test()
                    .is_some_and(|i| i.status == MemoryStatus::Active)
        })
    });
    ctrl.update(&mut vcx, |c, cx| c.set_show_muted(false, cx));
    wait_for_ready(&ctrl, &mut vcx, "hide muted after resume");
    assert!(
        ctrl.read_with(&vcx, |c, _| {
            c.items.iter().any(|i| i.id == victim_id)
        })
    );

    // 2. Open stacked Forget Confirm -> default focus MUST land on Cancel (`取消`).
    ctrl.update(&mut vcx, LocalMemoryController::open_forget_confirm);
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryForgetConfirm
    );
    let cancel_focused = vcx.update(|window, cx| {
        ctrl.read(cx).forget_cancel_focus.is_focused(window)
    });
    assert!(
        cancel_focused,
        "stacked Forget confirmation MUST place default focus on Cancel"
    );

    // 3. Real Esc keystroke on stacked Forget Confirm closes ONLY the confirm modal and returns to Detail.
    vcx.simulate_keystrokes("escape");
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryDetail
    );

    // 4. Pre-commit conflict closes ForgetConfirm, returns to refreshed Detail with conflict banner!
    ctrl.update(&mut vcx, LocalMemoryController::open_forget_confirm);
    settle_frames(&mut vcx);
    let db_path = root.join("memory.sqlite");
    let ext_svc = MemoryService::open(&db_path).expect("open external service");
    let cur_rev = ctrl.read_with(&vcx, |c, _| {
        c.detail_item_for_test().expect("detail item").row_rev
    });
    let bumped = block_on_memory(ext_svc.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: victim_id.clone(),
        expected_rev: cur_rev,
        category: MemoryCategory::Fact,
        title: "待遗忘条目".to_owned(),
        body: "外部修改后的待遗忘内容".to_owned(),
    }))
    .expect("bump rev before forget");
    drop(ext_svc);

    ctrl.update(&mut vcx, LocalMemoryController::confirm_forget);
    wait_until(
        &mut vcx,
        "forget conflict returns to refreshed detail",
        |vcx| {
            app.read_with(vcx, |a, _| {
                a.active_dialog == ActiveDialog::MemoryDetail
            }) && ctrl.read_with(vcx, |c, _| {
                c.forget.is_none()
                    && c.detail.as_ref().is_some_and(|d| {
                        !d.loading
                            && d.error == Some("memory.forget_failed_conflict")
                            && d.item
                                .as_ref()
                                .is_some_and(|i| i.row_rev == bumped.row_rev)
                    })
            })
        },
    );

    // 5. Re-open Forget Confirm on refreshed rev -> confirm -> closes Detail + Confirm, restores focus to header!
    ctrl.update(&mut vcx, LocalMemoryController::open_forget_confirm);
    settle_frames(&mut vcx);
    ctrl.update(&mut vcx, LocalMemoryController::confirm_forget);
    wait_until(&mut vcx, "forget committed and closed", |vcx| {
        app.read_with(vcx, |a, _| a.active_dialog == ActiveDialog::None)
            && ctrl.read_with(vcx, |c, _| {
                c.detail.is_none()
                    && c.forget.is_none()
                    && c.load_state == MemoryLoadState::Ready
            })
    });
    settle_frames(&mut vcx);
    assert!(
        !ctrl.read_with(&vcx, |c, _| {
            c.items.iter().any(|i| i.id == victim_id)
        })
    );
    let header_focused = vcx.update(|window, cx| {
        ctrl.read(cx).list_header_focus.is_focused(window)
    });
    assert!(
        header_focused,
        "after forget closes modal, focus must restore cleanly to list header"
    );

    // 6. CleanupPending shows honest「已忘记，本机清理中」+「重试清理」button and clears on retry!
    ctrl.update(&mut vcx, |c, cx| {
        c.simulate_forget_outcome_for_test(
            ForgetOutcome {
                item_id: victim_id.clone(),
                cleanup: CleanupReport {
                    state: CleanupState::Pending,
                    busy: 1,
                    log_frames: 2,
                    checkpointed_frames: 0,
                    wal_bytes: 4096,
                    detail: Some("test pending wal".to_owned()),
                },
            },
            cx,
        );
    });
    wait_for_ready(&ctrl, &mut vcx, "reload after pending cleanup");
    settle_frames(&mut vcx);
    let (pending_copy, retry_copy) = app.read_with(&vcx, |a, _| {
        (a.t("memory.cleanup_pending"), a.t("memory.retry_cleanup"))
    });
    vcx.update(|window, _| {
        assert!(
            window
                .find_all_by_label(&pending_copy)
                .iter()
                .any(gpui_kit::test::ElementSnapshot::visible),
            "CleanupPending must display honest local-cleanup notice"
        );
    });
    let retry_bounds = find_visible_button_bounds(&mut vcx, &retry_copy);
    vcx.simulate_click(retry_bounds.center(), Modifiers::none());
    wait_until(&mut vcx, "retry_cleanup completed", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            !c.cleanup_pending
                && c.page_banner == Some(MemoryPageBanner::CleanupCompleted)
        })
    });
    drop(app);

    // 7. Reopen fresh FlowyApp on same root: forgotten item & history permanently gone, keep_item persists!
    let (reopened_app, mut reopened_vcx) =
        open_sized_app(cx, &root, 1280., 820.);
    let reopened_ctrl =
        open_memory_page(&reopened_app, &mut reopened_vcx, Locale::ZhCn);
    reopened_ctrl.read_with(&reopened_vcx, |c, _| {
        assert_eq!(c.items.len(), 1);
        assert_eq!(c.items[0].title, "常驻偏好");
        assert!(!c.items.iter().any(|i| i.id == victim_id));
    });

    drop(reopened_app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_empty_vs_no_match_error_retry_unsaved_esc_and_sign_out_hygiene(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-states");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    // 1. Fresh DB displays initial empty state (NOT no-match state).
    let clear_label = app.read_with(&vcx, |a, _| a.t("memory.clear_filter"));
    assert!(
        vcx.debug_bounds("memory-empty-initial").is_some(),
        "initial empty DB must paint memory-empty-initial"
    );
    assert!(
        vcx.debug_bounds("memory-empty-no-match").is_none(),
        "initial empty DB must NOT paint memory-empty-no-match"
    );

    // 2. Add 1 item, search a non-matching term -> distinct filtered empty state + working「清除筛选」!
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Note,
        "会议纪律",
        "会前十分钟发议程",
        "seed item for empty-vs-nomatch",
    );
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.search_query.update(cx, |s, cx| {
                s.set_value("ZZZ_NONEXISTENT_QUERY", window, cx);
            });
            c.on_search_changed(cx);
        });
    });
    wait_for_ready(&ctrl, &mut vcx, "no-match search ready");
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("memory-empty-no-match").is_some(),
        "filtered empty result must paint memory-empty-no-match"
    );
    assert!(
        vcx.debug_bounds("memory-empty-initial").is_none(),
        "filtered empty result must NOT paint memory-empty-initial"
    );
    let clear_bounds = find_visible_button_bounds(&mut vcx, &clear_label);
    vcx.simulate_click(clear_bounds.center(), Modifiers::none());
    wait_for_ready(&ctrl, &mut vcx, "cleared search filters");
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.items.len()), 1);

    // 3. Unsaved form draft Esc guard -> stacked Discard Confirm -> Cancel preserves draft -> Confirm closes.
    ctrl.update(&mut vcx, LocalMemoryController::open_add_item_editor);
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title.update(cx, |s, cx| {
                s.set_value("尚未保存的草稿标题", window, cx);
            });
            c.mark_item_editor_touched(cx);
        });
    });
    settle_frames(&mut vcx);
    vcx.simulate_keystrokes("escape");
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryDiscardConfirm
    );
    ctrl.update(&mut vcx, LocalMemoryController::cancel_discard_confirm);
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryEditor
    );
    assert_eq!(
        ctrl.read_with(&vcx, |c, cx| c.item_title.read(cx).value().to_string()),
        "尚未保存的草稿标题"
    );

    // 4. Sign-out clears transient UI/modal/search/draft state & invalidates queries, keeping `memory.sqlite` on disk!
    let epoch_before = ctrl.read_with(&vcx, |c, _| c.sign_out_epoch);
    app.update(&mut vcx, FlowyApp::sign_out);
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::None
    );
    assert!(!app.read_with(&vcx, |a, cx| {
        a.personalization.read(cx).is_memory_management_open()
    }));
    ctrl.read_with(&vcx, |c, cx| {
        assert!(c.sign_out_epoch > epoch_before);
        assert!(c.editor.is_none());
        assert!(c.detail.is_none());
        assert_eq!(c.items.len(), 0);
        assert_eq!(c.search_text, "");
        assert_eq!(c.tab, MemoryTab::SelfTab);
        assert_eq!(c.item_title.read(cx).value().as_str(), "");
    });
    assert!(
        matches!(flowy_core::fs::exists(root.join("memory.sqlite")), Ok(true)),
        "sign-out MUST keep memory.sqlite intact on disk"
    );
    // Reopening after sign-in reloads the persisted item from disk.
    let _ = open_memory_page(&app, &mut vcx, Locale::ZhCn);
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.items.len()), 1);
    drop(app);
    let _ = std::fs::remove_dir_all(root);

    // 5. Foreign / corrupt `memory.sqlite`: fail-closed Error + Retry state, zero overwrite of foreign bytes!
    let bad_root = test_root("dm15-bad-db");
    let foreign_bytes = b"FOREIGN_NON_SQLITE_PAYLOAD_MUST_STAY_INTACT";
    std::fs::write(bad_root.join("memory.sqlite"), foreign_bytes)
        .expect("seed foreign memory.sqlite");
    let (bad_app, mut bad_vcx) = open_sized_app(cx, &bad_root, 1280., 820.);
    assert_eq!(
        std::fs::read(bad_root.join("memory.sqlite"))
            .expect("read foreign file"),
        foreign_bytes,
        "fail-closed boot MUST NOT overwrite or delete foreign memory.sqlite"
    );

    bad_app.update(&mut bad_vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::More;
        app.i18n.set_locale(Locale::ZhCn);
        app.open_memory_management(cx);
    });
    settle_frames(&mut bad_vcx);
    let bad_ctrl = memory_ctrl(&bad_app, &bad_vcx);
    assert!(bad_ctrl.read_with(&bad_vcx, |c, _| c.open_error.is_some()));
    assert!(
        bad_vcx.debug_bounds("memory-load-error-notice").is_some(),
        "corrupt memory.sqlite must surface Error notice with Retry action"
    );

    // Remove the bad file and click Retry -> recovers cleanly without app restart!
    std::fs::remove_file(bad_root.join("memory.sqlite"))
        .expect("remove bad file");
    let retry_label = bad_app.read_with(&bad_vcx, |a, _| a.t("memory.retry"));
    let retry_bounds = find_visible_button_bounds(&mut bad_vcx, &retry_label);
    bad_vcx.simulate_click(retry_bounds.center(), Modifiers::none());
    wait_for_ready(&bad_ctrl, &mut bad_vcx, "retry_load recovered");
    assert!(bad_ctrl.read_with(&bad_vcx, |c, _| c.open_error.is_none()));

    drop(bad_app);
    let _ = std::fs::remove_dir_all(bad_root);
}

#[gpui::test]
fn dm15_l2_edit_conflict_guards_loading_error_deleted_adopt_and_syncs_detail(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-l2-conflict");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Fact,
        "冲突基线条目",
        "初始正文 v1",
        "seed conflict item",
    );
    let item_id = ctrl.read_with(&vcx, |c, _| c.items[0].id.clone());

    ctrl.update(&mut vcx, |c, cx| c.open_detail(item_id.clone(), cx));
    wait_until(&mut vcx, "detail loaded rev 1", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.detail_item_for_test().is_some_and(|i| i.row_rev == 1)
        })
    });
    ctrl.update(&mut vcx, LocalMemoryController::open_edit_item_from_detail);
    settle_frames(&mut vcx);

    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_body.update(cx, |s, cx| {
                s.set_value("用户未保存草稿", window, cx);
            });
            c.mark_item_editor_touched(cx);
        });
    });
    settle_frames(&mut vcx);

    // External update rev 1 -> 2.
    let db_path = root.join("memory.sqlite");
    let ext_svc = MemoryService::open(&db_path).expect("open external service");
    block_on_memory(ext_svc.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: item_id.clone(),
        expected_rev: 1,
        category: MemoryCategory::Fact,
        title: "冲突基线条目".to_owned(),
        body: "外部保存最新版本 v2".to_owned(),
    }))
    .expect("external update rev 1->2");

    // 1. Trigger conflict and immediately verify Loading/Error states block rebase & adopt!
    ctrl.update(&mut vcx, |c, cx| {
        c.submit_item_editor(cx);
    });
    wait_until(&mut vcx, "conflict loaded rev 2", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor
                .as_ref()
                .and_then(|e| e.conflict.as_ref())
                .is_some_and(|cf| {
                    matches!(cf.latest, ConflictLatestState::Loaded(_))
                })
        })
    });

    // Inject Loading & Error states to verify hard guards NEVER clear conflict or mutate expected_rev.
    ctrl.update(&mut vcx, |c, cx| {
        let cf = c
            .editor
            .as_mut()
            .and_then(|e| e.conflict.as_mut())
            .expect("conflict exists");
        cf.latest = ConflictLatestState::Loading;
        c.rebase_conflict_keep_draft(cx);
        c.adopt_conflict_latest(cx);
    });
    ctrl.read_with(&vcx, |c, _| {
        let ed = c.editor.as_ref().expect("editor open");
        assert!(matches!(
            ed.mode,
            MemoryEditorMode::Edit {
                expected_rev: 1,
                ..
            }
        ));
        assert!(matches!(
            ed.conflict.as_ref().map(|cf| &cf.latest),
            Some(ConflictLatestState::Loading)
        ));
    });

    // Retry from Error recovers to Loaded(rev 2) and syncs open Detail to rev 2!
    ctrl.update(&mut vcx, |c, cx| {
        let cf = c
            .editor
            .as_mut()
            .and_then(|e| e.conflict.as_mut())
            .expect("conflict exists");
        cf.latest = ConflictLatestState::Error;
        c.rebase_conflict_keep_draft(cx);
        c.adopt_conflict_latest(cx);
        c.retry_conflict_latest(cx);
    });
    wait_until(&mut vcx, "retry_conflict_latest recovered", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor
                .as_ref()
                .and_then(|e| e.conflict.as_ref())
                .is_some_and(|cf| {
                    matches!(cf.latest, ConflictLatestState::Loaded(_))
                })
        })
    });
    settle_frames(&mut vcx);

    // 2. Adopt latest replaces draft inputs cleanly and resets dirty state.
    ctrl.update(&mut vcx, LocalMemoryController::adopt_conflict_latest);
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, cx| {
        let ed = c.editor.as_ref().expect("editor still open");
        assert!(ed.conflict.is_none());
        assert!(matches!(
            ed.mode,
            MemoryEditorMode::Edit {
                expected_rev: 2,
                ..
            }
        ));
        assert_eq!(
            c.item_body.read(cx).value().as_str(),
            "外部保存最新版本 v2"
        );
    });

    // Cancelling editor after sync returns to Detail already at rev 2 (never stale rev 1!).
    ctrl.update(&mut vcx, LocalMemoryController::request_close_item_editor);
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryDetail
    );
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c
            .detail_item_for_test()
            .map(|i| i.row_rev)),
        Some(2)
    );

    // 3. External deletion before Edit submit -> ConflictLatestState::Deleted preserving draft & syncing Detail!
    ctrl.update(&mut vcx, LocalMemoryController::open_edit_item_from_detail);
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_body.update(cx, |s, cx| {
                s.set_value("删除前草稿必须保留", window, cx);
            });
            c.mark_item_editor_touched(cx);
        });
    });
    block_on_memory(ext_svc.forget_item(ForgetItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: item_id.clone(),
        expected_rev: 2,
        include_archived: false,
    }))
    .expect("external forget item");
    drop(ext_svc);

    ctrl.update(&mut vcx, LocalMemoryController::submit_item_editor);
    wait_until(&mut vcx, "deleted conflict surfaced", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor
                .as_ref()
                .and_then(|e| e.conflict.as_ref())
                .is_some_and(|cf| cf.latest == ConflictLatestState::Deleted)
        })
    });
    ctrl.read_with(&vcx, |c, cx| {
        assert_eq!(c.item_body.read(cx).value().as_str(), "删除前草稿必须保留");
        assert!(c.detail.as_ref().is_some_and(|d| d.not_found));
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_l2_stale_detail_history_status_conflict_and_load_more(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-l2-stale");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    // Seed DEFAULT_PAGE_LIMIT + 3 items so pagination (`has_more`) is active.
    let svc = ctrl.read_with(&vcx, |c, _| {
        c.service_for_test().expect("memory service open").clone()
    });
    let mut first_id = String::new();
    for idx in 0..(DEFAULT_PAGE_LIMIT + 3) {
        let created = block_on_memory(svc.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Note,
            title: format!("分页测试条目 {idx:02}"),
            body: format!("分页正文 {idx:02}"),
        }))
        .expect("seed paginated item");
        if idx == 0 {
            first_id = created.id;
        }
    }
    // Edit first_id once so it has 1 history entry.
    block_on_memory(svc.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: first_id.clone(),
        expected_rev: 1,
        category: MemoryCategory::Note,
        title: "分页测试条目 00".to_owned(),
        body: "分页正文 00 rev2".to_owned(),
    }))
    .expect("edit first item for history");

    ctrl.update(&mut vcx, LocalMemoryController::invalidate_and_reload_items);
    wait_for_ready(&ctrl, &mut vcx, "page 0 loaded");
    assert!(ctrl.read_with(&vcx, |c, _| c.has_more));
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.items.len()),
        DEFAULT_PAGE_LIMIT
    );

    // 1. Mid-flight `invalidate_queries` during `load_more_items` clears `loading_more` and reloads cleanly!
    ctrl.update(&mut vcx, |c, cx| {
        c.load_more_items(cx);
        let _ = svc.invalidate_queries();
    });
    wait_until(&mut vcx, "load_more recovered from stale", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            !c.loading_more && c.load_state == MemoryLoadState::Ready
        })
    });
    // Now real `load_more_items` appends the remaining 3 items cleanly.
    ctrl.update(&mut vcx, LocalMemoryController::load_more_items);
    wait_until(&mut vcx, "load_more page 1 appended", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            !c.loading_more && c.items.len() == DEFAULT_PAGE_LIMIT + 3
        })
    });

    // 2. Mid-flight `invalidate_queries` during `open_detail` & `toggle_detail_history` retries once & succeeds!
    ctrl.update(&mut vcx, |c, cx| {
        c.open_detail(first_id.clone(), cx);
        let _ = svc.invalidate_queries();
    });
    wait_until(&mut vcx, "stale detail recovered via retry", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.detail
                .as_ref()
                .is_some_and(|d| !d.loading && d.item.is_some())
        })
    });

    ctrl.update(&mut vcx, |c, cx| {
        c.toggle_detail_history(cx);
        let _ = svc.invalidate_queries();
    });
    wait_until(&mut vcx, "stale history recovered via retry", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.history_entries_for_test().is_some_and(|h| h.len() == 1)
        })
    });

    // 3. Status toggle conflict uses dedicated `memory.status_failed_conflict` and preserves it across refresh!
    let bumped = block_on_memory(svc.update_item(UpdateItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: first_id.clone(),
        expected_rev: 2,
        category: MemoryCategory::Note,
        title: "分页测试条目 00".to_owned(),
        body: "状态冲突前并发更新 rev3".to_owned(),
    }))
    .expect("bump rev before status toggle");

    ctrl.update(&mut vcx, LocalMemoryController::toggle_detail_item_status);
    wait_until(
        &mut vcx,
        "status conflict refreshed with preserved error",
        |vcx| {
            ctrl.read_with(vcx, |c, _| {
                c.detail.as_ref().is_some_and(|d| {
                    !d.loading
                        && !d.status_busy
                        && d.item
                            .as_ref()
                            .is_some_and(|i| i.row_rev == bumped.row_rev)
                })
            })
        },
    );
    ctrl.read_with(&vcx, |c, _| {
        let d = c.detail.as_ref().expect("detail open");
        assert_eq!(
            d.error,
            Some("memory.status_failed_conflict"),
            "pause/resume conflict MUST use dedicated status conflict copy and survive detail refresh"
        );
    });

    // 4. Forget NotFound returns cleanly to Detail showing deleted state (never stuck on ForgetConfirm).
    ctrl.update(&mut vcx, LocalMemoryController::open_forget_confirm);
    settle_frames(&mut vcx);
    block_on_memory(svc.forget_item(ForgetItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: first_id,
        expected_rev: bumped.row_rev,
        include_archived: false,
    }))
    .expect("externally forget before UI forget");
    ctrl.update(&mut vcx, LocalMemoryController::confirm_forget);
    wait_until(&mut vcx, "forget not_found returns to detail", |vcx| {
        app.read_with(vcx, |a, _| a.active_dialog == ActiveDialog::MemoryDetail)
            && ctrl.read_with(vcx, |c, _| {
                c.forget.is_none()
                    && c.detail.as_ref().is_some_and(|d| d.not_found)
            })
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_l2_subject_archive_guard_conflict_draft_and_retry_load_guard(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-l2-subject-guards");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Matters, cx));
    wait_for_ready(&ctrl, &mut vcx, "matters ready");
    let matter_id = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Matter,
        "并发保护事项",
        None,
        "create guard matter",
    );

    // 1. Subject rename Conflict preserves user's typed draft inside the open Subject Editor modal!
    let subject = ctrl.read_with(&vcx, |c, _| {
        c.matters
            .iter()
            .find(|m| m.id == matter_id)
            .expect("matter exists")
            .clone()
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.open_edit_subject_editor(subject.clone(), cx);
    });
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.subject_name.update(cx, |s, cx| {
                s.set_value("用户改名草稿_MUST_KEEP", window, cx);
            });
            c.mark_subject_editor_touched(cx);
        });
    });

    let svc = ctrl.read_with(&vcx, |c, _| {
        c.service_for_test().expect("service open").clone()
    });
    let bumped_subject =
        block_on_memory(svc.update_subject(UpdateSubjectInput {
            subject_id: matter_id.clone(),
            expected_rev: subject.row_rev,
            name: "外部重命名结果".to_owned(),
            contact_org: None,
        }))
        .expect("external subject rename");

    ctrl.update(&mut vcx, LocalMemoryController::submit_subject_editor);
    wait_until(&mut vcx, "subject conflict keeps modal and draft", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.subject_editor
                .as_ref()
                .is_some_and(|ed| !ed.saving && ed.conflict_rev.is_some())
        })
    });
    ctrl.read_with(&vcx, |c, cx| {
        let ed = c
            .subject_editor
            .as_ref()
            .expect("subject modal stayed open");
        assert_eq!(ed.conflict_rev, Some(bumped_subject.row_rev));
        assert_eq!(
            c.subject_name.read(cx).value().as_str(),
            "用户改名草稿_MUST_KEEP"
        );
    });
    ctrl.update(&mut vcx, LocalMemoryController::confirm_discard_draft);
    settle_frames(&mut vcx);

    // 2. Archive re-entrancy guard sets `subject_mutation_busy` and ignores rapid double-click!
    ctrl.update(&mut vcx, |c, cx| {
        c.archive_or_restore_subject(
            matter_id.clone(),
            bumped_subject.row_rev,
            true,
            cx,
        );
        assert!(c.subject_mutation_busy);
        // Second call while busy must be ignored (no second task replacing the first).
        c.archive_or_restore_subject(
            matter_id.clone(),
            bumped_subject.row_rev,
            true,
            cx,
        );
    });
    wait_until(&mut vcx, "archive completed and cleared busy", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            !c.subject_mutation_busy
                && c.load_state == MemoryLoadState::Ready
                && !c.matters.iter().any(|m| m.id == matter_id)
        })
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);

    // 3. `retry_load` sets `opening = true`, clears `open_error`, and guards duplicate calls!
    let bad_root = test_root("dm15-l2-retry-guard");
    std::fs::write(bad_root.join("memory.sqlite"), b"BAD_DB_BYTES")
        .expect("seed bad db");
    let (bad_app, mut bad_vcx) = open_sized_app(cx, &bad_root, 1280., 820.);
    bad_app.update(&mut bad_vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::More;
        app.open_memory_management(cx);
    });
    settle_frames(&mut bad_vcx);
    let bad_ctrl = memory_ctrl(&bad_app, &bad_vcx);
    std::fs::remove_file(bad_root.join("memory.sqlite"))
        .expect("remove bad db");
    bad_ctrl.update(&mut bad_vcx, |c, cx| {
        c.retry_load(cx);
        assert!(c.opening);
        assert!(c.open_error.is_none());
        // Re-entrant call while opening is a strict no-op.
        c.retry_load(cx);
    });
    wait_for_ready(&bad_ctrl, &mut bad_vcx, "retry_load completed cleanly");
    assert!(!bad_ctrl.read_with(&bad_vcx, |c, _| c.opening));
    drop(bad_app);
    let _ = std::fs::remove_dir_all(bad_root);
}

#[gpui::test]
fn dm15_l2_section_fencing_popover_dismiss_and_uia_modal_height_contracts(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-l2-nav-uia");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    // 1. Distinct empty-state CTA label (`添加第一条记忆`) never collides with header (`添加记忆`).
    let (header_add, empty_add) = app.read_with(&vcx, |a, _| {
        (a.t("memory.add_item"), a.t("memory.add_first_item"))
    });
    assert_ne!(header_add, empty_add);
    let _ = find_visible_button_bounds(&mut vcx, &header_add);
    let _ = find_visible_button_bounds(&mut vcx, &empty_add);

    // 2. Fixed ModalShell heights prevent vertical modal jitter on Editor target switch & Detail history expand!
    ctrl.update(&mut vcx, LocalMemoryController::open_add_item_editor);
    settle_frames(&mut vcx);
    let h_editor_self = vcx
        .debug_bounds("memory-editor-dialog-bounds")
        .expect("editor bounds")
        .size
        .height;
    ctrl.update(&mut vcx, |c, cx| {
        c.set_editor_target_kind(MemoryEditorTargetKind::Contact, cx);
    });
    settle_frames(&mut vcx);
    let h_editor_contact = vcx
        .debug_bounds("memory-editor-dialog-bounds")
        .expect("editor bounds after target switch")
        .size
        .height;
    assert!(
        (h_editor_self - h_editor_contact).abs() <= gpui::px(0.5),
        "editor modal height must remain fixed without jitter: {h_editor_self:?} vs {h_editor_contact:?}"
    );
    ctrl.update(&mut vcx, LocalMemoryController::confirm_discard_draft);
    settle_frames(&mut vcx);

    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Preference,
        "固定高度测试条目",
        "正文内容",
        "seed height item",
    );
    let item_id = ctrl.read_with(&vcx, |c, _| c.items[0].id.clone());
    ctrl.update(&mut vcx, |c, cx| c.open_detail(item_id, cx));
    wait_until(&mut vcx, "detail loaded for height test", |vcx| {
        ctrl.read_with(vcx, |c, _| c.detail_item_for_test().is_some())
    });
    settle_frames(&mut vcx);
    let h_detail_collapsed = vcx
        .debug_bounds("memory-detail-dialog-bounds")
        .expect("detail bounds")
        .size
        .height;
    ctrl.update(&mut vcx, LocalMemoryController::toggle_detail_history);
    wait_until(&mut vcx, "detail history loaded", |vcx| {
        ctrl.read_with(vcx, |c, _| c.history_entries_for_test().is_some())
    });
    settle_frames(&mut vcx);
    let h_detail_expanded = vcx
        .debug_bounds("memory-detail-dialog-bounds")
        .expect("detail bounds expanded")
        .size
        .height;
    assert!(
        (h_detail_collapsed - h_detail_expanded).abs() <= gpui::px(0.5),
        "detail modal height must stay fixed when expanding history: {h_detail_collapsed:?} vs {h_detail_expanded:?}"
    );
    ctrl.update(&mut vcx, LocalMemoryController::close_detail);
    settle_frames(&mut vcx);

    // 3. Dock popover toggle and PrepareSessionMenu both dismiss `ContactScope` picker!
    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Contacts, cx));
    wait_for_ready(&ctrl, &mut vcx, "contacts ready");
    let _ = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Contact,
        "弹窗测试联系人",
        None,
        "seed contact for picker dismiss",
    );
    ctrl.update(&mut vcx, |c, cx| {
        c.toggle_picker(MemoryPicker::ContactScope, cx);
    });
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.picker()),
        MemoryPicker::ContactScope
    );
    app.update(&mut vcx, |a, cx| a.prepare_dock_popover_toggle(cx));
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.picker()), MemoryPicker::None);

    ctrl.update(&mut vcx, |c, cx| {
        c.toggle_picker(MemoryPicker::ContactScope, cx);
    });
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.picker()),
        MemoryPicker::ContactScope
    );
    app.update(&mut vcx, |a, cx| {
        a.on_conversation_action_event(
            &ConversationActionEvent::PrepareSessionMenu { point_anchor: None },
            cx,
        );
    });
    assert_eq!(ctrl.read_with(&vcx, |c, _| c.picker()), MemoryPicker::None);

    // 4. Leaving `Section::More` fences epochs & cancels tasks; returning reloads cleanly!
    let (q_before, s_before) =
        ctrl.read_with(&vcx, |c, _| (c.query_epoch, c.subjects_epoch));
    app.update(&mut vcx, |a, cx| a.apply_section(Section::Studio, cx));
    ctrl.read_with(&vcx, |c, _| {
        assert!(c.query_epoch > q_before);
        assert!(c.subjects_epoch > s_before);
        assert!(c.items_task.is_none());
        assert!(c.subjects_task.is_none());
        assert!(c.cleanup_task.is_none());
    });
    app.update(&mut vcx, |a, cx| a.apply_section(Section::More, cx));
    wait_for_ready(&ctrl, &mut vcx, "re-entering More reloads memory view");

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm15_matter_scope_excludes_contact_notes_and_contact_in_matter_lifecycle(
    cx: &TestAppContext,
) {
    let root = test_root("dm15-matter-contact-scope");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);

    // Seed Matter A and its own Matter-scoped item.
    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Matters, cx));
    wait_for_ready(&ctrl, &mut vcx, "matters tab ready");
    let matter_a = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Matter,
        "合成事项A",
        None,
        "create matter A",
    );
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Fact,
        "事项A自有条款",
        "MATTER_A_OWN_BODY_V1",
        "create matter A own item",
    );
    let matter_a_item_id = ctrl.read_with(&vcx, |c, _| {
        assert_eq!(c.items.len(), 1);
        let item = &c.items[0];
        assert_eq!(item.subject_kind, SubjectKind::Matter);
        assert_eq!(item.subject_id, matter_a);
        assert_eq!(item.matter_id.as_deref(), Some(matter_a.as_str()));
        assert_eq!(item.row_rev, 1);
        item.id.clone()
    });

    // Seed Contact C with one Global note and one note bound to Matter A.
    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Contacts, cx));
    wait_for_ready(&ctrl, &mut vcx, "contacts tab ready");
    let contact_c = create_subject_via_editor(
        &ctrl,
        &mut vcx,
        SubjectKind::Contact,
        "合成联系人C",
        Some("合成机构C"),
        "create contact C",
    );
    ctrl.update(&mut vcx, |c, cx| {
        c.open_add_item_editor(cx);
        c.set_editor_category(MemoryCategory::Note, cx);
        c.set_editor_global_contact_confirmed(true, cx);
    });
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title.update(cx, |s, cx| {
                s.set_value("联系人C全局笔记", window, cx);
            });
            c.item_body.update(cx, |s, cx| {
                s.set_value("CONTACT_C_GLOBAL_BODY_V1", window, cx);
            });
            c.mark_item_editor_touched(cx);
            c.submit_item_editor(cx);
        });
    });
    wait_until(&mut vcx, "contact C global note saved", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.is_none()
                && c.load_state == MemoryLoadState::Ready
                && c.items.len() == 1
        })
    });
    let contact_global_item_id = ctrl.read_with(&vcx, |c, _| {
        let item = &c.items[0];
        assert_eq!(item.subject_kind, SubjectKind::Contact);
        assert_eq!(item.matter_id, None);
        assert_eq!(item.row_rev, 1);
        item.id.clone()
    });

    let expected_contact_in_a = ManageScope::ContactInMatter {
        contact_id: contact_c.clone(),
        matter_id: matter_a.clone(),
    };
    ctrl.update(&mut vcx, |c, cx| {
        c.set_contact_scope_matter(Some(matter_a.clone()), cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "contact C matter A scope empty");
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| c.active_scope()),
        Some(expected_contact_in_a.clone())
    );
    create_item_via_editor(
        &ctrl,
        &mut vcx,
        MemoryCategory::Note,
        "联系人C事项A备注",
        "CONTACT_C_IN_A_CANARY_V1",
        "create contact C matter A note",
    );
    let contact_in_a_item_id = ctrl.read_with(&vcx, |c, _| {
        assert_eq!(c.items.len(), 1);
        let item = &c.items[0];
        assert_eq!(item.subject_kind, SubjectKind::Contact);
        assert_eq!(item.subject_id, contact_c);
        assert_eq!(item.matter_id.as_deref(), Some(matter_a.as_str()));
        assert_eq!(item.row_rev, 1);
        item.id.clone()
    });

    // (a) Matter A management view lists ONLY Matter A's own item — never Contact C's Matter-A note.
    ctrl.update(&mut vcx, |c, cx| {
        c.select_tab(MemoryTab::Matters, cx);
        c.select_matter(matter_a.clone(), cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "matter A management list");
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, _| {
        assert_eq!(
            c.active_scope(),
            Some(ManageScope::Matter {
                matter_id: matter_a.clone(),
            })
        );
        assert_eq!(c.items.len(), 1);
        assert_eq!(c.items[0].id, matter_a_item_id);
        assert_eq!(c.items[0].subject_kind, SubjectKind::Matter);
        assert!(!c.items.iter().any(|i| {
            i.id == contact_in_a_item_id || i.id == contact_global_item_id
        }));
    });
    let _ = find_visible_button_bounds(&mut vcx, "事项A自有条款");
    vcx.update(|window, _| {
        assert!(
            window.find_all_by_label("联系人C事项A备注").is_empty(),
            "Contact C note bound to Matter A must NOT render in Matter A view"
        );
        assert!(window.find_all_by_label("联系人C全局笔记").is_empty());
    });

    // Searching Contact C's Matter-A token or toggling show_muted inside Matter A still returns 0 Contact rows.
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.search_query.update(cx, |s, cx| {
                s.set_value("CONTACT_C_IN_A_CANARY_V1", window, cx);
            });
            c.on_search_changed(cx);
        });
    });
    wait_for_ready(&ctrl, &mut vcx, "search contact note inside matter A");
    assert!(
        ctrl.read_with(&vcx, |c, _| c.items.is_empty()),
        "Matter A search must NOT match Contact C's Matter-A note"
    );
    ctrl.update(&mut vcx, LocalMemoryController::clear_filters);
    wait_for_ready(&ctrl, &mut vcx, "clear matter A search");
    ctrl.update(&mut vcx, |c, cx| c.set_show_muted(true, cx));
    wait_for_ready(&ctrl, &mut vcx, "matter A with show_muted");
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| {
            c.items.iter().map(|i| i.id.clone()).collect::<Vec<_>>()
        }),
        vec![matter_a_item_id.clone()]
    );
    ctrl.update(&mut vcx, |c, cx| c.set_show_muted(false, cx));
    wait_for_ready(&ctrl, &mut vcx, "matter A hide muted");

    // Hostile direct open_detail for Contact C's Matter-A note under ManageScope::Matter must fail closed.
    ctrl.update(&mut vcx, |c, cx| {
        c.open_detail(contact_in_a_item_id.clone(), cx);
    });
    wait_until(
        &mut vcx,
        "matter A rejects contact-in-matter detail",
        |vcx| {
            ctrl.read_with(vcx, |c, _| {
                c.detail.as_ref().is_some_and(|d| !d.loading)
            })
        },
    );
    ctrl.read_with(&vcx, |c, _| {
        let detail = c.detail.as_ref().expect("detail state present");
        assert!(detail.not_found, "Matter A scope must report not_found");
        assert!(detail.item.is_none());
    });
    ctrl.update(&mut vcx, LocalMemoryController::close_detail);
    settle_frames(&mut vcx);

    // (b) Contacts -> Contact C -> Matter A scope (`ContactInMatter`): list, open, edit, pause, forget.
    ctrl.update(&mut vcx, |c, cx| {
        c.select_tab(MemoryTab::Contacts, cx);
        c.select_contact(contact_c.clone(), cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "contact C global scope");
    assert_eq!(
        ctrl.read_with(&vcx, |c, _| {
            c.items.iter().map(|i| i.id.clone()).collect::<Vec<_>>()
        }),
        vec![contact_global_item_id.clone()]
    );

    ctrl.update(&mut vcx, |c, cx| {
        c.set_contact_scope_matter(Some(matter_a.clone()), cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "contact C matter A scope list");
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, _| {
        assert_eq!(c.active_scope(), Some(expected_contact_in_a.clone()));
        assert_eq!(c.items.len(), 1);
        assert_eq!(c.items[0].id, contact_in_a_item_id);
    });
    let _ = find_visible_button_bounds(&mut vcx, "联系人C事项A备注");
    vcx.update(|window, _| {
        assert!(window.find_all_by_label("事项A自有条款").is_empty());
        assert!(window.find_all_by_label("联系人C全局笔记").is_empty());
    });

    // Open detail under ContactInMatter.
    ctrl.update(&mut vcx, |c, cx| {
        c.open_detail(contact_in_a_item_id.clone(), cx);
    });
    wait_until(&mut vcx, "contact-in-matter detail rev 1", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.detail_item_for_test().is_some_and(|i| i.row_rev == 1)
        })
    });
    ctrl.read_with(&vcx, |c, _| {
        let detail = c.detail.as_ref().expect("detail open");
        assert_eq!(detail.scope, expected_contact_in_a);
        let item = detail.item.as_ref().expect("detail item");
        assert_eq!(item.body, "CONTACT_C_IN_A_CANARY_V1");
    });

    // Edit title & body under ContactInMatter (rev 1 -> 2) and confirm history keeps rev 1.
    ctrl.update(&mut vcx, LocalMemoryController::open_edit_item_from_detail);
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title.update(cx, |s, cx| {
                s.set_value("联系人C事项A备注-已更新", window, cx);
            });
            c.item_body.update(cx, |s, cx| {
                s.set_value("CONTACT_C_IN_A_CANARY_V2", window, cx);
            });
            c.mark_item_editor_touched(cx);
            c.submit_item_editor(cx);
        });
    });
    wait_until(&mut vcx, "contact-in-matter edited rev 2", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.is_none()
                && c.load_state == MemoryLoadState::Ready
                && c.detail_item_for_test().is_some_and(|i| i.row_rev == 2)
        })
    });
    ctrl.read_with(&vcx, |c, _| {
        let item = c.detail_item_for_test().expect("updated detail");
        assert_eq!(item.title, "联系人C事项A备注-已更新");
        assert_eq!(item.body, "CONTACT_C_IN_A_CANARY_V2");
        assert_eq!(item.subject_id, contact_c);
        assert_eq!(item.matter_id.as_deref(), Some(matter_a.as_str()));
        assert_eq!(c.items.len(), 1);
        assert_eq!(c.items[0].title, "联系人C事项A备注-已更新");
        assert_eq!(c.items[0].body_preview, "CONTACT_C_IN_A_CANARY_V2");
    });
    ctrl.update(&mut vcx, LocalMemoryController::toggle_detail_history);
    wait_until(&mut vcx, "contact-in-matter history loaded", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.history_entries_for_test().is_some_and(|h| h.len() == 1)
        })
    });
    ctrl.read_with(&vcx, |c, _| {
        let hist = c.history_entries_for_test().expect("history present");
        assert_eq!(hist[0].row_rev, 1);
        assert_eq!(hist[0].prev_body, "CONTACT_C_IN_A_CANARY_V1");
    });

    // Pause under ContactInMatter (rev 2 -> 3): hidden by default, shown with show_muted.
    ctrl.update(&mut vcx, LocalMemoryController::toggle_detail_item_status);
    wait_until(&mut vcx, "contact-in-matter paused", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.load_state == MemoryLoadState::Ready
                && c.detail_item_for_test().is_some_and(|i| {
                    i.status == MemoryStatus::Muted && i.row_rev == 3
                })
        })
    });
    assert!(ctrl.read_with(&vcx, |c, _| c.items.is_empty()));
    ctrl.update(&mut vcx, |c, cx| c.set_show_muted(true, cx));
    wait_for_ready(&ctrl, &mut vcx, "contact-in-matter show muted");
    ctrl.read_with(&vcx, |c, _| {
        assert_eq!(c.items.len(), 1);
        assert_eq!(c.items[0].id, contact_in_a_item_id);
        assert_eq!(c.items[0].status, MemoryStatus::Muted);
    });

    // Forget under ContactInMatter: closes dialogs and removes item from ContactInMatter list.
    ctrl.update(&mut vcx, LocalMemoryController::open_forget_confirm);
    settle_frames(&mut vcx);
    ctrl.update(&mut vcx, LocalMemoryController::confirm_forget);
    wait_until(&mut vcx, "contact-in-matter forgotten", |vcx| {
        app.read_with(vcx, |a, _| a.active_dialog == ActiveDialog::None)
            && ctrl.read_with(vcx, |c, _| {
                c.detail.is_none()
                    && c.forget.is_none()
                    && c.load_state == MemoryLoadState::Ready
            })
    });
    assert!(ctrl.read_with(&vcx, |c, _| c.items.is_empty()));
    ctrl.update(&mut vcx, |c, cx| c.set_show_muted(false, cx));
    wait_for_ready(&ctrl, &mut vcx, "contact-in-matter empty after forget");
    assert!(ctrl.read_with(&vcx, |c, _| c.items.is_empty()));

    // Verify Contact C's Global note and Matter A's own item remain completely untouched.
    ctrl.update(&mut vcx, |c, cx| c.set_contact_scope_matter(None, cx));
    wait_for_ready(&ctrl, &mut vcx, "contact C global intact");
    ctrl.read_with(&vcx, |c, _| {
        assert_eq!(c.items.len(), 1);
        let item = &c.items[0];
        assert_eq!(item.id, contact_global_item_id);
        assert_eq!(item.title, "联系人C全局笔记");
        assert_eq!(item.body_preview, "CONTACT_C_GLOBAL_BODY_V1");
        assert_eq!(item.status, MemoryStatus::Active);
        assert_eq!(item.row_rev, 1);
    });

    ctrl.update(&mut vcx, |c, cx| {
        c.select_tab(MemoryTab::Matters, cx);
        c.select_matter(matter_a.clone(), cx);
    });
    wait_for_ready(&ctrl, &mut vcx, "matter A own item intact");
    ctrl.read_with(&vcx, |c, _| {
        assert_eq!(c.items.len(), 1);
        let item = &c.items[0];
        assert_eq!(item.id, matter_a_item_id);
        assert_eq!(item.title, "事项A自有条款");
        assert_eq!(item.body_preview, "MATTER_A_OWN_BODY_V1");
        assert_eq!(item.status, MemoryStatus::Active);
        assert_eq!(item.row_rev, 1);
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm22_open_from_chat_message_scope_lock_debug_redaction_and_form_invariants(
    cx: &TestAppContext,
) {
    let root = test_root("dm22-chat-form");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);
    let svc = ctrl.read_with(&vcx, |c, _| {
        c.service_for_test().expect("memory service").clone()
    });
    let agent =
        AgentHandle::with_config(root.join("dm22-agent"), LlmConfig::default());
    let rt = agent.runtime_handle();

    let matter_a = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "青禾一期".to_owned(),
        contact_org: None,
    }))
    .expect("matter A");
    let matter_arch = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "已归档事项".to_owned(),
        contact_org: None,
    }))
    .expect("matter arch");
    block_on_memory(svc.archive_subject(matter_arch.id.clone(), 1))
        .expect("archive matter");
    let contact_arch =
        block_on_memory(svc.create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: "归档王总".to_owned(),
            contact_org: None,
        }))
        .expect("contact arch");
    block_on_memory(svc.archive_subject(contact_arch.id.clone(), 1))
        .expect("archive contact");

    // 1. None source -> blank manual editor, no chat_source.
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), None, cx);
    });
    settle_frames(&mut vcx);
    ctrl.read_with(&vcx, |c, cx| {
        let ed = c.editor.as_ref().expect("blank editor open");
        assert!(ed.chat_source.is_none());
        assert_eq!(c.item_body.read(cx).value().as_str(), "");
    });
    ctrl.update(
        &mut vcx,
        LocalMemoryController::close_item_editor_immediately,
    );

    // 2. Submit real plain-text user message in matter A, wait idle, verify.
    let router_a = agent.create_router_session().expect("router A");
    let router_b = agent.create_router_session().expect("router B");
    agent.select_session(&router_a).expect("select router A");
    rt.block_on(agent.bind_session_matter(
        &svc,
        &router_a,
        Some(matter_a.id.clone()),
    ))
    .expect("bind A");
    let secret_raw = "DM22_SECRET_QUOTE_4401  双空格\n不要报价 🚫";
    let digest = sha256_bytes(secret_raw.as_bytes());
    let sub_id: u128 = 0x2222_0001;
    let gen0 = agent.context_generation();
    agent
        .submit_router_direct_submission_if_active(
            sub_id,
            PromptSubmission {
                text: secret_raw.to_owned(),
                display_text: None,
                skills: Vec::new(),
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            },
            Some(digest),
            Some(&router_a),
            gen0,
            None,
        )
        .expect("submit real user message");
    let deadline = Instant::now() + Duration::from_secs(10);
    while agent.session_status(&router_a).is_busy() {
        assert!(Instant::now() < deadline, "router A idle timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
    let msg_id = format!("submission-{sub_id:032x}");
    let verified = agent
        .verify_direct_user_message(&router_a, &msg_id)
        .expect("verified direct user message");

    // 3. Verified source -> keep_source_excerpt default false, locked to Matter, redacted Debug.
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(verified.clone()), cx);
    });
    wait_until(&mut vcx, "verify_active_matter done", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.as_ref().is_some_and(|e| !e.verifying_scope)
        })
    });
    ctrl.update(&mut vcx, |c, cx| {
        let ed = c.editor.as_ref().expect("editor");
        let src = ed.chat_source.as_ref().expect("chat_source");
        assert!(!src.keep_source_excerpt);
        assert_eq!(ed.target_kind, MemoryEditorTargetKind::Matter);
        assert_eq!(ed.matter_id.as_deref(), Some(matter_a.id.as_str()));
        let dbg = format!("{ed:?}");
        assert!(
            !dbg.contains("DM22_SECRET_QUOTE_4401"),
            "leaked in Debug: {dbg}"
        );
        // Locked scope: switching from bound matter to SelfSubject is rejected.
        c.set_editor_target_kind(MemoryEditorTargetKind::SelfSubject, cx);
        assert_eq!(
            c.editor.as_ref().unwrap().target_kind,
            MemoryEditorTargetKind::Matter
        );
    });

    // 4. Session drift -> SourceContextChanged, 0 rows written.
    agent.select_session(&router_b).expect("select router B");
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title
                .update(cx, |s, cx| s.set_value("报价边界", window, cx));
            c.set_editor_keep_source_excerpt(true, cx);
            c.submit_item_editor(cx);
        });
    });
    ctrl.read_with(&vcx, |c, _| {
        assert_eq!(
            c.editor.as_ref().unwrap().error,
            Some(MemoryFormError::SourceContextChanged)
        );
    });

    // 5. service_epoch drift -> discards stale editor immediately.
    let mut stale_epoch = verified.clone();
    stale_epoch.service_epoch = agent.service_epoch().wrapping_add(77);
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(stale_epoch), cx);
    });
    wait_until(&mut vcx, "stale epoch verify", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.as_ref().is_some_and(|e| !e.verifying_scope)
        })
    });
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title
                .update(cx, |s, cx| s.set_value("标题", window, cx));
            c.submit_item_editor(cx);
        });
    });
    ctrl.read_with(&vcx, |c, _| assert!(c.editor.is_none()));

    // 6. >4000 chars and NUL eligibility (no truncation; NUL reports NulForbidden).
    let long_raw = "甲".repeat(MAX_SOURCE_EXCERPT_CHARS + 5);
    let long_src = VerifiedDirectUserMessage {
        session_id: router_a.clone(),
        message_id: msg_id.clone(),
        raw_text: long_raw.clone(),
        sha256: sha256_bytes(long_raw.as_bytes()),
        service_epoch: agent.service_epoch(),
        bound_matter_id: None,
    };
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(long_src), cx);
        c.set_editor_keep_source_excerpt(true, cx);
    });
    ctrl.read_with(&vcx, |c, _| {
        let ed = c.editor.as_ref().unwrap();
        assert!(!ed.chat_source.as_ref().unwrap().keep_source_excerpt);
        assert_eq!(ed.error, Some(MemoryFormError::ExcerptTooLong));
        assert_eq!(
            ed.chat_source.as_ref().unwrap().raw_text.chars().count(),
            MAX_SOURCE_EXCERPT_CHARS + 5
        );
    });
    let nul_src = VerifiedDirectUserMessage {
        session_id: router_a.clone(),
        message_id: msg_id,
        raw_text: "abc\0def".to_owned(),
        sha256: sha256_bytes(b"abc\0def"),
        service_epoch: agent.service_epoch(),
        bound_matter_id: None,
    };
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(nul_src), cx);
        c.set_editor_keep_source_excerpt(true, cx);
    });
    ctrl.read_with(&vcx, |c, _| {
        let ed = c.editor.as_ref().unwrap();
        assert_eq!(ed.error, Some(MemoryFormError::NulForbidden));
    });

    // 7. Archived bound matter sets sticky source_matter_unavailable that survives edits.
    let arch_src = VerifiedDirectUserMessage {
        bound_matter_id: Some(matter_arch.id),
        ..verified.clone()
    };
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(arch_src), cx);
    });
    wait_until(&mut vcx, "archived matter unavailable", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.as_ref().is_some_and(|e| {
                !e.verifying_scope
                    && e.chat_source
                        .as_ref()
                        .is_some_and(|s| s.source_matter_unavailable)
            })
        })
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.set_editor_category(MemoryCategory::Redline, cx);
        c.mark_item_editor_touched(cx);
        assert!(
            c.editor
                .as_ref()
                .unwrap()
                .chat_source
                .as_ref()
                .unwrap()
                .source_matter_unavailable
        );
        c.submit_item_editor(cx);
        assert!(!c.editor.as_ref().unwrap().saving);
    });
    ctrl.update(
        &mut vcx,
        LocalMemoryController::close_item_editor_immediately,
    );

    // 8. Unbound chat saving to archived contact does NOT mark source_matter_unavailable.
    let unbound_raw = "DM22_UNBOUND_4402";
    let unbound_sub: u128 = 0x2222_0002;
    agent.select_session(&router_b).expect("select router B");
    let gen_b = agent.context_generation();
    agent
        .submit_router_direct_submission_if_active(
            unbound_sub,
            PromptSubmission {
                text: unbound_raw.to_owned(),
                display_text: None,
                skills: Vec::new(),
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            },
            Some(sha256_bytes(unbound_raw.as_bytes())),
            Some(&router_b),
            gen_b,
            None,
        )
        .expect("submit unbound");
    let deadline_b = Instant::now() + Duration::from_secs(10);
    while agent.session_status(&router_b).is_busy() {
        assert!(Instant::now() < deadline_b, "router B idle timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
    let unbound_verified = agent
        .verify_direct_user_message(
            &router_b,
            &format!("submission-{unbound_sub:032x}"),
        )
        .expect("unbound verified");
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(unbound_verified), cx);
        c.set_editor_target_kind(MemoryEditorTargetKind::Contact, cx);
        c.set_editor_subject(contact_arch.id, cx);
        c.set_editor_global_contact_confirmed(true, cx);
    });
    settle_frames(&mut vcx);
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title
                .update(cx, |s, cx| s.set_value("联系人备注", window, cx));
            c.submit_item_editor(cx);
        });
    });
    wait_until(&mut vcx, "archived contact save fails", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor
                .as_ref()
                .is_some_and(|e| !e.saving && e.error.is_some())
        })
    });
    ctrl.read_with(&vcx, |c, _| {
        let ed = c.editor.as_ref().unwrap();
        assert_eq!(ed.error, Some(MemoryFormError::SaveFailed));
        assert!(!ed.chat_source.as_ref().unwrap().source_matter_unavailable);
    });
    ctrl.update(
        &mut vcx,
        LocalMemoryController::close_item_editor_immediately,
    );

    // 9. Missing service writes SaveFailed instead of silent no-op.
    ctrl.update(&mut vcx, |c, cx| {
        c.open_add_item_editor(cx);
        let saved = c.service.take();
        c.submit_item_editor(cx);
        assert_eq!(
            c.editor.as_ref().unwrap().error,
            Some(MemoryFormError::SaveFailed)
        );
        c.service = saved;
        c.close_item_editor_immediately(cx);
    });

    // 10. Happy save with edited body + kept excerpt -> detail redacted Debug,
    //     open_forget_confirm sets has_source_excerpt, background forget clears detail.source_excerpt on Edit->NotFound.
    agent.select_session(&router_a).expect("select router A");
    ctrl.update(&mut vcx, |c, cx| {
        c.select_tab(MemoryTab::Matters, cx);
        c.select_matter(matter_a.id.clone(), cx);
        c.open_from_chat_message(agent.clone(), Some(verified), cx);
    });
    wait_until(&mut vcx, "happy editor ready", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.as_ref().is_some_and(|e| !e.verifying_scope)
        })
    });
    vcx.update(|window, cx| {
        ctrl.update(cx, |c, cx| {
            c.item_title
                .update(cx, |s, cx| s.set_value("不可对外报价", window, cx));
            c.item_body.update(cx, |s, cx| {
                s.set_value("试算不得作为报价", window, cx);
            });
            c.set_editor_keep_source_excerpt(true, cx);
            c.submit_item_editor(cx);
            assert!(c.editor.as_ref().unwrap().saving);
            c.submit_item_editor(cx);
        });
    });
    wait_until(&mut vcx, "saved item with excerpt", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.editor.is_none()
                && c.load_state == MemoryLoadState::Ready
                && c.items.len() == 1
        })
    });
    let saved_id = ctrl.read_with(&vcx, |c, _| c.items[0].id.clone());
    ctrl.update(&mut vcx, |c, cx| c.open_detail(saved_id.clone(), cx));
    wait_until(&mut vcx, "detail loaded with excerpt", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.detail
                .as_ref()
                .is_some_and(|d| !d.loading && d.item.is_some())
        })
    });
    ctrl.update(&mut vcx, |c, cx| {
        let d = c.detail.as_ref().unwrap();
        assert_eq!(d.item.as_ref().unwrap().body, "试算不得作为报价");
        assert_eq!(d.source_excerpt.as_deref(), Some(secret_raw));
        assert!(!format!("{d:?}").contains("DM22_SECRET_QUOTE_4401"));
        c.open_forget_confirm(cx);
        assert!(c.forget.as_ref().unwrap().has_source_excerpt);
        c.cancel_forget_confirm(cx);
        c.open_edit_item_from_detail(cx);
    });
    settle_frames(&mut vcx);
    block_on_memory(svc.forget_item(ForgetItemInput {
        scope: ManageScope::Matter {
            matter_id: matter_a.id,
        },
        item_id: saved_id,
        expected_rev: 1,
        include_archived: false,
    }))
    .expect("background forget");
    ctrl.update(&mut vcx, LocalMemoryController::submit_item_editor);
    wait_until(&mut vcx, "edit not_found clears source_excerpt", |vcx| {
        ctrl.read_with(vcx, |c, _| {
            c.detail.as_ref().is_some_and(|d| d.not_found)
        })
    });
    ctrl.read_with(&vcx, |c, _| {
        let d = c.detail.as_ref().unwrap();
        assert!(d.item.is_none());
        assert!(d.source_excerpt.is_none());
    });

    drop(agent);
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn nav01_duplicate_subjects_disambiguated_by_short_id_only_on_collision(
    cx: &TestAppContext,
) {
    let root = test_root("nav01-dup-subjects");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = open_memory_page(&app, &mut vcx, Locale::ZhCn);
    let svc = ctrl.read_with(&vcx, |c, _| {
        c.service_for_test().expect("memory service").clone()
    });
    let m1 = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "青禾项目".into(),
        contact_org: None,
    }))
    .unwrap();
    let m2 = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "青禾项目".into(),
        contact_org: None,
    }))
    .unwrap();
    let _m_unique = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "独一事项".into(),
        contact_org: None,
    }))
    .unwrap();
    let c_east = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Contact,
        name: "王总".into(),
        contact_org: Some("华东".into()),
    }))
    .unwrap();
    let _c_south = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Contact,
        name: "王总".into(),
        contact_org: Some("华南".into()),
    }))
    .unwrap();
    let c_no_org_1 = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Contact,
        name: "李总".into(),
        contact_org: None,
    }))
    .unwrap();
    let c_no_org_2 = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Contact,
        name: "李总".into(),
        contact_org: None,
    }))
    .unwrap();
    let c_same_org_1 =
        block_on_memory(svc.create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: "张总".into(),
            contact_org: Some("总包".into()),
        }))
        .unwrap();
    let c_same_org_2 =
        block_on_memory(svc.create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: "张总".into(),
            contact_org: Some("总包".into()),
        }))
        .unwrap();

    let s = flowy_studio::ports::short_id;
    let m1_label = format!("青禾项目 · {}", s(&m1.id));
    let m2_label = format!("青禾项目 · {}", s(&m2.id));
    let li1_label = format!("李总 · {}", s(&c_no_org_1.id));
    let li2_label = format!("李总 · {}", s(&c_no_org_2.id));
    let z1_label = format!("张总 · 总包 · {}", s(&c_same_org_1.id));
    let z2_label = format!("张总 · 总包 · {}", s(&c_same_org_2.id));

    // Historical bindings survive the removal of the chat matter selector.
    app.update(&mut vcx, |app, cx| {
        app.i18n.set_locale(Locale::ZhCn);
        app.studio
            .update(cx, |p, cx| p.sync_i18n(app.i18n.clone(), cx));
        app.apply_section(Section::Studio, cx);
        let agent = app.studio.read(cx).agent.clone();
        while agent.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let sid = agent.create_router_session().unwrap();
        block_on_memory(agent.bind_session_matter(
            &svc,
            &sid,
            Some(m1.id.clone()),
        ))
        .unwrap();
        app.studio.update(cx, |p, cx| {
            p.open_session(&sid, cx);
            p.set_surface(flowy_studio::StudioSurface::Chat, cx);
        });
        cx.notify();
    });
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("chat-matter-selector-trigger").is_none());
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.studio
                .read(cx)
                .active_root_session_matter_id()
                .1
                .as_deref(),
            Some(m1.id.as_str())
        );
    });

    // 2. Memory management Matters & Contacts rails + ContactScope picker.
    app.update(&mut vcx, FlowyApp::open_memory_management_from_studio);
    wait_for_ready(&ctrl, &mut vcx, "memory page reopened");
    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Matters, cx));
    wait_for_ready(&ctrl, &mut vcx, "matters tab ready");
    settle_frames(&mut vcx);
    vcx.update(|w, _| {
        assert_eq!(w.find_all_by_label("独一事项").len(), 1);
        assert!(w.find_all_by_label("青禾项目").is_empty());
        assert_eq!(w.find_all_by_label(&m1_label).len(), 1);
        assert_eq!(w.find_all_by_label(&m2_label).len(), 1);
    });

    ctrl.update(&mut vcx, |c, cx| c.select_tab(MemoryTab::Contacts, cx));
    wait_for_ready(&ctrl, &mut vcx, "contacts tab ready");
    settle_frames(&mut vcx);
    vcx.update(|w, _| {
        assert_eq!(w.find_all_by_label("王总 · 华东").len(), 1);
        assert_eq!(w.find_all_by_label("王总 · 华南").len(), 1);
        assert!(w.find_all_by_label("李总").is_empty());
        assert_eq!(w.find_all_by_label(&li1_label).len(), 1);
        assert_eq!(w.find_all_by_label(&li2_label).len(), 1);
        assert!(w.find_all_by_label("张总 · 总包").is_empty());
        assert_eq!(w.find_all_by_label(&z1_label).len(), 1);
        assert_eq!(w.find_all_by_label(&z2_label).len(), 1);
    });

    ctrl.update(&mut vcx, |c, cx| {
        c.toggle_picker(MemoryPicker::ContactScope, cx);
    });
    settle_frames(&mut vcx);
    let (scope_unique, scope_m1, scope_m2) = app.read_with(&vcx, |a, _| {
        (
            a.tf("memory.scope_matter_named", &[("name", "独一事项")]),
            a.tf("memory.scope_matter_named", &[("name", m1_label.as_str())]),
            a.tf("memory.scope_matter_named", &[("name", m2_label.as_str())]),
        )
    });
    vcx.update(|w, _| {
        assert_eq!(w.find_all_by_label(&scope_unique).len(), 1);
        assert_eq!(w.find_all_by_label(&scope_m1).len(), 1);
        assert_eq!(w.find_all_by_label(&scope_m2).len(), 1);
    });
    // 2b. Selected echo & shared formatter helpers stay disambiguated (L2 R2).
    ctrl.read_with(&vcx, |c, _| {
        assert_eq!(
            disambiguated_matter_name_by_id(&c.matters, &m1.id).as_deref(),
            Some(m1_label.as_str())
        );
        let active_matters = c.active_matters();
        assert_eq!(format_subject_option_label(&m1, &active_matters), m1_label);
        let active_contacts = c.active_contacts();
        assert_eq!(
            format_subject_option_label(&c_same_org_1, &active_contacts),
            format!("张总 (总包) · {}", s(&c_same_org_1.id))
        );
        assert_eq!(
            format_subject_option_label(&c_east, &active_contacts),
            "王总 (华东)"
        );
        // Cross-kind guard (L2 O3a): contact without org must not collide with same-name matter.
        let mut mixed = active_matters;
        let fake_contact = flowy_memory::MemorySubject {
            kind: SubjectKind::Contact,
            id: "con-cross-kind".into(),
            name: "独一事项".into(),
            contact_org: None,
            archived: false,
            row_rev: 1,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        mixed.push(&fake_contact);
        assert_eq!(subject_disambiguation_suffix(&fake_contact, &mixed), None);
    });
    let expected_item_scope = app.read_with(&vcx, |a, _| {
        scope_label_for_item(
            SubjectKind::Matter,
            "青禾项目",
            Some(&m1.id),
            &[m1.clone(), m2.clone()],
            &a.i18n,
        )
    });
    assert_eq!(expected_item_scope, scope_m1);

    // Reopening management after an archive must drop the stale suffix.
    ctrl.update(
        &mut vcx,
        super::controller::LocalMemoryController::close_picker,
    );
    block_on_memory(svc.archive_subject(m2.id, 1)).unwrap();
    let reopen_matters = |vcx: &mut VisualTestContext| {
        app.update(vcx, FlowyApp::return_from_memory_management);
        settle_frames(vcx);
        assert!(vcx.debug_bounds("chat-matter-selector-trigger").is_none());
        app.read_with(vcx, |app, cx| {
            assert_eq!(
                app.studio
                    .read(cx)
                    .active_root_session_matter_id()
                    .1
                    .as_deref(),
                Some(m1.id.as_str())
            );
        });
        app.update(vcx, FlowyApp::open_memory_management_from_studio);
        wait_for_ready(&ctrl, vcx, "reloaded memory page");
        ctrl.update(vcx, |c, cx| c.select_tab(MemoryTab::Matters, cx));
        wait_for_ready(&ctrl, vcx, "reloaded matter subjects");
        settle_frames(vcx);
    };
    reopen_matters(&mut vcx);
    vcx.update(|w, _| {
        assert_eq!(w.find_all_by_label("青禾项目").len(), 1);
        assert!(w.find_all_by_label(&m1_label).is_empty());
        assert!(w.find_all_by_label(&m2_label).is_empty());
    });
    let m4 = block_on_memory(svc.create_subject(CreateSubjectInput {
        kind: SubjectKind::Matter,
        name: "青禾项目".into(),
        contact_org: None,
    }))
    .unwrap();
    let m4_label = format!("青禾项目 · {}", s(&m4.id));
    reopen_matters(&mut vcx);
    vcx.update(|w, _| {
        assert!(w.find_all_by_label("青禾项目").is_empty());
        assert_eq!(w.find_all_by_label(&m1_label).len(), 1);
        assert_eq!(w.find_all_by_label(&m4_label).len(), 1);
        assert!(w.find_all_by_label(&m2_label).is_empty());
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn nav05_leaving_studio_dismisses_idle_chat_source_editor_only(
    cx: &TestAppContext,
) {
    let root = test_root("nav05-chat-editor-leave");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let ctrl = memory_ctrl(&app, &vcx);
    let agent = AgentHandle::with_config(
        root.join("nav05-agent"),
        LlmConfig::default(),
    );
    let sid = agent.create_router_session().expect("session");
    let raw = "NAV05_UNSAVED_QUOTE_5501 暂不对外";
    let sub_id: u128 = 0x5501_0001;
    let verified = VerifiedDirectUserMessage {
        session_id: sid,
        message_id: format!("submission-{sub_id:032x}"),
        raw_text: raw.to_owned(),
        sha256: sha256_bytes(raw.as_bytes()),
        service_epoch: agent.service_epoch(),
        bound_matter_id: None,
    };

    // 1. Staying on Studio preserves idle chat_source editor; leaving clears it synchronously.
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.apply_section(Section::Studio, cx);
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(verified.clone()), cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |a, _| {
        assert_eq!(a.active_dialog, ActiveDialog::MemoryEditor);
    });
    app.update(&mut vcx, |app, cx| {
        app.apply_section(Section::Studio, cx);
        assert_eq!(app.active_dialog, ActiveDialog::MemoryEditor);
        app.apply_section(Section::Library, cx);
        assert_eq!(
            app.active_dialog,
            ActiveDialog::None,
            "leaving Studio must synchronously dismiss idle chat_source editor"
        );
        // Opening another dialog in the same update must not be wiped by a
        // queued CloseDialog event (L2 O1).
        app.active_dialog = ActiveDialog::Import;
    });
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::Import
    );
    app.update(&mut vcx, |app, cx| {
        app.active_dialog = ActiveDialog::None;
        cx.notify();
    });
    assert!(ctrl.read_with(&vcx, |c, _| c.editor.is_none()));
    app.update(&mut vcx, |app, cx| app.apply_section(Section::Studio, cx));
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::None
    );

    // 2. Stacked MemoryDiscardConfirm over idle chat_source editor is also dismissed.
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(verified.clone()), cx);
        c.set_editor_keep_source_excerpt(true, cx);
        c.request_close_item_editor(cx);
    });
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |a, _| a.active_dialog),
        ActiveDialog::MemoryDiscardConfirm
    );
    app.update(&mut vcx, |app, cx| {
        app.apply_section(Section::More, cx);
        assert_eq!(app.active_dialog, ActiveDialog::None);
    });
    ctrl.read_with(&vcx, |c, _| {
        assert!(c.editor.is_none());
        assert!(c.discard_target.is_none());
    });

    // 3. In-flight save (saving == true) must NOT be dismissed on leaving Studio.
    app.update(&mut vcx, |app, cx| app.apply_section(Section::Studio, cx));
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(verified.clone()), cx);
        c.editor.as_mut().unwrap().saving = true;
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.apply_section(Section::Library, cx);
        assert_eq!(app.active_dialog, ActiveDialog::MemoryEditor);
    });
    assert!(ctrl.read_with(&vcx, |c, _| c.editor.is_some()));
    ctrl.update(&mut vcx, |c, cx| {
        c.editor.as_mut().unwrap().saving = false;
        c.close_item_editor_immediately(cx);
    });
    settle_frames(&mut vcx);

    // 3b. SubjectEditor's MemoryDiscardConfirm with a lingering idle chat_source
    // editor must NOT be dismissed when leaving Studio (L2 R3).
    app.update(&mut vcx, |app, cx| app.apply_section(Section::Studio, cx));
    ctrl.update(&mut vcx, |c, cx| {
        c.open_from_chat_message(agent.clone(), Some(verified), cx);
        c.discard_target = Some(DiscardReturnTarget::SubjectEditor);
    });
    app.update(&mut vcx, |app, cx| {
        app.active_dialog = ActiveDialog::MemoryDiscardConfirm;
        cx.notify();
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.apply_section(Section::Library, cx);
        assert_eq!(app.active_dialog, ActiveDialog::MemoryDiscardConfirm);
    });
    ctrl.read_with(&vcx, |c, _| {
        assert!(c.editor.is_some());
        assert_eq!(c.discard_target, Some(DiscardReturnTarget::SubjectEditor));
    });
    ctrl.update(&mut vcx, |c, cx| {
        c.discard_target = None;
        c.close_item_editor_immediately(cx);
    });
    settle_frames(&mut vcx);

    // 4. Manual editor (chat_source == None) stays untouched across section change.
    app.update(&mut vcx, |app, cx| app.apply_section(Section::More, cx));
    ctrl.update(&mut vcx, LocalMemoryController::open_add_item_editor);
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.apply_section(Section::Library, cx);
        assert_eq!(app.active_dialog, ActiveDialog::MemoryEditor);
    });
    assert!(ctrl.read_with(&vcx, |c, _| c.editor.is_some()));
    ctrl.update(
        &mut vcx,
        LocalMemoryController::close_item_editor_immediately,
    );

    drop(agent);
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
