use std::cell::RefCell;
use std::rc::Rc;

use flowy_agent::Model;
use flowy_agent::memory::{
    MAX_DIALOGUE_PREVIEW_ITEMS, MemoryCategory, MemoryItem, MemoryStatus,
    PreviewItemStatus, SubjectKind,
};
use flowy_i18n::I18n;
use flowy_ui as theme;
use gpui::{
    AppContext as _, EntityInputHandler as _, Focusable as _, VisualTestContext,
};
use gpui_kit::base::input::TextareaState;

use crate::memory_preview::{
    MemoryPreviewAddOutcome, MemoryPreviewDraft, MemoryPreviewState,
};
use crate::state::{
    ComposerEvent, ComposerHost, ComposerSurfaceMode, ComposerViewState,
    SubmitCommitDisposition,
};
use crate::view::{ComposerView, SubmitComposer};

fn sample_draft(id: &str, rev: i64, body: &str) -> MemoryPreviewDraft {
    MemoryPreviewDraft {
        item_id: id.to_owned(),
        row_rev: rev,
        scope_label: "当前事项".to_owned(),
        is_matter_scoped: true,
        title: format!("Title {id}"),
        body: body.to_owned(),
    }
}

fn sample_memory_item(id: &str, rev: i64, body: &str) -> MemoryItem {
    MemoryItem {
        id: id.to_owned(),
        subject_id: "sub-m1".to_owned(),
        subject_kind: SubjectKind::Matter,
        subject_name: "Matter 1".to_owned(),
        matter_id: None,
        category: MemoryCategory::Fact,
        title: format!("Title {id}"),
        body: body.to_owned(),
        status: MemoryStatus::Active,
        row_rev: rev,
        created_at_ms: 1,
        updated_at_ms: 1,
    }
}

#[test]
fn memory_preview_dedups_caps_at_five_and_uses_monotonic_tokens() {
    let mut state = MemoryPreviewState::default();
    assert_eq!(MAX_DIALOGUE_PREVIEW_ITEMS, 5);
    let mut first_token = 0;
    for i in 1..=5 {
        let out = state.add(sample_draft(&format!("s{i}"), 1, "full body"));
        match out {
            MemoryPreviewAddOutcome::Added { instance_token } => {
                if i == 1 {
                    first_token = instance_token;
                }
            }
            other => panic!("expected Added for s{i}, got {other:?}"),
        }
    }
    assert_eq!(state.len(), 5);
    assert_eq!(
        state.add(sample_draft("s1", 1, "dup")),
        MemoryPreviewAddOutcome::Duplicate
    );
    assert_eq!(
        state.add(sample_draft("s6", 1, "sixth")),
        MemoryPreviewAddOutcome::LimitReached,
        "6th distinct item must be rejected without dropping existing 5"
    );
    assert_eq!(state.len(), 5);
    assert!(!state.contains("s6"));

    // Snapshot tokens for in-flight send, remove s1, and re-select s1.
    let snap = state.snapshot_tokens();
    assert!(state.remove("s1"));
    let second_token = match state.add(sample_draft("s1", 2, "reselected")) {
        MemoryPreviewAddOutcome::Added { instance_token } => instance_token,
        other => panic!("expected Added on re-select, got {other:?}"),
    };
    assert_ne!(
        first_token, second_token,
        "re-selecting s1 must allocate a strictly new instance_token"
    );

    // Committing the old snapshot drops ONLY old (s1..s5) tokens and retains new s1.
    assert!(state.retain_not_in_tokens(&snap));
    let remaining: Vec<(&str, u64)> = state
        .entries()
        .iter()
        .map(|e| (e.item_id.as_str(), e.instance_token))
        .collect();
    assert_eq!(remaining, vec![("s1", second_token)]);

    // clear() must NOT reset the monotonic counter.
    assert!(state.clear());
    let third_token = match state.add(sample_draft("s1", 2, "after clear")) {
        MemoryPreviewAddOutcome::Added { instance_token } => instance_token,
        other => panic!("expected Added after clear, got {other:?}"),
    };
    assert!(third_token > second_token);
}

