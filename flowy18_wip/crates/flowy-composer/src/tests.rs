use std::cell::RefCell;
use std::rc::Rc;

use flowy_agent::Model;
use flowy_i18n::I18n;
use flowy_studio_ports::{ContextAccuracy, SkillChip};
use flowy_ui as theme;
use gpui::{AppContext as _, Focusable as _, Role};
use gpui_kit::base::input::TextareaState;
use gpui_kit::test::TestQueryExt as _;

use crate::banners::{ActiveRevisionTarget, QueuedFollowupBannerItem};
use crate::completion::mention_search::{
    DeliverableMentionSeed, KnowledgeMentionSeed, ThreadMentionSeed,
};
use crate::completion::popover as completion_popover;
use crate::context_chips::{ContextChipAction, ContextChipKind};
use crate::input::{
    auto_link_detector as link_pills, inline_tokens as token_catalog,
};
use crate::persistence::{draft_staging as staged_storage, draft_store};
use crate::quote::{
    ActiveQuote, QuoteRole, compose_quoted_prompt, make_quote_excerpt,
    split_quoted_prompt,
};
use crate::state::{
    self as host, ComposerEvent, ComposerSurfaceMode, ComposerViewState,
    ContextRingSnapshot, SubmitCommitDisposition,
};
use crate::view::{ComposerView, SubmitComposer};

fn test_state(mode: ComposerSurfaceMode, legacy: bool) -> ComposerViewState {
    ComposerViewState {
        surface_mode: mode,
        active_session_id: (mode == ComposerSurfaceMode::ActiveChat)
            .then(|| "sess-1".to_owned()),
        model: Model::Lite,
        model_menu_open: false,
        running: false,
        stopping: false,
        legacy_standard_session: legacy,
        model_label: gpui::SharedString::from("Lite"),
        cloud_ready: true,
        active_model_supports_vision: true,
        context_ring: None,
        show_workspace_picker: mode == ComposerSurfaceMode::HomeDraft,
        workspace_menu_open: false,
        workspace_label: gpui::SharedString::default(),
        workspace_full_path: None,
        workspace_bound: false,
        mention_workspace_root: None,
        installed_skills: vec![SkillChip {
            id: "flowy/review".into(),
            title: "Code Review".into(),
            summary: "Review changes".into(),
            argument_hint: Some("<pr-number>".into()),
            official: false,
        }],
        deliverables: vec![DeliverableMentionSeed {
            artifact_id: "art-q3".into(),
            display_name: "Q3 Report.pdf".into(),
            subtitle: Some("Finance".into()),
        }],
        threads: vec![ThreadMentionSeed {
            session_id: "sess-prev".into(),
            title: "Architecture Discussion".into(),
            subtitle: None,
        }],
        knowledge: std::sync::Arc::from([]),
        opuses: std::sync::Arc::from([]),
        sent_prompt_history: std::sync::Arc::from([]),
        active_quote: None,
        revision_target: None,
        draft_recovery: None,
        queued_followups: std::sync::Arc::from([]),
        submission_pending: false,
        add_menu_open: false,
        show_memory_picker_button: false,
        show_send_with_memory: false,
        memory_picker_open: false,
        memory_preview_notice: None,
        permission_menu_open: false,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
        permission_fell_back: false,
    }
}

fn canonical_temp_dir(tag: &str) -> std::path::PathBuf {
    let raw =
        crate::test_support::temp_test_dir(&format!("flowy-composer-{tag}"));
    flowy_studio_ports::resolve_safe_local_dir(&raw)
        .expect("canonicalize temp dir")
}

#[test]
fn quote_excerpt_truncates_multibyte_chinese_without_panic() {
    let long_zh = "深圳天气预报：今天晴转多云，气温二十四度；😀".repeat(10);
    let excerpt = make_quote_excerpt(&format!("第一行\n\n{long_zh}"));
    assert!(excerpt.chars().count() <= 160);
    assert!(excerpt.ends_with('\u{2026}'));
    assert!(!excerpt.contains('\n'));
    let wrapped = "> \u{275d} Flowy: 旧摘要\n\n用户后续提问内容";
    assert_eq!(make_quote_excerpt(wrapped), "用户后续提问内容");
}

#[test]
fn quote_compose_and_split_preserve_skill_command_and_chinese_body() {
    let quote =
        ActiveQuote::plain(QuoteRole::Assistant, "深圳今日晴朗，气温 24°C");
    let plain = compose_quoted_prompt(Some(&quote), "明天降温吗？");
    assert!(plain.starts_with("> \u{275d} Flowy: "));
    let (parsed, body) = split_quoted_prompt(&plain);
    assert_eq!(parsed.as_ref(), Some(&quote));
    assert_eq!(body, "明天降温吗？");

    let skill_packed = compose_quoted_prompt(
        Some(&quote),
        "/skill:flowy/xlsx-summary 整理第三季度表",
    );
    assert!(
        skill_packed
            .starts_with("/skill:flowy/xlsx-summary > \u{275d} Flowy: "),
        "skill protocol prefix must remain first for prepare_skill_prompt: {skill_packed}"
    );
    let (parsed_skill, body_skill) = split_quoted_prompt(&skill_packed);
    assert_eq!(parsed_skill.as_ref(), Some(&quote));
    assert_eq!(body_skill, "/skill:flowy/xlsx-summary 整理第三季度表");

    let ordinary_md = "> 普通引文\n\n正文提问";
    assert_eq!(
        split_quoted_prompt(ordinary_md),
        (None, ordinary_md.to_owned())
    );
}

#[gpui::test]
fn composer_textarea_line_height_banners_and_submit_work(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
        Rc::new(RefCell::new(None));
    let prompt_init = Rc::clone(&prompt_holder);
    let ui_holder: Rc<RefCell<Option<theme::UiContext>>> =
        Rc::new(RefCell::new(None));
    let ui_init = Rc::clone(&ui_holder);

    let (composer, vcx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        *ui_init.borrow_mut() = Some(ui.clone());
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        *prompt_init.borrow_mut() = Some(prompt.clone());
        let i18n = I18n::embedded("Flowy");
        ComposerView::new(ui, prompt, i18n, Model::Lite, None, cx)
    });

    vcx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
            events_sub.borrow_mut().push(event.clone());
        })
        .detach();
    });

    let prompt = prompt_holder
        .borrow()
        .clone()
        .expect("prompt entity initialized");
    let ui = ui_holder.borrow().clone().expect("ui context initialized");

    for dark in [false, true] {
        vcx.update(|window, cx| {
            ui.theme.update(cx, |state, cx| {
                state.update(theme::ThemeOptions::default(), dark, cx);
            });
            prompt.update(cx, |state, cx| {
                state.set_value("Line one\nLine two", window, cx);
            });
            let mut st = test_state(ComposerSurfaceMode::HomeDraft, false);
            st.active_quote = Some(ActiveQuote::plain(
                QuoteRole::Assistant,
                "Quoted summary",
            ));
            st.revision_target = Some(ActiveRevisionTarget {
                root_session_id: "root-1".into(),
                work_id: "w-1".into(),
                label: "Quarterly report".into(),
            });
            composer.update(cx, |view, cx| {
                view.sync_state(st, cx);
            });
            window.draw(cx).clear(cx);
        });

        vcx.update(|_, cx| {
            let resolved = ui.snapshot(cx);
            let state = prompt.read(cx);
            let lh =
                state.line_height().expect("composer textarea line_height");
            assert!(
                (lh - resolved.multiline_line_height()).abs() <= gpui::px(0.5),
                "expected 1.5x multiline line height {:?}, got {:?}",
                resolved.multiline_line_height(),
                lh
            );
            let bounds = state.input_bounds();
            assert!(
                bounds.size.height >= gpui::px(40.)
                    && bounds.size.height <= gpui::px(168.),
                "composer editor height out of bounded range: {:?}",
                bounds.size
            );
        });

        vcx.update(|window, cx| {
            let many_lines = (0..12)
                .map(|i| format!("Line {i}"))
                .collect::<Vec<_>>()
                .join("\n");
            prompt.update(cx, |state, cx| {
                state.set_value(many_lines, window, cx);
            });
            window.draw(cx).clear(cx);
        });
        // Advance soft_wrap_spring frames so smooth height growth settles.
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
        vcx.update(|_, cx| {
            let bounds = prompt.read(cx).input_bounds();
            assert!(
                bounds.size.height > gpui::px(42.)
                    && bounds.size.height <= gpui::px(168.),
                "multiline composer must grow and cap at 168px: {:?}",
                bounds.size
            );
        });
        vcx.update(|window, cx| {
            prompt.update(cx, |state, cx| {
                state.set_value("Line one\nLine two", window, cx);
            });
            window.draw(cx).clear(cx);
        });

        assert!(vcx.debug_bounds("composer-quote-banner").is_some());
        assert!(vcx.debug_bounds("composer-revision-banner").is_some());
    }

    let quote_clear = vcx
        .debug_bounds("composer-quote-clear")
        .expect("quote clear button");
    vcx.simulate_click(quote_clear.center(), gpui::Modifiers::none());
    let rev_clear = vcx
        .debug_bounds("composer-revision-clear")
        .expect("revision clear button");
    vcx.simulate_click(rev_clear.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::ClearQuote)),
        "expected ClearQuote event"
    );
    assert!(
        events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::ClearRevisionTarget)),
        "expected ClearRevisionTarget event"
    );

    events.borrow_mut().clear();
    vcx.update(|window, cx| {
        let fh = prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.dispatch_action(Box::new(SubmitComposer), cx);
    });
    vcx.run_until_parked();
    assert!(
        events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::Send)),
        "expected Send event on SubmitComposer"
    );

    for dark in [false, true] {
        events.borrow_mut().clear();
        vcx.update(|window, cx| {
            ui.theme.update(cx, |state, cx| {
                state.update(theme::ThemeOptions::default(), dark, cx);
            });
            composer.update(cx, |view, cx| {
                view.sync_state(
                    test_state(ComposerSurfaceMode::ActiveChat, true),
                    cx,
                );
            });
            window.draw(cx).clear(cx);
        });
        assert!(
            vcx.debug_bounds("composer-legacy-handoff-banner").is_some(),
            "legacy handoff banner must render (dark={dark})"
        );
        assert!(
            vcx.debug_bounds("chat-send").is_none(),
            "live send button must be retired on legacy Standard session (dark={dark})"
        );
        let cta = vcx
            .debug_bounds("composer-continue-new-chat")
            .expect("continue-in-new-chat CTA");
        vcx.simulate_click(cta.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(
            events
                .borrow()
                .iter()
                .any(|e| matches!(e, ComposerEvent::ContinueInNewChat)),
            "clicking Continue in new chat CTA must emit ContinueInNewChat (dark={dark})"
        );
    }
}

#[gpui::test]
fn mention_caret_popover_keeps_focus_inserts_token_without_sending_and_passes_enter_when_closed(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::base::init(cx);
        cx.bind_keys([gpui::KeyBinding::new(
            "enter",
            SubmitComposer,
            Some("Input"),
        )]);
    });
    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
        Rc::new(RefCell::new(None));
    let prompt_init = Rc::clone(&prompt_holder);

    let (composer, vcx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        *prompt_init.borrow_mut() = Some(prompt.clone());
        let mut view = ComposerView::new(
            ui,
            prompt,
            I18n::embedded("Flowy"),
            Model::Lite,
            None,
            cx,
        );
        view.sync_state(test_state(ComposerSurfaceMode::HomeDraft, false), cx);
        view
    });

    vcx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
            events_sub.borrow_mut().push(event.clone());
        })
        .detach();
    });

    let prompt = prompt_holder.borrow().clone().expect("prompt initialized");

    // Focus editor and type `@Q3` -> popup opens WITHOUT stealing focus
    // and renders Home unbound workspace guide row + Deliverable match.
    vcx.update(|window, cx| {
        let fh = prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.draw(cx).clear(cx);
    });
    vcx.simulate_input("Check @Q3");
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            prompt.read(cx).focus_handle(cx).is_focused(window),
            "@ mention popup must NEVER steal focus from TextareaState"
        );
        assert!(
            composer.read(cx).host().is_popup_open(),
            "@Q3 must open completion popup"
        );
    });
    assert!(vcx.debug_bounds("composer-caret-popover").is_some());
    assert!(
        vcx.debug_bounds("composer-mention-bind-workspace-guide")
            .is_some(),
        "Home unbound workspace must display clickable guide row"
    );

    // Press Enter while popup is open -> inserts InlineToken and does NOT
    // emit ComposerEvent::Send!
    events.borrow_mut().clear();
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            !composer.read(cx).host().is_popup_open(),
            "popup must close after confirming selection"
        );
        assert!(
            prompt.read(cx).focus_handle(cx).is_focused(window),
            "editor must retain focus after inserting token"
        );
        assert_eq!(
            prompt.read(cx).tokens().len(),
            1,
            "confirming popup candidate must insert atomic InlineToken"
        );
        // Verify ZERO nested Role::Button inside the token renderer.
        let token_buttons = window
            .find_all_by_role(Role::Button)
            .into_iter()
            .filter(|el| {
                el.visible()
                    && el.label().is_some_and(|l| l.contains("Q3 Report"))
            })
            .count();
        assert_eq!(
            token_buttons, 0,
            "inline token renderer must not nest interactive Role::Button children"
        );
    });
    assert!(
        !events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::Send)),
        "Enter while popup open must insert token without sending prompt"
    );

    // Press Enter now that popup is closed -> passes through to SubmitComposer -> Send!
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(
        events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::Send)),
        "Enter while popup closed must pass through and emit Send"
    );
}

#[gpui::test]
fn slice3_multi_skill_shared_path_dedups_and_caps_at_five(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::base::init(cx);
        cx.bind_keys([gpui::KeyBinding::new(
            "enter",
            SubmitComposer,
            Some("Input"),
        )]);
    });
    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
        Rc::new(RefCell::new(None));
    let prompt_init = Rc::clone(&prompt_holder);

    let skills: Vec<SkillChip> = vec![
        SkillChip {
            id: "flowy/review".into(),
            title: "Code Review".into(),
            summary: "Review changes".into(),
            argument_hint: None,
            official: false,
        },
        SkillChip {
            id: "flowy/excel".into(),
            title: "Excel Helper".into(),
            summary: "Spreadsheets".into(),
            argument_hint: None,
            official: true,
        },
        SkillChip {
            id: "flowy/pdf".into(),
            title: "PDF Reader".into(),
            summary: "PDFs".into(),
            argument_hint: None,
            official: true,
        },
        SkillChip {
            id: "flowy/sql".into(),
            title: "SQL Helper".into(),
            summary: "Queries".into(),
            argument_hint: None,
            official: false,
        },
        SkillChip {
            id: "flowy/slides".into(),
            title: "Slides Deck".into(),
            summary: "Decks".into(),
            argument_hint: None,
            official: false,
        },
        SkillChip {
            id: "flowy/extra".into(),
            title: "Sixth Skill".into(),
            summary: "Over limit".into(),
            argument_hint: None,
            official: false,
        },
    ];

    let (composer, vcx) = cx.add_window_view({
        let skills = skills.clone();
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let prompt = cx.new(|cx| TextareaState::new(window, cx));
            *prompt_init.borrow_mut() = Some(prompt.clone());
            let mut view = ComposerView::new(
                ui,
                prompt,
                I18n::embedded("Flowy"),
                Model::Lite,
                None,
                cx,
            );
            let mut st = test_state(ComposerSurfaceMode::HomeDraft, false);
            st.installed_skills = skills;
            view.sync_state(st, cx);
            view
        }
    });
    vcx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
            events_sub.borrow_mut().push(event.clone());
        })
        .detach();
    });
    let prompt = prompt_holder.borrow().clone().expect("prompt initialized");

    // `/` slash completion mounts the first Skill inline token.
    vcx.update(|window, cx| {
        let fh = prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.draw(cx).clear(cx);
    });
    vcx.simulate_input("/review");
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            composer.read(cx).host().is_popup_open(),
            "/review must open slash completion popover"
        );
    });
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();

    // Re-selecting the same Skill via `+` menu shared path deduplicates
    // and pulses/focuses the existing inline pill instead of duplicating.
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let outcome = composer.update(cx, |view, cx| {
            assert_eq!(
                view.mounted_skill_ids(cx),
                vec!["flowy/review".to_owned()]
            );
            view.mount_skill(
                &flowy_agent::SkillInvocationRef {
                    skill_id: "flowy/review".into(),
                    display_label: "Code Review".into(),
                },
                true,
                window,
                cx,
            )
        });
        assert_eq!(
            outcome,
            token_catalog::SkillInsertOutcome::FocusedExisting(
                "skill:flowy/review".into()
            )
        );
        let view = composer.read(cx);
        assert_eq!(view.mounted_skill_ids(cx).len(), 1);
        assert_eq!(view.token_pulse_epoch, 1);
        assert_eq!(
            view.pulsed_token.as_ref().map(|(id, _)| id.as_str()),
            Some("skill:flowy/review")
        );
    });

    // Mount up to 5 skills total, then verify the 6th triggers LimitReached.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            for chip in &skills[1..5] {
                let out = view.mount_skill(
                    &flowy_agent::SkillInvocationRef {
                        skill_id: chip.id.clone(),
                        display_label: chip.title.clone(),
                    },
                    true,
                    window,
                    cx,
                );
                assert_eq!(out, token_catalog::SkillInsertOutcome::Inserted);
            }
            let sixth = view.mount_skill(
                &flowy_agent::SkillInvocationRef {
                    skill_id: skills[5].id.clone(),
                    display_label: skills[5].title.clone(),
                },
                true,
                window,
                cx,
            );
            assert_eq!(sixth, token_catalog::SkillInsertOutcome::LimitReached);
            assert_eq!(view.mounted_skill_ids(cx).len(), 5);
            let sub = view.compile_submission(None, None, cx);
            assert_eq!(sub.skills.len(), 5);
        });
    });
    assert!(
        events
            .borrow()
            .iter()
            .any(|e| matches!(e, ComposerEvent::SkillLimitReached))
    );
}

#[gpui::test]
fn slice3_l1_link_pills_delimiter_blur_and_ime_deferral(
    cx: &mut gpui::TestAppContext,
) {
    use link_pills::{LinkConversionTrigger, plan_link_pills};
    use token_catalog::{
        ComposerTokenCatalog, resolve_token_click, resolve_token_tooltip,
    };

    cx.update(gpui_kit::base::init);
    let st = test_state(ComposerSurfaceMode::HomeDraft, false);

    // 1. Mid-word URL must NOT convert; delimiter/blur converts URL, local
    //    path, internal thread & deliverable links with local titles, while
    //    backtick code spans stay untouched.
    let mid_word = theme::InputContent::new("see https://example.com");
    assert!(
        plan_link_pills(
            &mid_word,
            mid_word.text().len(),
            LinkConversionTrigger::Delimiter,
            &st.deliverables,
            &st.threads,
        )
        .is_none(),
        "trailing URL without whitespace delimiter must not convert mid-word"
    );

    let mixed = theme::InputContent::new(
        "https://example.com/docs /tmp/report.xlsx flowy://thread/sess-prev flowy://deliverable/art-q3 `https://ignored.dev`",
    );
    let plan = plan_link_pills(
        &mixed,
        mixed.text().len(),
        LinkConversionTrigger::PasteOrBlur,
        &st.deliverables,
        &st.threads,
    )
    .expect("mixed links convert on PasteOrBlur");
    assert_eq!(plan.new_entries.len(), 4);
    assert_eq!(plan.next_content.tokens().len(), 4);

    let mut catalog = ComposerTokenCatalog::new();
    for (id, meta) in &plan.new_entries {
        catalog.register(id.clone(), meta.clone());
    }
    assert_eq!(
        catalog
            .get("thread:sess-prev")
            .map(|m| (m.kind, m.display_label.as_str())),
        Some((
            ContextChipKind::ConversationThread,
            "Architecture Discussion"
        ))
    );
    assert_eq!(
        catalog
            .get("artifact:art-q3")
            .map(|m| (m.kind, m.display_label.as_str())),
        Some((ContextChipKind::DeliverableArtifact, "Q3 Report.pdf"))
    );

    let url_span = plan
        .next_content
        .tokens()
        .iter()
        .find(|s| s.token().id().as_ref() == "url:https://example.com/docs")
        .expect("url pill mounted");
    assert_eq!(
        resolve_token_tooltip(url_span.token(), &catalog).as_deref(),
        Some("https://example.com/docs")
    );
    assert_eq!(
        resolve_token_click(url_span.token(), &catalog),
        Some(ContextChipAction::OpenExternalUrl(
            "https://example.com/docs".into()
        ))
    );

    // 2. Live SplitsSelection deferral + retry_deferred_link_pills recovery.
    let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
        Rc::new(RefCell::new(None));
    let prompt_init = Rc::clone(&prompt_holder);
    let (composer, vcx) = cx.add_window_view(move |window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        *prompt_init.borrow_mut() = Some(prompt.clone());
        let mut view = ComposerView::new(
            ui,
            prompt,
            I18n::embedded("Flowy"),
            Model::Lite,
            None,
            cx,
        );
        view.sync_state(st, cx);
        view
    });
    let prompt = prompt_holder.borrow().clone().expect("prompt initialized");

    vcx.update(|window, cx| {
        let fh = prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.draw(cx).clear(cx);
    });
    vcx.simulate_input("see https://example.com");
    vcx.simulate_keystrokes("shift-left shift-left shift-left");
    vcx.run_until_parked();

    vcx.update(|_, cx| {
        assert!(!prompt.read(cx).selected_range().is_empty());
        assert_eq!(prompt.read(cx).tokens().len(), 0);
        composer.update(cx, |view, cx| {
            let (content, caret) = {
                let ed = prompt.read(cx);
                (ed.content(), ed.cursor())
            };
            assert!(
                !view.apply_link_pills(
                    &content,
                    caret,
                    LinkConversionTrigger::PasteOrBlur,
                    cx,
                ),
                "SplitsSelection must defer link pill conversion silently"
            );
            assert!(!view.retry_deferred_link_pills(cx));
        });
    });

    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();
    vcx.update(|_, cx| {
        composer.update(cx, |view, cx| {
            assert!(
                view.retry_deferred_link_pills(cx),
                "deferred link pill must convert once selection settles"
            );
            assert!(!view.retry_deferred_link_pills(cx));
        });
        assert_eq!(prompt.read(cx).tokens().len(), 1);
        assert_eq!(
            prompt.read(cx).tokens()[0].token().id().as_ref(),
            "url:https://example.com"
        );
    });
}