#[test]
fn memory_preview_transactions_and_draft_persistence_zero_leakage() {
    let dir = crate::test_support::temp_test_dir("composer-mem-tx");
    let mut host = ComposerHost::new(Some(&dir));
    host.sync_surface_mode(ComposerSurfaceMode::ActiveChat, Some("sess-1"));

    let canary_id = "mem-canary-id-99";
    let canary_body = "MEM_CANARY_SECRET_BODY_XYZ";
    let _ =
        host.memory_preview_mut()
            .add(sample_draft(canary_id, 1, canary_body));

    let content = theme::InputContent::new("Plain question");
    host.record_draft_edit(&content, None);
    host.flush_drafts();
    let draft_file = dir.join("composer_drafts.json");
    let draft_text = std::fs::read_to_string(&draft_file)
        .expect("read composer_drafts.json");
    assert!(!draft_text.contains(canary_id));
    assert!(!draft_text.contains(canary_body));
    assert!(draft_text.contains("Plain question"));

    let compiled = host.compile_submission(&content, None);
    let compiled_json = serde_json::to_string(&compiled).unwrap();
    assert!(!compiled_json.contains(canary_id));
    assert!(!compiled_json.contains(canary_body));

    // PreserveFollowUp: remove canary, re-add canary + add s2 mid-flight -> both survive.
    host.begin_submit_transaction(content.clone(), None);
    host.memory_preview_mut().remove(canary_id);
    let _ =
        host.memory_preview_mut()
            .add(sample_draft(canary_id, 1, canary_body));
    let _ = host
        .memory_preview_mut()
        .add(sample_draft("s2", 1, "follow up"));
    host.commit_submit_transaction(SubmitCommitDisposition::PreserveFollowUp);
    let ids: Vec<&str> = host
        .memory_preview()
        .entries()
        .iter()
        .map(|e| e.item_id.as_str())
        .collect();
    assert_eq!(ids, vec![canary_id, "s2"]);

    // Rollback must never discard newer selections made while send was in flight.
    host.begin_submit_transaction(content, None);
    let _ = host.memory_preview_mut().add(sample_draft("s3", 1, "new"));
    assert!(host.rollback_submit_transaction().is_some());
    assert!(host.memory_preview().contains("s3"));

    // ClearBackgroundSession must leave current destination session selections untouched.
    host.begin_submit_transaction(theme::InputContent::new("msg"), None);
    host.memory_preview_mut().clear();
    let _ = host
        .memory_preview_mut()
        .add(sample_draft("dest", 1, "keep"));
    host.commit_submit_transaction(
        SubmitCommitDisposition::ClearBackgroundSession {
            submitted_session_id: "sess-1",
            active_session_id: Some("sess-2"),
        },
    );
    assert!(host.memory_preview().contains("dest"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn memory_preview_revalidation_is_fenced_by_instance_token() {
    let mut state = MemoryPreviewState::default();
    let _ = state.add(sample_draft("s1", 1, "v1"));
    let _ = state.add(sample_draft("s2", 1, "v1"));
    let _ = state.add(sample_draft("s3", 1, "v1"));
    let checked = state.snapshot_tokens();

    // User removes s1 and re-selects fresh s1@2 while revalidation is in flight.
    state.remove("s1");
    let _ = state.add(sample_draft("s1", 2, "v2"));

    let report = state.apply_revalidation(
        &checked,
        &[
            PreviewItemStatus::Updated {
                item_id: "s1".into(),
                current_rev: 2,
            },
            PreviewItemStatus::Updated {
                item_id: "s2".into(),
                current_rev: 2,
            },
            PreviewItemStatus::Unavailable {
                item_id: "s3".into(),
            },
        ],
    );
    assert!(report.changed);
    assert_eq!(
        report.updated_count, 1,
        "stale Updated for old s1 must skip fresh s1"
    );
    assert_eq!(report.removed_count, 1);
    assert!(state.contains("s1"));
    assert!(!state.contains("s2"));
    assert!(!state.contains("s3"));

    // Valid with matching rev keeps entry.
    let checked2 = state.snapshot_tokens();
    let report2 = state.apply_revalidation(
        &checked2,
        &[PreviewItemStatus::Valid(sample_memory_item("s1", 2, "v2"))],
    );
    assert!(!report2.changed);
    assert!(state.contains("s1"));
}

#[gpui::test]
fn memory_preview_blocks_empty_send_blocks_ime_and_renders_honest_copy(
    cx: &mut gpui::TestAppContext,
) {
    use gpui_kit::test::TestQueryExt as _;

    let i18n = I18n::embedded("Flowy");
    assert_eq!(
        i18n.t("memory.preview_local_only"),
        "仅本机预览，模型看不到"
    );
    assert_eq!(i18n.t("memory.send_message_only"), "仅发送消息");
    assert_eq!(
        i18n.t("memory.preview_item_updated"),
        "内容已更新，请重新选择"
    );

    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sink = Rc::clone(&events);
    let prompt_slot: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
        Rc::new(RefCell::new(None));
    let prompt_capture = Rc::clone(&prompt_slot);
    let (composer, vcx): (_, &mut VisualTestContext) =
        cx.add_window_view(move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let prompt = cx.new(|cx| TextareaState::new(window, cx));
            *prompt_capture.borrow_mut() = Some(prompt.clone());
            ComposerView::new(ui, prompt, i18n, Model::Lite, None, cx)
        });
    let prompt = prompt_slot.borrow().clone().expect("prompt built");
    let composer_handle = composer.clone();
    vcx.update(|_, cx| {
        cx.subscribe(&composer_handle, move |_, ev: &ComposerEvent, _| {
            events_sink.borrow_mut().push(ev.clone());
        })
        .detach();
    });

    let full_long_body = "完整预览正文-START-".to_owned()
        + &"合规要求条款".repeat(40)
        + "-END-MUST-NOT-TRUNCATE";
    composer.update(vcx, |view, cx| {
        let mut st = ComposerViewState::initial(Model::Lite);
        st.surface_mode = ComposerSurfaceMode::ActiveChat;
        st.cloud_ready = true;
        st.show_memory_picker_button = true;
        view.sync_state(st, cx);
        let _ = view
            .add_memory_preview(sample_draft("m-full", 1, &full_long_body), cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Full untruncated body stored in memory entry and rendered inside preview strip.
    composer.read_with(vcx, |view, _| {
        assert_eq!(view.memory_preview_entries().len(), 1);
        assert_eq!(view.memory_preview_entries()[0].body, full_long_body);
    });
    assert!(
        vcx.debug_bounds("composer-memory-preview").is_some(),
        "memory preview strip must render when >= 1 item selected"
    );
    assert!(
        vcx.debug_bounds("composer-memory-preview-scroll").is_some(),
        "scrollable full-body preview viewport must render"
    );
    let has_send_only = vcx.update(|window, _| {
        window
            .find_all_by_label("仅发送消息")
            .iter()
            .any(gpui_kit::test::ElementSnapshot::visible)
    });
    assert!(
        has_send_only,
        "send button must expose 仅发送消息 label when preview items are selected"
    );

    // Empty plain text + selected memory MUST NOT emit Send on SubmitComposer.
    vcx.update(|window, cx| {
        let fh = prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.dispatch_action(Box::new(SubmitComposer), cx);
    });
    assert!(
        !events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::Send)),
        "empty composer cannot send via selected memory alone"
    );

    // Non-empty text with active IME marked text MUST NOT emit Send on SubmitComposer.
    vcx.update(|window, cx| {
        prompt.update(cx, |ed, cx| {
            ed.set_value(theme::InputContent::new("nihao"), window, cx);
            ed.replace_and_mark_text_in_range(
                Some(0..5),
                "你好",
                Some(2..2),
                window,
                cx,
            );
        });
        window.dispatch_action(Box::new(SubmitComposer), cx);
    });
    assert!(
        !events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::Send)),
        "IME composition Enter must not submit"
    );

    // Committed plain text submits cleanly.
    vcx.update(|window, cx| {
        prompt.update(cx, |ed, cx| {
            ed.unmark_text(window, cx);
        });
        window.dispatch_action(Box::new(SubmitComposer), cx);
    });
    assert!(
        events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::Send)),
        "committed plain text must emit Send"
    );
}