#[test]
fn slice4_staged_storage_7d_gc_and_symlink_fail_closed() {
    use std::time::{Duration, SystemTime};

    let root = crate::test_support::temp_test_dir("flowy-slice4-gc");

    let (sid, staged_file, byte_len, line_count) =
        staged_storage::stage_pasted_text(&root, "line1\nline2")
            .expect("stage text");
    assert_eq!(byte_len, "line1\nline2".len());
    assert_eq!(line_count, 2);
    assert_eq!(
        staged_storage::read_staged_text(&root, &sid).as_deref(),
        Some("line1\nline2")
    );

    let staged_dir = root.join(staged_storage::STAGED_DIR_NAME);
    let old_orphan = staged_dir.join("orphan-old.txt");
    let fresh_orphan = staged_dir.join("orphan-fresh.txt");
    std::fs::write(&old_orphan, b"stale").expect("write old orphan");
    std::fs::write(&fresh_orphan, b"fresh").expect("write fresh orphan");

    let eight_days_ago = SystemTime::now() - Duration::from_hours(192);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&old_orphan)
        .expect("open old orphan")
        .set_modified(eight_days_ago)
        .expect("backdate old orphan");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&staged_file)
        .expect("open referenced file")
        .set_modified(eight_days_ago)
        .expect("backdate referenced file");

    let (staged_art, staged_art_len) =
        staged_storage::stage_composer_image_bytes(
            &root,
            b"\x89PNG\r\n\x1a\nart-img",
            "png",
        )
        .expect("stage art png");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&staged_art)
        .expect("open staged art")
        .set_modified(eight_days_ago)
        .expect("backdate staged art");

    let mut store = draft_store::ComposerDraftStore::load(&root).0;
    store.upsert(
        draft_store::HOME_DRAFT_KEY,
        draft_store::ComposerDraftSnapshot {
            text: "keep".into(),
            tokens: Vec::new(),
            active_quote: None,
            attachments: vec![
                draft_store::DraftAttachmentRecord {
                    path: staged_file.clone(),
                    mime: "text/plain".into(),
                    display_name: "keep.txt".into(),
                    byte_len: byte_len as u64,
                    staged: true,
                },
                draft_store::DraftAttachmentRecord {
                    path: staged_art.clone(),
                    mime: "image/png".into(),
                    display_name: "Chart.png".into(),
                    byte_len: staged_art_len,
                    staged: true,
                },
            ],
            updated_at_ms: 1,
        },
    );
    store.save().expect("save draft store");

    // ComposerHost startup runs 7d orphan GC: deletes old_orphan only.
    let _host = host::ComposerHost::new(Some(&root));
    assert!(
        !flowy_core::fs::exists(&old_orphan).unwrap_or(false),
        "8d unreferenced orphan must be GCd"
    );
    assert!(
        flowy_core::fs::exists(&staged_file).unwrap_or(false),
        "referenced old file must survive GC"
    );
    assert!(
        flowy_core::fs::exists(&staged_art).unwrap_or(false),
        "referenced old staged art-*.png must survive 7d GC"
    );
    assert!(
        flowy_core::fs::exists(&fresh_orphan).unwrap_or(false),
        "fresh unreferenced file must survive"
    );

    // Junction/reparse directory fail-closed guard.
    #[cfg(windows)]
    {
        use std::collections::HashSet;

        let junc_root = crate::test_support::temp_test_path("slice4-junc");
        let target = junc_root.join("target");
        let junc_staged = junc_root.join(staged_storage::STAGED_DIR_NAME);
        std::fs::create_dir_all(&target).expect("create target dir");
        let keep = target.join("victim.txt");
        std::fs::write(&keep, b"do not delete").expect("write victim");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&keep)
            .expect("open victim")
            .set_modified(eight_days_ago)
            .expect("backdate victim");
        let mk = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junc_staged.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output();
        if mk.is_ok_and(|o| o.status.success()) {
            assert!(
                staged_storage::ensure_safe_staged_dir(&junc_root).is_err(),
                "NTFS junction composer_staged must fail closed"
            );
            let deleted = staged_storage::gc_orphan_staged_files(
                &junc_root,
                &HashSet::new(),
                &HashSet::new(),
                SystemTime::now(),
            );
            assert_eq!(deleted, 0);
            assert!(
                flowy_core::fs::exists(&keep).unwrap_or(false),
                "GC must never delete through junction"
            );
        }
        let _ = std::fs::remove_dir_all(&junc_root);
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn slice4_smart_drop_routes_workspace_vs_tray_and_rejects_unsafe(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let root = crate::test_support::temp_test_path("flowy-slice4-drop");
    let ws = root.join("workspace");
    let outside = root.join("outside");
    std::fs::create_dir_all(ws.join("docs")).expect("create ws docs");
    std::fs::create_dir_all(&outside).expect("create outside");
    let ws_doc = ws.join("docs").join("spec.md");
    let ws_img = ws.join("photo.png");
    let ext_pdf = outside.join("brief.pdf");
    std::fs::write(&ws_doc, b"# Spec").expect("write doc");
    std::fs::write(&ws_img, b"png").expect("write img");
    std::fs::write(&ext_pdf, b"%PDF").expect("write pdf");
    let missing = root.join("missing.txt");

    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
        Rc::new(RefCell::new(None));
    let prompt_init = Rc::clone(&prompt_holder);
    // Include a resolvable non-canonical segment so the test verifies
    // `resolve_safe_local_dir` canonicalization (matching Windows 8.3 /
    // macOS `/var` aliases against `resolve_safe_local_file`).
    let ws_clone = ws.join("..").join("workspace");

    let (composer, vcx) = cx.add_window_view(move |window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        *prompt_init.borrow_mut() = Some(prompt.clone());
        let mut view = ComposerView::new(
            ui,
            prompt,
            I18n::embedded("Flowy"),
            Model::Lite,
            Some(&root),
            cx,
        );
        let mut st = test_state(ComposerSurfaceMode::HomeDraft, false);
        st.mention_workspace_root = Some(ws_clone);
        view.sync_state(st, cx);
        view
    });
    vcx.update(|_, cx| {
        cx.subscribe(&composer, move |_, ev: &ComposerEvent, _| {
            events_sub.borrow_mut().push(ev.clone());
        })
        .detach();
    });
    let prompt = prompt_holder.borrow().clone().expect("prompt initialized");

    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        composer.update(cx, |view, cx| {
            view.ingest_local_paths(
                vec![
                    ws_doc.clone(),
                    ws_img.clone(),
                    ext_pdf.clone(),
                    missing.clone(),
                ],
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    assert!(
        events.borrow().iter().any(|e| matches!(
            e,
            ComposerEvent::Notice("composer.attachment_invalid")
        )),
        "missing/unsafe path drop must emit invalid notice"
    );
    vcx.update(|_, cx| {
        let tokens = prompt.read(cx).tokens();
        assert_eq!(tokens.len(), 1, "ws_doc must become @file pill");
        assert_eq!(
            tokens[0].token().label().as_ref(),
            "docs/spec.md",
            "token label must preserve workspace-relative subpath"
        );
        let view = composer.read(cx);
        let tray_items = view.host().attachment_tray().items();
        assert_eq!(tray_items.len(), 2, "image + outside file in tray");
        let sub = view.compile_submission(None, None, cx);
        assert_eq!(sub.references.len(), 1);
        assert_eq!(sub.attachments.len(), 2);
    });

    // Removing the first card triggers FLIP offset on the surviving second card.
    vcx.update(|_, cx| {
        composer.update(cx, |view, cx| {
            let first_id = view.host().attachment_tray().items()[0].id.clone();
            let second_id =
                view.host().attachment_tray().items()[1].id.clone();
            assert!(view.host_mut().attachment_tray_mut().remove(&first_id));
            assert!(
                view.host()
                    .attachment_tray()
                    .flip_offset_for(&second_id)
                    .is_some(),
                "removing first tray card must record FLIP shift for surviving card"
            );
            let sub = view.compile_submission(None, None, cx);
            assert_eq!(sub.attachments.len(), 1);
            let _ = cx;
        });
    });

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&outside);
}

#[gpui::test]
fn slice4_long_paste_fold_preview_raw_paste_and_clipboard_image(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root = crate::test_support::temp_test_dir("flowy-slice4-paste");

    let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
        Rc::new(RefCell::new(None));
    let prompt_init = Rc::clone(&prompt_holder);
    let root_clone = store_root.clone();

    let (composer, vcx) = cx.add_window_view(move |window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        *prompt_init.borrow_mut() = Some(prompt.clone());
        let mut view = ComposerView::new(
            ui,
            prompt,
            I18n::embedded("Flowy"),
            Model::Lite,
            Some(&root_clone),
            cx,
        );
        view.sync_state(test_state(ComposerSurfaceMode::HomeDraft, false), cx);
        view
    });
    let prompt = prompt_holder.borrow().clone().expect("prompt initialized");

    // 1. Long paste (>=400 lines) folds into PastedSnippet pill + staged file.
    let long_text = (0..405)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    vcx.update(|window, cx| {
        let fh = prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.draw(cx).clear(cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
            long_text.clone(),
        ));
        window.dispatch_action(Box::new(gpui_kit::base::input::Paste), cx);
    });
    vcx.run_until_parked();

    let staging_id = vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let tokens = prompt.read(cx).tokens();
        assert_eq!(tokens.len(), 1, "long paste must fold into 1 pill");
        let id = tokens[0].token().id().to_string();
        let sid = id
            .strip_prefix("pasted:")
            .expect("pasted token prefix")
            .to_owned();
        let sub = composer.read(cx).compile_submission(None, None, cx);
        assert!(
            sub.references.iter().any(|r| matches!(
                r,
                flowy_agent::ContextReference::PastedSnippet { staging_id, .. }
                    if staging_id == &sid
            )),
            "PromptSubmission must include PastedSnippet reference"
        );
        composer.update(cx, |view, cx| {
            view.open_pasted_snippet_preview(&sid, cx);
        });
        window.draw(cx).clear(cx);
        sid
    });
    assert!(
        vcx.debug_bounds("composer-pasted-snippet-preview")
            .is_some(),
        "clicking/opening PastedSnippet must show preview popover"
    );
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("composer-pasted-snippet-preview")
            .is_none(),
        "pressing Escape must dismiss PastedSnippet preview popover"
    );
    assert_eq!(
        staged_storage::read_staged_text(&store_root, &staging_id).as_deref(),
        Some(long_text.as_str())
    );

    // 2. Ctrl+Shift+V (ComposerPasteRaw) pastes verbatim bypassing folding.
    vcx.update(|window, cx| {
        window.dispatch_action(
            Box::new(completion_popover::ComposerPasteRaw),
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|_, cx| {
        let val = prompt.read(cx).value();
        assert!(
            val.contains("line-404"),
            "raw paste must insert full text verbatim bypassing folding"
        );
    });

    // 3. Clipboard PNG image paste stages PNG under composer_staged/.
    let mut png_bytes = Vec::new();
    image::DynamicImage::new_rgba8(2, 2)
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .expect("encode png");
    vcx.update(|window, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::from(
            gpui::ClipboardEntry::Image(gpui::Image {
                format: gpui::ImageFormat::Png,
                bytes: png_bytes,
                id: 77,
            }),
        ));
        window.dispatch_action(Box::new(gpui_kit::base::input::Paste), cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let view = composer.read(cx);
        let items = view.host().attachment_tray().items();
        assert_eq!(items.len(), 1);
        assert!(items[0].attachment.staged);
        assert_eq!(items[0].attachment.mime, "image/png");
        assert!(
            flowy_core::fs::exists(&items[0].attachment.path).unwrap_or(false)
        );
        let sub = view.compile_submission(None, None, cx);
        assert_eq!(sub.attachments.len(), 1);
        assert!(sub.attachments[0].staged);
    });
    assert!(
        vcx.debug_bounds("composer-attachment-tray").is_some(),
        "attachment tray must render when staged PNG is pasted"
    );

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn composer_editor_height_has_no_feedback_loop_and_shrinks_back_to_min(
    cx: &gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    cx.update(|cx| cx.set_reduce_motion(false));
    let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
        Rc::new(RefCell::new(None));
    let prompt_init = Rc::clone(&prompt_holder);

    let (_composer, mut vcx) = crate::test_support::open_sized_window(
        cx,
        1280.0,
        720.0,
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let prompt = cx.new(|cx| TextareaState::new(window, cx));
            *prompt_init.borrow_mut() = Some(prompt.clone());
            ComposerView::new(
                ui,
                prompt,
                I18n::embedded("Flowy"),
                Model::Lite,
                None,
                cx,
            )
        },
    );

    let prompt = prompt_holder
        .borrow()
        .clone()
        .expect("prompt entity initialized");
    let read_editor_h = |vcx: &gpui::VisualTestContext| {
        vcx.read(|cx| f32::from(prompt.read(cx).input_bounds().size.height))
    };
    let advance_20_frames = |vcx: &mut gpui::VisualTestContext| {
        let mut heights = Vec::with_capacity(20);
        let mut settled_at = None;
        for frame in 0..20 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            let pending = vcx.update(gpui::Window::simulate_next_frame);
            vcx.run_until_parked();
            vcx.update(|window, cx| window.draw(cx).clear(cx));
            heights.push(read_editor_h(vcx));
            if pending == 0 && settled_at.is_none() {
                settled_at = Some(frame);
            }
        }
        (heights, settled_at)
    };

    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // (a) Empty prompt stays flat near COMPOSER_MIN_HEIGHT across 20 frames.
    let (empty_heights, _) = advance_20_frames(&mut vcx);
    for (frame, h) in empty_heights.iter().enumerate() {
        assert!(
            *h >= 40.0 && *h <= 50.0,
            "empty prompt must not creep upward at frame {frame}: {h}px"
        );
    }

    // (b) 2-line prompt stays flat near COMPOSER_MIN_HEIGHT across 20 frames.
    vcx.update(|window, cx| {
        prompt.update(cx, |state, cx| {
            state.set_value("Line 1\nLine 2", window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (two_line_heights, _) = advance_20_frames(&mut vcx);
    for (frame, h) in two_line_heights.iter().enumerate() {
        assert!(
            *h >= 40.0 && *h <= 50.0,
            "2-line prompt must stay flat without creeping to 168px at frame {frame}: {h}px"
        );
    }

    // (c) 6-line prompt expands smoothly, settles fast (~135-160ms), without overshoot.
    vcx.update(|window, cx| {
        prompt.update(cx, |state, cx| {
            state.set_value(
                "Line 1\nLine 2\nLine 3\nLine 4\nLine 5\nLine 6",
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    let start_6 = read_editor_h(&vcx);
    let (six_heights, settled_6) = advance_20_frames(&mut vcx);
    let final_6 = *six_heights.last().expect("6-line heights recorded");
    let max_6 = six_heights
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        (120.0..=140.0).contains(&final_6),
        "6-line prompt must settle around 6 lines (~130px): got {final_6}px ({six_heights:?})"
    );
    assert!(
        six_heights
            .iter()
            .any(|h| *h > start_6 + 2.0 && *h < final_6 - 2.0),
        "6-line expansion must animate smoothly through intermediate heights: start={start_6}, frames={six_heights:?}"
    );
    assert!(
        max_6 <= final_6 + 1.0,
        "critically damped spring must not overshoot target: max={max_6}, final={final_6}"
    );
    assert!(
        settled_6.is_some_and(|f| f <= 16),
        "6-line spring must settle promptly within ~250ms, settled_at={settled_6:?}"
    );

    // (d) Clearing prompt back to empty shrinks cleanly back to COMPOSER_MIN_HEIGHT.
    vcx.update(|window, cx| {
        prompt.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (cleared_heights, _) = advance_20_frames(&mut vcx);
    let final_cleared =
        *cleared_heights.last().expect("cleared heights recorded");
    assert!(
        (40.0..=50.0).contains(&final_cleared),
        "clearing prompt must shrink back to COMPOSER_MIN_HEIGHT: got {final_cleared}px ({cleared_heights:?})"
    );
}

#[gpui::test]
fn quote_banner_renders_attachment_summary_and_preview_thumbnail(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let temp = canonical_temp_dir("quote-banner");
    let png_path = temp.join("quoted.png");
    image::RgbaImage::from_pixel(24, 24, image::Rgba([20, 140, 190, 255]))
        .save(&png_path)
        .expect("write png");

    let (composer, vcx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        ComposerView::new(
            ui,
            prompt,
            I18n::embedded("Flowy"),
            Model::Lite,
            None,
            cx,
        )
    });

    vcx.update(|window, cx| {
        let mut st = test_state(ComposerSurfaceMode::ActiveChat, false);
        st.active_quote = Some(ActiveQuote {
            role: QuoteRole::User,
            excerpt: "Header spacing check".into(),
            source_message_id: Some("msg-9".into()),
            attachment_summary: Some("2 images".into()),
            preview_image: Some(png_path.clone()),
        });
        composer.update(cx, |view, cx| view.sync_state(st, cx));
        window.draw(cx).clear(cx);
    });
    for _ in 0..8 {
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
    }

    assert!(vcx.debug_bounds("composer-quote-banner").is_some());
    assert!(
        vcx.debug_bounds("composer-quote-attachment-summary")
            .is_some()
    );
    let thumb = vcx
        .debug_bounds("composer-quote-preview-thumb")
        .expect("24x24 preview thumbnail");
    assert!(
        f32::from(thumb.size.width) >= 22.0
            && f32::from(thumb.size.width) <= 28.0
    );
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn home_submit_clears_tray_after_active_draft_key_transitions_to_new_session() {
    use crate::state::ComposerHost;
    use flowy_agent::AttachmentReference;

    let root = canonical_temp_dir("home-submit-tray-clear");
    let staged = root.join("composer_staged");
    std::fs::create_dir_all(&staged).expect("create composer_staged");
    let img_a = staged.join("home-shot.png");
    let img_b = staged.join("session-b-shot.png");
    let img_new = staged.join("mid-send-new.png");
    std::fs::write(&img_a, b"png-a").expect("write home shot");
    std::fs::write(&img_b, b"png-b").expect("write session-b shot");
    std::fs::write(&img_new, b"png-new").expect("write mid-send shot");

    let mut host = ComposerHost::new(Some(&root));

    // (a) Home -> Chat `ClearActiveSession`: even if `sync_surface_mode` already
    // switched `active_draft_key` to `s-new-1` AND a mid-send edit polluted
    // `draft_store["s-new-1"]`, committing must clear both `__home__` and
    // `s-new-1` on disk and remove consumed `img_a` from the live tray.
    assert!(
        host.attachment_tray_mut()
            .add_verified(AttachmentReference {
                path: img_a.clone(),
                mime: "image/png".into(),
                display_name: "sample_card.png".into(),
                byte_len: 5,
                staged: true,
            })
    );
    let content = theme::InputContent::new("Identify colors");
    host.record_draft_edit(&content, None);
    host.flush_drafts();
    host.begin_submit_transaction(content.clone(), None);
    host.sync_surface_mode(ComposerSurfaceMode::ActiveChat, Some("s-new-1"));
    host.record_draft_edit(&content, None);
    host.flush_drafts();
    host.commit_submit_transaction(SubmitCommitDisposition::ClearActiveSession);

    assert!(
        host.attachment_tray().is_empty(),
        "Home -> Chat commit must clear consumed attachments from live tray"
    );
    let (reloaded, _) = draft_store::ComposerDraftStore::load(&root);
    assert!(
        reloaded.recoverable_home_draft().is_none(),
        "Home -> Chat commit must remove persisted __home__ draft"
    );
    assert!(
        reloaded.chat_draft_for("s-new-1").is_none(),
        "Home -> Chat commit must remove stale draft written under new session ID"
    );

    // (b) Unsubmitted attachment added mid-send while prompt text is unchanged:
    // `ClearActiveSession` must prune only submitted `img_a` and preserve `img_new`
    // in both live tray and disk draft.
    assert!(
        host.attachment_tray_mut()
            .add_verified(AttachmentReference {
                path: img_a.clone(),
                mime: "image/png".into(),
                display_name: "submitted.png".into(),
                byte_len: 5,
                staged: true,
            })
    );
    host.begin_submit_transaction(theme::InputContent::new(""), None);
    assert!(
        host.attachment_tray_mut()
            .add_verified(AttachmentReference {
                path: img_new,
                mime: "image/png".into(),
                display_name: "mid-send-new.png".into(),
                byte_len: 7,
                staged: true,
            })
    );
    host.commit_submit_transaction(SubmitCommitDisposition::ClearActiveSession);
    assert_eq!(host.attachment_tray().items().len(), 1);
    assert_eq!(
        host.attachment_tray().items()[0].attachment.display_name,
        "mid-send-new.png"
    );
    let (reloaded_mid, _) = draft_store::ComposerDraftStore::load(&root);
    let mid_snap = reloaded_mid
        .chat_draft_for("s-new-1")
        .expect("mid-send unsubmitted attachment must persist");
    assert_eq!(mid_snap.attachments.len(), 1);
    assert_eq!(mid_snap.attachments[0].display_name, "mid-send-new.png");
    host.clear_active_draft();
    host.flush_drafts();

    // (c) Home -> Chat `PreserveFollowUp`: user typed follow-up before render
    // synced `active_draft_key` (saved under `__home__`), then commit eagerly
    // syncs `s-new-2` -> follow-up migrates cleanly to `s-new-2`, `__home__` is
    // removed, and consumed `img_a` is pruned from both live tray and disk.
    host.sync_surface_mode(ComposerSurfaceMode::HomeDraft, None);
    assert!(
        host.attachment_tray_mut()
            .add_verified(AttachmentReference {
                path: img_a.clone(),
                mime: "image/png".into(),
                display_name: "sample_card.png".into(),
                byte_len: 5,
                staged: true,
            })
    );
    host.begin_submit_transaction(theme::InputContent::new("Turn 1"), None);
    let followup = theme::InputContent::new("Follow-up typed before sync");
    host.record_draft_edit(&followup, None);
    host.flush_drafts();
    host.sync_surface_mode(ComposerSurfaceMode::ActiveChat, Some("s-new-2"));
    host.commit_submit_transaction(SubmitCommitDisposition::PreserveFollowUp);

    assert!(
        host.attachment_tray().is_empty(),
        "consumed attachments must be pruned from live tray when follow-up text is preserved"
    );
    let (reloaded_followup, _) = draft_store::ComposerDraftStore::load(&root);
    assert!(
        reloaded_followup.recoverable_home_draft().is_none(),
        "Home follow-up migration must not leave a zombie __home__ draft"
    );
    let snap = reloaded_followup
        .chat_draft_for("s-new-2")
        .expect("follow-up draft text must migrate to new session");
    assert_eq!(snap.text, "Follow-up typed before sync");
    assert!(
        snap.attachments.is_empty(),
        "consumed staged attachments must be pruned from migrated follow-up draft"
    );

    // (c2) Home -> Chat `PreserveFollowUp` after user clears editor mid-send:
    // must NOT resurrect the already-submitted Home prompt into the new session.
    host.sync_surface_mode(ComposerSurfaceMode::HomeDraft, None);
    let submitted_home = theme::InputContent::new("Already submitted prompt");
    host.record_draft_edit(&submitted_home, None);
    host.flush_drafts();
    host.begin_submit_transaction(submitted_home, None);
    host.sync_surface_mode(
        ComposerSurfaceMode::ActiveChat,
        Some("s-new-clear"),
    );
    host.record_draft_edit(&theme::InputContent::new(""), None);
    host.flush_drafts();
    host.commit_submit_transaction(SubmitCommitDisposition::PreserveFollowUp);

    let (reloaded_cleared_home, _) =
        draft_store::ComposerDraftStore::load(&root);
    assert!(
        reloaded_cleared_home.recoverable_home_draft().is_none(),
        "clearing editor mid-send must still clear __home__"
    );
    assert!(
        reloaded_cleared_home
            .chat_draft_for("s-new-clear")
            .is_none(),
        "clearing editor mid-send must never resurrect submitted Home text into new session"
    );

    // (d) `ClearBackgroundSession`: mid-send switch to Session B clears both
    // submitted `__home__` and background `s-bg-3` drafts on disk (even before
    // `sync_surface_mode` updates `active_draft_key` to `s-other-b`) while
    // leaving Session B's live tray, persisted draft, and open popup untouched.
    host.sync_surface_mode(ComposerSurfaceMode::ActiveChat, Some("s-other-b"));
    host.record_draft_edit(&theme::InputContent::new("Session B draft"), None);
    host.sync_surface_mode(ComposerSurfaceMode::ActiveChat, Some("s-bg-3"));
    host.record_draft_edit(&theme::InputContent::new("Stale bg-3 draft"), None);
    host.sync_surface_mode(ComposerSurfaceMode::HomeDraft, None);
    assert!(
        host.attachment_tray_mut()
            .add_verified(AttachmentReference {
                path: img_a,
                mime: "image/png".into(),
                display_name: "home.png".into(),
                byte_len: 5,
                staged: true,
            })
    );
    let home_turn = theme::InputContent::new("Home send before switch");
    host.record_draft_edit(&home_turn, None);
    host.flush_drafts();
    host.begin_submit_transaction(home_turn, None);
    // Simulate external session switch where `render()` has NOT yet synced
    // `active_draft_key` to `s-other-b`, while Session B's tray & popup are live.
    host.attachment_tray_mut().clear();
    assert!(
        host.attachment_tray_mut()
            .add_verified(AttachmentReference {
                path: img_b,
                mime: "image/png".into(),
                display_name: "session-b.png".into(),
                byte_len: 5,
                staged: true,
            })
    );
    let slash = theme::InputContent::new("/");
    let (popup_opened, _) = host.evaluate_completion(
        &slash,
        1,
        &test_state(ComposerSurfaceMode::ActiveChat, false),
        "New",
        "Clear",
    );
    assert!(popup_opened && host.is_popup_open());
    host.commit_submit_transaction(
        SubmitCommitDisposition::ClearBackgroundSession {
            submitted_session_id: "s-bg-3",
            active_session_id: Some("s-other-b"),
        },
    );

    assert_eq!(
        host.attachment_tray().items().len(),
        1,
        "mid-send switch to another session must preserve destination session's live tray"
    );
    assert_eq!(
        host.attachment_tray().items()[0].attachment.display_name,
        "session-b.png"
    );
    assert!(
        host.is_popup_open(),
        "ClearBackgroundSession must not close destination session's completion popup"
    );
    let (reloaded_after_switch, _) =
        draft_store::ComposerDraftStore::load(&root);
    assert!(
        reloaded_after_switch.recoverable_home_draft().is_none(),
        "mid-send switch must clear submitted __home__ draft even before sync_surface_mode"
    );
    assert!(
        reloaded_after_switch.chat_draft_for("s-bg-3").is_none(),
        "mid-send switch must clear stale background submitted_session_id draft"
    );
    assert_eq!(
        reloaded_after_switch
            .chat_draft_for("s-other-b")
            .map(|d| d.text.as_str()),
        Some("Session B draft"),
        "mid-send switch must preserve active destination session draft"
    );

    // (e) `discard_submit_transaction` drops pending transaction without
    // overwriting the destination session's live tray.
    host.begin_submit_transaction(theme::InputContent::new("Pending"), None);
    assert!(host.has_pending_transaction());
    assert!(host.discard_submit_transaction().is_some());
    assert!(!host.has_pending_transaction());
    assert_eq!(host.attachment_tray().items().len(), 1);
    assert_eq!(
        host.attachment_tray().items()[0].attachment.display_name,
        "session-b.png"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn vision_unsupported_cue_gates_strictly_on_flex_non_vision_with_valid_image(
    cx: &mut gpui::TestAppContext,
) {
    use flowy_agent::AttachmentReference;

    cx.update(gpui_kit::base::init);
    let root = crate::test_support::temp_test_dir("composer-vision-cue");
    let image_path = root.join("shot.png");
    let svg_path = root.join("diagram.svg");
    let gif_path = root.join("anim.gif");
    let doc_path = root.join("notes.pdf");
    std::fs::write(&image_path, b"png-bytes").expect("write png");
    std::fs::write(&svg_path, b"<svg/>").expect("write svg");
    std::fs::write(&gif_path, b"GIF89a").expect("write gif");
    std::fs::write(&doc_path, b"pdf-bytes").expect("write pdf");

    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let (composer, vcx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        let i18n = I18n::embedded("Flowy");
        ComposerView::new(ui, prompt, i18n, Model::Flex, None, cx)
    });
    vcx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
            events_sub.borrow_mut().push(event.clone());
        })
        .detach();
    });

    let valid_image = AttachmentReference {
        path: image_path,
        mime: "image/png".into(),
        display_name: "shot.png".into(),
        byte_len: 9,
        staged: false,
    };
    let non_image = AttachmentReference {
        path: doc_path,
        mime: "application/pdf".into(),
        display_name: "notes.pdf".into(),
        byte_len: 9,
        staged: false,
    };
    let svg_image = AttachmentReference {
        path: svg_path,
        mime: "image/svg+xml".into(),
        display_name: "diagram.svg".into(),
        byte_len: 6,
        staged: false,
    };
    let gif_image = AttachmentReference {
        path: gif_path,
        mime: "image/gif".into(),
        display_name: "anim.gif".into(),
        byte_len: 6,
        staged: false,
    };

    let sync_and_draw =
        |vcx: &mut gpui::VisualTestContext,
         model: Model,
         supports_vision: bool,
         legacy_ro: bool,
         att: Option<AttachmentReference>| {
            vcx.update(|window, cx| {
                composer.update(cx, |view, cx| {
                    if let Some(a) = att {
                        view.host.attachment_tray_mut().clear();
                        view.host.attachment_tray_mut().add_verified(a);
                    }
                    let mut state =
                        test_state(ComposerSurfaceMode::ActiveChat, legacy_ro);
                    state.model = model;
                    state.active_model_supports_vision = supports_vision;
                    view.sync_state(state, cx);
                });
                window.draw(cx).clear(cx);
            });
        };

    // Negative matrix: managed tiers never trigger even with !supports_vision + image.
    for managed in [Model::Lite, Model::Standard, Model::Max] {
        sync_and_draw(vcx, managed, false, false, Some(valid_image.clone()));
        assert!(
            vcx.debug_bounds("composer-vision-unsupported").is_none(),
            "managed tier {managed:?} must never show BYOK vision-unsupported cue"
        );
    }

    // Flex + vision-capable + image -> hidden.
    sync_and_draw(vcx, Model::Flex, true, false, None);
    assert!(vcx.debug_bounds("composer-vision-unsupported").is_none());

    // Flex + non-vision + non-image / non-vision-raster attachments (pdf/svg/gif) -> hidden.
    for non_vision in [non_image, svg_image, gif_image] {
        let name = non_vision.display_name.clone();
        sync_and_draw(vcx, Model::Flex, false, false, Some(non_vision));
        assert!(
            vcx.debug_bounds("composer-vision-unsupported").is_none(),
            "attachment {name} is not compiled as a vision block and must not trigger cue",
        );
    }

    // Flex + non-vision + missing/unsafe image -> hidden.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.host.attachment_tray_mut().restore_records(&[
                draft_store::DraftAttachmentRecord {
                    path: root.join("deleted.png"),
                    mime: "image/png".into(),
                    display_name: "deleted.png".into(),
                    byte_len: 0,
                    staged: false,
                },
            ]);
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.model = Model::Flex;
            state.active_model_supports_vision = false;
            view.sync_state(state, cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("composer-vision-unsupported").is_none());

    // Flex + non-vision + valid image + legacy read-only session -> hidden.
    sync_and_draw(vcx, Model::Flex, false, true, Some(valid_image));
    assert!(vcx.debug_bounds("composer-vision-unsupported").is_none());

    // Positive path: Flex + non-vision + valid image -> visible, click opens ModelMenu.
    sync_and_draw(vcx, Model::Flex, false, false, None);
    let cue_bounds = vcx.debug_bounds("composer-vision-unsupported").expect(
        "Flex non-vision with image must render vision-unsupported cue",
    );
    vcx.simulate_click(cue_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events
            .borrow()
            .iter()
            .any(|event| matches!(event, ComposerEvent::ModelMenu)),
        "clicking vision-unsupported cue must emit ComposerEvent::ModelMenu"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn context_ring_visibility_colors_tooltip_and_click_event(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    for dark in [false, true] {
        let palette =
            theme::ResolvedTheme::resolve(theme::ThemeOptions::default(), dark);
        let make_snap = |pct: u8| ContextRingSnapshot {
            usage_pct: pct,
            used_tokens: u64::from(pct) * 1_000,
            window_tokens: 100_000,
            accuracy: ContextAccuracy::ProviderReported,
        };
        assert_eq!(make_snap(0).ring_color(palette), palette.viz_ctx_normal());
        assert_eq!(make_snap(74).ring_color(palette), palette.viz_ctx_normal());
        assert_eq!(make_snap(75).ring_color(palette), palette.viz_warn());
        assert_eq!(make_snap(89).ring_color(palette), palette.viz_warn());
        assert_eq!(make_snap(90).ring_color(palette), palette.viz_danger());
        assert_eq!(make_snap(100).ring_color(palette), palette.viz_danger());
    }

    assert_eq!(
        ContextRingSnapshot {
            usage_pct: 0,
            used_tokens: 0,
            window_tokens: 256_000,
            accuracy: ContextAccuracy::Estimated,
        }
        .fill_fraction(),
        0.0
    );
    assert!(
        ContextRingSnapshot {
            usage_pct: 0,
            used_tokens: 100,
            window_tokens: 256_000,
            accuracy: ContextAccuracy::Estimated,
        }
        .fill_fraction()
            >= 0.03
    );
    assert_eq!(
        ContextRingSnapshot {
            usage_pct: 100,
            used_tokens: 500_000,
            window_tokens: 256_000,
            accuracy: ContextAccuracy::ProviderReported,
        }
        .fill_fraction(),
        1.0
    );

    // Dual-locale tooltip formatting: zero raw key / brace leakage, honest ~ prefix.
    for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let estimated = crate::toolbar::format_context_ring_tooltip(
            ContextRingSnapshot {
                usage_pct: 12,
                used_tokens: 30_720,
                window_tokens: 256_000,
                accuracy: ContextAccuracy::Estimated,
            },
            &i18n,
        );
        let reported = crate::toolbar::format_context_ring_tooltip(
            ContextRingSnapshot {
                usage_pct: 48,
                used_tokens: 122_880,
                window_tokens: 256_000,
                accuracy: ContextAccuracy::ProviderReported,
            },
            &i18n,
        );
        for tip in [&estimated, &reported] {
            assert!(!tip.contains("diag."), "raw key leaked: {tip}");
            assert!(!tip.contains('{'), "unexpanded placeholder: {tip}");
            assert!(tip.contains("256K"), "missing window label: {tip}");
        }
        assert!(
            estimated.contains('~'),
            "estimated tip must keep ~: {estimated}"
        );
        assert!(
            !reported.contains('~'),
            "reported tip must omit ~: {reported}"
        );
        assert!(estimated.contains("(12%)"));
        assert!(reported.contains("(48%)"));
    }

    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let (composer, vcx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        let i18n = I18n::embedded("Flowy");
        ComposerView::new(ui, prompt, i18n, Model::Lite, None, cx)
    });
    vcx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
            events_sub.borrow_mut().push(event.clone());
        })
        .detach();
    });

    let sample_ring = ContextRingSnapshot {
        usage_pct: 36,
        used_tokens: 92_000,
        window_tokens: 256_000,
        accuracy: ContextAccuracy::ProviderReported,
    };

    // HomeDraft must keep the ring hidden even if a snapshot is provided.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::HomeDraft, false);
            state.context_ring = Some(sample_ring);
            view.sync_state(state, cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("composer-context-ring").is_none());

    // ActiveChat with None hides the ring.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let state = test_state(ComposerSurfaceMode::ActiveChat, false);
            view.sync_state(state, cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("composer-context-ring").is_none());

    // ActiveChat with snapshot renders the ring and click emits OpenContextDiagnostics.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.context_ring = Some(sample_ring);
            view.sync_state(state, cx);
        });
        window.draw(cx).clear(cx);
    });
    let ring_bounds = vcx
        .debug_bounds("composer-context-ring")
        .expect("ActiveChat with context snapshot must render context ring");
    vcx.simulate_click(ring_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events.borrow().iter().any(|event| matches!(
            event,
            ComposerEvent::OpenContextDiagnostics
        )),
        "clicking context ring must emit ComposerEvent::OpenContextDiagnostics"
    );
}

#[test]
fn stage_composer_image_bytes_validates_extension_and_stages_safely() {
    let store_root =
        crate::test_support::temp_test_dir("flowy-composer-stage-bytes");
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";

    let (staged_path, byte_len) = staged_storage::stage_composer_image_bytes(
        &store_root,
        png_bytes,
        "png",
    )
    .expect("png staging must succeed");
    assert_eq!(byte_len, png_bytes.len() as u64);
    assert_eq!(
        staged_path.extension().and_then(|e| e.to_str()),
        Some("png")
    );
    assert!(
        staged_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("art-")),
        "staged deliverable image must use art-* prefix"
    );
    assert_eq!(
        std::fs::read(&staged_path).expect("read staged bytes"),
        png_bytes
    );

    let (jpg_path, _) = staged_storage::stage_composer_image_bytes(
        &store_root,
        b"jpeg-bytes",
        ".JPEG",
    )
    .expect("jpeg extension normalization must succeed");
    assert_eq!(jpg_path.extension().and_then(|e| e.to_str()), Some("jpg"));

    let empty_err =
        staged_storage::stage_composer_image_bytes(&store_root, b"", "png")
            .expect_err("empty image payload must fail");
    assert_eq!(empty_err.kind(), std::io::ErrorKind::InvalidData);

    for bad_ext in ["svg", "gif", "pdf", "../evil.png", ""] {
        let err = staged_storage::stage_composer_image_bytes(
            &store_root,
            png_bytes,
            bad_ext,
        )
        .expect_err("non-vision extension must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn attachment_tray_lightbox_emits_original_display_name_and_hides_send_back(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let store_root =
        crate::test_support::temp_test_dir("flowy-composer-att-lightbox");
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
    let (staged_path, byte_len) = staged_storage::stage_composer_image_bytes(
        &store_root,
        png_bytes,
        "png",
    )
    .expect("stage png for attachment tray");

    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let (composer, vcx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        let i18n = I18n::embedded("Flowy");
        ComposerView::new(ui, prompt, i18n, Model::Lite, None, cx)
    });
    vcx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
            events_sub.borrow_mut().push(event.clone());
        })
        .detach();
    });

    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.sync_state(
                test_state(ComposerSurfaceMode::ActiveChat, false),
                cx,
            );
            view.insert_staged_attachment(
                flowy_agent::AttachmentReference {
                    path: staged_path.clone(),
                    mime: "image/png".into(),
                    display_name: "Revenue Chart.png".into(),
                    byte_len,
                    staged: true,
                },
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    for _ in 0..30 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(32));
        let pending = vcx.update(gpui::Window::simulate_next_frame);
        vcx.run_until_parked();
        if pending == 0 {
            break;
        }
    }
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let preview_bounds = vcx
        .debug_bounds("composer-att-preview-0")
        .expect("image attachment tray card must expose preview button");
    vcx.simulate_click(preview_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();

    let emitted = events.borrow().iter().find_map(|event| match event {
        ComposerEvent::PreviewLocalFile(req) => Some(req.clone()),
        _ => None,
    });
    let req =
        emitted.expect("clicking image attachment must emit PreviewLocalFile");
    assert_eq!(req.path, staged_path.to_string_lossy());
    assert_eq!(
        req.display_name.as_deref(),
        Some("Revenue Chart.png"),
        "Lightbox preview must preserve original display_name instead of opaque staged filename"
    );
    assert!(
        !req.allow_send_to_composer,
        "Lightbox opened from composer tray must hide Send-to-Composer button"
    );

    let _ = std::fs::remove_dir_all(&store_root);
}

#[gpui::test]
fn pr2b_mention_category_bar_ctrl_tab_dir_drill_down_and_knowledge_chip(
    cx: &mut gpui::TestAppContext,
) {
    use crate::completion::mention_search::{
        MentionFilterTab, MentionSource as _, WorkspaceFileMentionSource,
    };
    use gpui::EntityInputHandler as _;
    cx.update(gpui_kit::base::init);
    let ws_root = crate::test_support::temp_test_path("flowy-pr2b-ws");
    std::fs::create_dir_all(ws_root.join("z_folder")).expect("create dir");
    std::fs::create_dir_all(ws_root.join("My Reports"))
        .expect("create space dir");
    std::fs::write(ws_root.join("z_folder/deep_note.md"), "# note")
        .expect("write file");
    std::fs::write(ws_root.join("alpha.rs"), "fn a() {}")
        .expect("write root file");

    let (composer, vcx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        let i18n = I18n::embedded("Flowy");
        ComposerView::new(ui, prompt, i18n, Model::Lite, None, cx)
    });

    // 1. Without knowledge entries, `@` category bar hides the Knowledge pill.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.mention_workspace_root = Some(ws_root.clone());
            view.sync_state(state, cx);
            view.trigger_at_mention(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("composer-mention-category-bar").is_some());
    assert!(vcx.debug_bounds("composer-mention-tab-all").is_some());
    assert!(vcx.debug_bounds("composer-mention-tab-files").is_some());
    assert!(
        vcx.debug_bounds("composer-mention-tab-deliverables")
            .is_some()
    );
    assert!(vcx.debug_bounds("composer-mention-tab-threads").is_some());
    assert!(
        vcx.debug_bounds("composer-mention-tab-knowledge").is_none(),
        "Knowledge tab must hide when catalog is empty"
    );

    // 2. With mock independent KnowledgeMentionSeed catalog (zero persona coupling),
    //    Knowledge tab renders, clicking it keeps popover open, Ctrl+Tab cycles,
    //    and accepting inserts KnowledgeEntry reference with light metadata.
    let kb_seeds: std::sync::Arc<[KnowledgeMentionSeed]> =
        std::sync::Arc::from([
            KnowledgeMentionSeed {
                entry_id: "mock-kb-1".into(),
                source_kind: "mock_wiki".into(),
                name: "API Conventions".into(),
                usage: Some("Reviewing endpoints".into()),
                excerpt: "Always return structured JSON errors.".into(),
            },
            KnowledgeMentionSeed {
                entry_id: "mock-kb-2".into(),
                source_kind: "mock_wiki".into(),
                name: "Release Checklist".into(),
                usage: Some("Shipping builds".into()),
                excerpt: "Verify light and dark themes before tagging.".into(),
            },
        ]);
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.mention_workspace_root = Some(ws_root.clone());
            state.knowledge = kb_seeds;
            view.sync_state(state, cx);
            let fh = view.prompt.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            view.prompt.update(cx, |ed, cx| {
                ed.set_value("@api", window, cx);
                ed.set_selected_range(4..4, cx);
            });
            let prompt = view.prompt.clone();
            view.handle_prompt_change(&prompt, cx);
        });
        window.draw(cx).clear(cx);
    });
    // Left arrow while `@` popup is open MUST move editor cursor (never hijacked).
    let cursor_before_left =
        vcx.read_entity(&composer, |view, cx| view.prompt.read(cx).cursor());
    vcx.simulate_keystrokes("left");
    vcx.run_until_parked();
    let cursor_after_left =
        vcx.read_entity(&composer, |view, cx| view.prompt.read(cx).cursor());
    assert!(
        cursor_after_left < cursor_before_left,
        "Left arrow must remain unhijacked in ComposerPopupOpen: {cursor_before_left} -> {cursor_after_left}"
    );
    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();

    let kb_tab = vcx
        .debug_bounds("composer-mention-tab-knowledge")
        .expect("Knowledge tab must render when catalog is non-empty");
    vcx.simulate_click(kb_tab.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&composer, |view, _| {
        assert!(view.host().is_popup_open());
        assert_eq!(
            view.host().mention_search().filter_tab(),
            MentionFilterTab::Knowledge
        );
        assert_eq!(view.host().popup_candidates().len(), 1);
        assert_eq!(view.host().popup_candidates()[0].id, "knowledge:mock-kb-1");
    });

    // Real Ctrl+Tab keystroke cycles Knowledge -> All.
    vcx.simulate_keystrokes("ctrl-tab");
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&composer, |view, _| {
        assert_eq!(
            view.host().mention_search().filter_tab(),
            MentionFilterTab::All,
            "Ctrl+Tab must cycle Knowledge -> All"
        );
    });
    let kb_tab = vcx
        .debug_bounds("composer-mention-tab-knowledge")
        .expect("Knowledge tab visible after Ctrl+Tab");
    vcx.simulate_click(kb_tab.center(), gpui::Modifiers::none());
    vcx.run_until_parked();

    // Accept `@knowledge` candidate and verify compiled KnowledgeEntry reference.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.confirm_popup_selection(Some(0), window, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.read_entity(&composer, |view, cx| {
        let sub = view.compile_submission(None, None, cx);
        assert!(
            sub.references.iter().any(|r| matches!(
                r,
                flowy_agent::ContextReference::KnowledgeEntry {
                    entry_id,
                    source_kind: Some(src),
                    name: Some(name),
                    ..
                } if entry_id == "mock-kb-1"
                    && src == "mock_wiki"
                    && name == "API Conventions"
            )),
            "accepted @knowledge chip must compile KnowledgeEntry reference: {:?}",
            sub.references
        );
    });

    // 3. Ctrl+Tab on `/` slash popup is a no-op (keeps filter_tab == All).
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.prompt.update(cx, |ed, cx| {
                ed.set_value("/", window, cx);
                ed.set_selected_range(1..1, cx);
            });
            let prompt = view.prompt.clone();
            view.handle_prompt_change(&prompt, cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("composer-mention-category-bar").is_none());
    vcx.simulate_keystrokes("ctrl-tab");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, _| {
        assert_eq!(
            view.host().mention_search().filter_tab(),
            MentionFilterTab::All
        );
    });

    // 4. Directory Tab drill-down preserves preceding inline token, replaces `@`
    //    with `@z_folder/`, and stays open; IME active makes Tab a no-op;
    //    space-named dir (`My Reports`) and regular file (`alpha.rs`) confirm on Tab.
    let ws_matches =
        WorkspaceFileMentionSource::new(Some(ws_root.clone())).search("", 10);
    let select_ws_candidate = |view: &mut ComposerView, id: &str| {
        let idx = ws_matches
            .iter()
            .position(|c| c.id == id)
            .unwrap_or_else(|| panic!("{id} in workspace search"));
        view.host_mut()
            .apply_async_workspace_mentions(u64::MAX, ws_matches.clone());
        view.host_mut()
            .set_popup_filter_tab(MentionFilterTab::Files);
        view.host_mut().select_popup_index(idx);
    };

    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.prompt.update(cx, |ed, cx| {
                ed.set_value("", window, cx);
            });
            view.mount_skill(
                &flowy_agent::SkillInvocationRef {
                    skill_id: "flowy/review".into(),
                    display_label: "Code Review".into(),
                },
                true,
                window,
                cx,
            );
            view.trigger_at_mention(window, cx);
        });
    });
    // Flush deferred InputEvent::Change from `trigger_at_mention` before
    // delivering the simulated async workspace-file scan results.
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        composer
            .update(cx, |view, _| select_ws_candidate(view, "file:z_folder"));
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("tab");
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&composer, |view, cx| {
        assert!(
            view.host().is_popup_open(),
            "Tab on highlighted directory must keep @ completion popover open"
        );
        assert!(
            view.prompt.read(cx).value().ends_with("@z_folder/"),
            "Tab on directory must expand into `@z_folder/`, got {:?}",
            view.prompt.read(cx).value()
        );
        assert_eq!(
            view.mounted_skill_ids(cx),
            vec!["flowy/review".to_owned()],
            "Tab directory drill-down must preserve preceding inline skill token"
        );
    });

    // IME preedit guard: active marked_text_range makes handle_popup_tab a no-op.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            select_ws_candidate(view, "file:z_folder");
            let before = view.prompt.read(cx).value().to_string();
            view.prompt.update(cx, |ed, cx| {
                ed.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            });
            view.handle_popup_tab(window, cx);
            assert!(
                view.prompt.read(cx).value().starts_with(&before),
                "handle_popup_tab must not clobber active IME preedit"
            );
            assert!(
                view.prompt.update(cx, |ed, cx| ed
                    .marked_text_range(window, cx)
                    .is_some()),
                "handle_popup_tab must leave IME marked_text_range intact"
            );
            view.prompt.update(cx, |ed, cx| {
                ed.unmark_text(window, cx);
            });
        });
    });

    // Non-drillable space-named directory (`My Reports`) and regular file (`alpha.rs`) confirm cleanly on Tab.
    for (target_id, expect_is_dir) in
        [("file:My Reports", true), ("file:alpha.rs", false)]
    {
        vcx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.prompt.update(cx, |ed, cx| {
                    ed.set_value("", window, cx);
                });
                view.trigger_at_mention(window, cx);
            });
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            composer.update(cx, |view, _| select_ws_candidate(view, target_id));
            window.draw(cx).clear(cx);
        });
        vcx.simulate_keystrokes("tab");
        vcx.run_until_parked();
        vcx.read_entity(&composer, |view, cx| {
            assert!(
                !view.host().is_popup_open(),
                "Tab on {target_id} must confirm chip and close popup"
            );
            let sub = view.compile_submission(None, None, cx);
            assert!(sub.references.iter().any(|r| matches!(
                r,
                flowy_agent::ContextReference::WorkspaceFile { is_dir, .. }
                    if *is_dir == expect_is_dir
            )));
        });
    }

    let _ = std::fs::remove_dir_all(&ws_root);
}

#[gpui::test]
fn composer_empty_box_up_down_recall_respects_multiline_ime_quotes_and_suppresses_slash_popup(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::EntityInputHandler as _;

    let history: std::sync::Arc<[String]> = std::sync::Arc::from([
        "first prompt".to_owned(),
        "/review check PR".to_owned(),
        "line 1\nline 2".to_owned(),
    ]);

    let (composer, vcx) = cx.add_window_view({
        let history = std::sync::Arc::clone(&history);
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let prompt = cx.new(|cx| TextareaState::new(window, cx));
            let mut view = ComposerView::new(
                ui,
                prompt,
                I18n::embedded("Flowy"),
                Model::Lite,
                None,
                cx,
            );
            let mut state = test_state(ComposerSurfaceMode::HomeDraft, false);
            state.sent_prompt_history = std::sync::Arc::clone(&history);
            view.sync_state(state, cx);
            view
        }
    });

    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| view.focus_prompt(window, cx));
        window.draw(cx).clear(cx);
    });

    // HomeDraft must NOT recall even when empty and history slice is populated.
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(view.prompt.read(cx).value().as_ref(), "");
    });

    // Switch to ActiveChat and verify multi-line boundary + `/` popup suppression.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.sent_prompt_history = std::sync::Arc::clone(&history);
            view.sync_state(state, cx);
            view.focus_prompt(window, cx);
        });
        window.draw(cx).clear(cx);
    });

    // 1st Up on empty box -> newest prompt ("line 1\nline 2"), caret on line 1.
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        let ed = view.prompt.read(cx);
        assert_eq!(ed.value().as_ref(), "line 1\nline 2");
        assert_eq!(ed.cursor_position().line, 1);
    });

    // 2nd Up inside multi-line prompt -> moves caret to line 0 WITHOUT stepping history.
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        let ed = view.prompt.read(cx);
        assert_eq!(ed.value().as_ref(), "line 1\nline 2");
        assert_eq!(ed.cursor_position().line, 0);
    });

    // 3rd Up at line 0 -> steps to "/review check PR" and suppresses `/` popup.
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(view.prompt.read(cx).value().as_ref(), "/review check PR");
        assert!(
            !view.host().is_popup_open(),
            "recalling a leading `/` prompt must suppress slash completion popup"
        );
    });

    // 4th & 5th Up -> steps to "first prompt" and clamps at index 0.
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(view.prompt.read(cx).value().as_ref(), "first prompt");
    });

    // Down steps forward through "/review check PR" -> "line 1\nline 2" -> empty "".
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(view.prompt.read(cx).value().as_ref(), "/review check PR");
    });
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(view.prompt.read(cx).value().as_ref(), "line 1\nline 2");
        assert_eq!(view.prompt.read(cx).cursor_position().line, 1);
    });
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(view.prompt.read(cx).value().as_ref(), "");
    });

    // Active quote blocks entering recall on empty box.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.sent_prompt_history = std::sync::Arc::clone(&history);
            state.active_quote = Some(ActiveQuote {
                role: QuoteRole::Assistant,
                excerpt: "quoted answer".into(),
                source_message_id: None,
                attachment_summary: None,
                preview_image: None,
            });
            view.sync_state(state, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(
            view.prompt.read(cx).value().as_ref(),
            "",
            "Up must not enter recall while an active quote is mounted"
        );
    });

    // Clear quote, recall newest, then manually edit -> exits recall so next Up does NOT overwrite user edit.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.sent_prompt_history = std::sync::Arc::clone(&history);
            view.sync_state(state, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("!");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(
            view.prompt.read(cx).value().as_ref(),
            "line 1\nline 2!",
            "manual edit must exit recall mode so Up only moves caret"
        );
        assert_eq!(view.prompt.read(cx).cursor_position().line, 0);
    });

    // IME preedit guard: marked text prevents recall from clobbering composition.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.apply_programmatic_content(
                theme::InputContent::new(""),
                window,
                cx,
            );
            view.prompt.update(cx, |ed, cx| {
                ed.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            });
            view.handle_history_recall(-1, window, cx);
            assert_eq!(view.prompt.read(cx).value().as_ref(), "ni");
            assert!(view.prompt.update(cx, |ed, cx| {
                ed.marked_text_range(window, cx).is_some()
            }));
            view.prompt.update(cx, |ed, cx| ed.unmark_text(window, cx));
        });
    });

    // Mounting a quote mid-recall exits recall cleanly (even if quote is later removed).
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.apply_programmatic_content(
                theme::InputContent::new(""),
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.sent_prompt_history = std::sync::Arc::clone(&history);
            state.active_quote = Some(ActiveQuote::plain(
                QuoteRole::Assistant,
                "mid-recall quote",
            ));
            view.sync_state(state, cx);
            let mut cleared =
                test_state(ComposerSurfaceMode::ActiveChat, false);
            cleared.sent_prompt_history = std::sync::Arc::clone(&history);
            view.sync_state(cleared, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(
            view.prompt.read(cx).value().as_ref(),
            "line 1\nline 2",
            "mounting a quote mid-recall must permanently exit recall for that draft"
        );
    });

    // Soft-wrapped long paragraph (0 explicit `\n`) moves across visual rows before stepping history.
    let wrapped_prompt = "alpha beta gamma delta epsilon ".repeat(14);
    let wrapped_history: std::sync::Arc<[String]> =
        std::sync::Arc::from(["older item".to_owned(), wrapped_prompt.clone()]);
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.sent_prompt_history = std::sync::Arc::clone(&wrapped_history);
            view.sync_state(state, cx);
            view.apply_programmatic_content(
                theme::InputContent::new(""),
                window,
                cx,
            );
            view.focus_prompt(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let visual_rows = vcx.read_entity(&composer, |view, cx| {
        let ed = view.prompt.read(cx);
        assert_eq!(ed.value().as_ref(), wrapped_prompt.as_str());
        ed.display_map().display_row_count()
    });
    assert!(
        visual_rows >= 2,
        "long recalled prompt must soft-wrap into >=2 visual rows, got {visual_rows}"
    );
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    vcx.read_entity(&composer, |view, cx| {
        assert_eq!(
            view.prompt.read(cx).value().as_ref(),
            wrapped_prompt.as_str(),
            "first Up from bottom visual row of soft-wrapped prompt must stay in prompt"
        );
    });

    // Verify `/` completion popup draws cleanly with `argument_hint` on SkillChip.
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.apply_programmatic_content(
                theme::InputContent::new(""),
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("/");
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&composer, |view, _| {
        assert!(view.host().is_popup_open());
        let first = view.host().popup_candidates().first().expect("skill row");
        assert_eq!(first.hint.as_deref(), Some("<pr-number>"));
    });
}

#[gpui::test]
fn queued_followups_banner_gates_pullback_on_empty_editor_and_emits_events(
    cx: &mut gpui::TestAppContext,
) {
    let events: Rc<RefCell<Vec<ComposerEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let queued: std::sync::Arc<[QueuedFollowupBannerItem]> =
        std::sync::Arc::from([
            QueuedFollowupBannerItem {
                submission_id: "sub-1".into(),
                preview: "follow up one".into(),
                scope_notice_key: Some("project.folder_unavailable"),
            },
            QueuedFollowupBannerItem {
                submission_id: "sub-2".into(),
                preview: "follow up two".into(),
                scope_notice_key: None,
            },
        ]);

    let (composer, vcx) = cx.add_window_view({
        let queued = std::sync::Arc::clone(&queued);
        move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let prompt = cx.new(|cx| TextareaState::new(window, cx));
            let mut view = ComposerView::new(
                ui,
                prompt,
                I18n::embedded("Flowy"),
                Model::Lite,
                None,
                cx,
            );
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.queued_followups = std::sync::Arc::clone(&queued);
            view.sync_state(state, cx);
            cx.subscribe(&cx.entity(), move |_, _, ev: &ComposerEvent, _| {
                events_sub.borrow_mut().push(ev.clone());
            })
            .detach();
            view
        }
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("composer-queued-followups-banner")
            .is_some(),
        "ActiveChat with queued follow-ups must render queued banner"
    );

    // Empty editor -> Edit (pull-back) click emits PullBackQueuedFollowup("sub-1").
    let edit_bounds = vcx
        .debug_bounds("composer-queued-edit-0")
        .expect("edit button");
    vcx.simulate_click(edit_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events
            .borrow()
            .contains(&ComposerEvent::PullBackQueuedFollowup(
                "sub-1".to_owned()
            ))
    );

    // Non-empty editor -> Edit button is disabled (clicking emits nothing), while Cancel still works!
    events.borrow_mut().clear();
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.apply_programmatic_content(
                theme::InputContent::new("unsent draft"),
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    let edit_disabled = vcx
        .debug_bounds("composer-queued-edit-0")
        .expect("disabled edit button");
    vcx.simulate_click(edit_disabled.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        !events
            .borrow()
            .iter()
            .any(|ev| matches!(ev, ComposerEvent::PullBackQueuedFollowup(_))),
        "non-empty composer must disable pull-back click"
    );

    // Even with a non-empty draft (pull-back disabled), clicking the scope
    // reconfirmation button MUST emit `ReconfirmQueuedFollowup("sub-1")`.
    let reconfirm_bounds = vcx
        .debug_bounds("composer-queued-reconfirm-0")
        .expect("clickable reconfirm button");
    vcx.simulate_click(reconfirm_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events
            .borrow()
            .contains(&ComposerEvent::ReconfirmQueuedFollowup(
                "sub-1".to_owned()
            )),
        "clicking reconfirm button must emit ReconfirmQueuedFollowup even when draft is non-empty"
    );

    let cancel_bounds = vcx
        .debug_bounds("composer-queued-cancel-1")
        .expect("cancel button");
    vcx.simulate_click(cancel_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events
            .borrow()
            .contains(&ComposerEvent::CancelQueuedFollowup("sub-2".to_owned()))
    );

    // Clear editor but arm revision_target -> Edit button MUST stay disabled.
    events.borrow_mut().clear();
    vcx.update(|window, cx| {
        composer.update(cx, |view, cx| {
            view.apply_programmatic_content(
                theme::InputContent::new(""),
                window,
                cx,
            );
            let mut state = test_state(ComposerSurfaceMode::ActiveChat, false);
            state.queued_followups = std::sync::Arc::clone(&queued);
            state.revision_target = Some(ActiveRevisionTarget {
                root_session_id: "r-1".into(),
                work_id: "w-1".into(),
                label: "Worker 1".into(),
            });
            view.sync_state(state, cx);
        });
        window.draw(cx).clear(cx);
    });
    let edit_blocked_by_revision = vcx
        .debug_bounds("composer-queued-edit-0")
        .expect("edit button disabled by revision_target");
    vcx.simulate_click(
        edit_blocked_by_revision.center(),
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    assert!(
        !events
            .borrow()
            .iter()
            .any(|ev| matches!(ev, ComposerEvent::PullBackQueuedFollowup(_))),
        "armed revision_target must disable pull-back click"
    );
}

#[gpui::test]
fn pullback_roundtrip_preserves_in_place_references_and_pasted_preview_without_duplication(
    cx: &mut gpui::TestAppContext,
) {
    use flowy_agent::{ContextReference, PromptSubmission, SkillInvocationRef};

    let (composer, vcx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        let prompt = cx.new(|cx| TextareaState::new(window, cx));
        ComposerView::new(
            ui,
            prompt,
            I18n::embedded("Flowy"),
            Model::Lite,
            None,
            cx,
        )
    });

    let initial_sub = PromptSubmission {
        text: "Check @Q3.xlsx and https://example.com/a plus [pasted:clip-1]"
            .into(),
        display_text: Some(
            "/skill:flowy/excel Check @Q3.xlsx and https://example.com/a plus @Pasted (12)"
                .into(),
        ),
        skills: vec![SkillInvocationRef {
            skill_id: "flowy/excel".into(),
            display_label: "Excel".into(),
        }],
        references: vec![
            ContextReference::DeliverableArtifact {
                artifact_id: "art-1".into(),
                display_name: Some("Q3.xlsx".into()),
            },
            ContextReference::ExternalUrl {
                url: "https://example.com/a".into(),
                display_label: None,
            },
            ContextReference::PastedSnippet {
                staging_id: "clip-1".into(),
                staged_path: None,
                byte_len: 240,
                line_count: 12,
                preview: Some("excerpt body".into()),
            },
        ],
        attachments: Vec::new(),
        quote: None,
    };

    // Round-trip 1 + 2: pull back -> compile -> pull back -> compile must be 100% idempotent.
    let mut current = initial_sub.clone();
    for _ in 0..2 {
        let rebuilt = composer.update(vcx, |view, _| {
            view.prepare_submission_prefill_content(
                &current.text,
                Some(&current),
                None,
            )
        });
        vcx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.apply_programmatic_content(rebuilt, window, cx);
            });
            window.draw(cx).clear(cx);
        });
        current = composer
            .read_with(vcx, |view, cx| view.compile_submission(None, None, cx));
        assert_eq!(
            current.text,
            "Check @Q3.xlsx and https://example.com/a plus [pasted:clip-1]",
            "in-place pull-back must never duplicate references or corrupt URL/pasted canonical text"
        );
        assert_eq!(current.skills, initial_sub.skills);
        assert_eq!(current.references, initial_sub.references);
    }

    // Clicking the pulled-back PastedSnippet pill must find `pasted:clip-1` in catalog.
    composer.update(vcx, |view, cx| {
        view.open_pasted_snippet_preview("clip-1", cx);
        let preview = view
            .active_snippet_preview
            .as_ref()
            .expect("pasted preview opened");
        assert_eq!(preview.line_count, 12);
        assert_eq!(preview.byte_len, 240);
        assert_eq!(preview.body, "excerpt body");
    });
}
