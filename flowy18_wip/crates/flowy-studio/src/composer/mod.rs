//! Unified Home/Chat composer module: input host, view, banners, draft store,
//! inline token catalog, trigger state machine, mention search, and submission
//! compiler.

pub mod add_menu;
pub mod attachment_tray;
pub mod banners;
pub mod completion_popover;
pub mod draft_store;
pub mod host;
pub mod link_pills;
pub mod mention_search;
pub mod paste_drop;
pub mod staged_storage;
pub mod submission_compiler;
pub mod token_catalog;
pub mod toolbar;
pub mod trigger_machine;
pub mod view;

use flowy_agent::TurnStatus;

pub use banners::{
    ActiveQuote, ActiveRevisionTarget, QuoteRole, make_quote_excerpt,
    split_quoted_prompt, truncate_quote_excerpt,
};
pub use host::{ComposerEvent, ComposerSurfaceMode, ComposerViewState};
pub use mention_search::{DeliverableMentionSeed, ThreadMentionSeed};
pub use token_catalog::TokenVisualAction;
pub use view::{ChatComposer, SubmitComposer};

impl crate::panel::StudioPanel {
    pub(crate) fn format_duration_secs(&self, secs: u64) -> String {
        self.tf("chat.duration_secs", &[("n", &secs.max(1).to_string())])
    }

    pub(crate) fn working_label(&self, status: &TurnStatus) -> String {
        match status {
            TurnStatus::Error { message } => {
                status_error_label(message, &|key: &str| self.t(key))
            }
            TurnStatus::Running => {
                let duration = self.agent.working_elapsed_secs().map_or_else(
                    || self.format_duration_secs(1),
                    |secs| self.format_duration_secs(secs),
                );
                if let Some(session_id) = self.agent.active_session_id()
                    && let Some(heartbeat) =
                        self.agent.session_heartbeat(&session_id)
                    && let Some(label) =
                        crate::pending_card::localize_heartbeat_action(
                            &heartbeat,
                            &|key: &str| self.t(key),
                        )
                {
                    return format!("{label} \u{00b7} {duration}");
                }
                self.tf("chat.working_for", &[("duration", &duration)])
            }
            other => self.t(other.key()),
        }
    }
}

/// Error status stores an i18n key; older indices may still hold a raw message.
/// Never render either one verbatim: translate keys and mask raw text behind a
/// generic, localized error line.
fn status_error_label(message: &str, t: &dyn Fn(&str) -> String) -> String {
    if message.starts_with("notice.") || message.starts_with("chat.") {
        t(message)
    } else {
        t("chat.status_error")
    }
}

#[cfg(test)]
mod tests {
    use super::banners::compose_quoted_prompt;
    use super::view::ComposerView;
    use super::*;
    use flowy_agent::Model;
    use flowy_i18n::I18n;
    use flowy_ui as theme;
    use gpui::{AppContext as _, Focusable as _, Role};
    use gpui_kit::base::input::TextareaState;
    use gpui_kit::test::TestQueryExt as _;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn fake_t(key: &str) -> String {
        format!("<{key}>")
    }

    fn test_state(
        mode: ComposerSurfaceMode,
        legacy: bool,
    ) -> ComposerViewState {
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
            show_workspace_picker: mode == ComposerSurfaceMode::HomeDraft,
            workspace_menu_open: false,
            workspace_label: gpui::SharedString::default(),
            workspace_full_path: None,
            workspace_bound: false,
            mention_workspace_root: None,
            installed_skills: vec![crate::ports::SkillChip {
                id: "flowy/review".into(),
                title: "Code Review".into(),
                summary: "Review changes".into(),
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
            active_quote: None,
            revision_target: None,
            draft_recovery: None,
            add_menu_open: false,
        }
    }

    #[test]
    fn error_status_translates_keys_and_masks_raw_messages() {
        assert_eq!(
            status_error_label("chat.status_error", &fake_t),
            "<chat.status_error>"
        );
        assert_eq!(
            status_error_label("notice.agent_failed", &fake_t),
            "<notice.agent_failed>"
        );
        assert_eq!(
            status_error_label("model reported an error", &fake_t),
            "<chat.status_error>"
        );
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
        let quote = ActiveQuote {
            role: QuoteRole::Assistant,
            excerpt: "深圳今日晴朗，气温 24°C".into(),
        };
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
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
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
                st.active_quote = Some(ActiveQuote {
                    role: QuoteRole::Assistant,
                    excerpt: "Quoted summary".into(),
                });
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
                    (lh - resolved.multiline_line_height()).abs()
                        <= gpui::px(0.5),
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
            view.sync_state(
                test_state(ComposerSurfaceMode::HomeDraft, false),
                cx,
            );
            view
        });

        vcx.update(|_, cx| {
            cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
                events_sub.borrow_mut().push(event.clone());
            })
            .detach();
        });

        let prompt =
            prompt_holder.borrow().clone().expect("prompt initialized");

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
    fn composer_icon_popovers_anchor_6px_above_triggers_without_floating_above_card(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir().join(format!(
            "flowy-composer-anchor-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&store_root).expect("create temp store");

        let (panel, vcx) = cx.add_window_view({
            let store_root = store_root.clone();
            move |window, cx| {
                let ui = theme::UiContext::new(
                    theme::ThemeOptions::default(),
                    false,
                    cx,
                );
                let config = crate::StudioConfig {
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root,
                    llm: flowy_agent::LlmConfig::default(),
                    drawer_width: 340.0,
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

            let trigger =
                vcx.debug_bounds(trigger_selector).unwrap_or_else(|| {
                    panic!("missing trigger {trigger_selector}")
                });
            let popover =
                vcx.debug_bounds(popover_selector).unwrap_or_else(|| {
                    panic!("missing popover {popover_selector}")
                });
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
            cx.subscribe(
                &panel,
                move |_, ev: &crate::panel::StudioEvent, _| {
                    model_events_sub.borrow_mut().push(ev.clone());
                },
            )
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
                    el.visible()
                        && el.label().is_some_and(|l| l == standard_label)
                })
                .map(|el| el.bounds())
        });
        let bounds =
            standard_row.expect("visible Standard tier row in model-list");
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
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir().join(format!(
            "flowy-composer-draft-iso-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&store_root).expect("create temp store");

        let (panel, vcx) = cx.add_window_view({
            let store_root = store_root.clone();
            move |window, cx| {
                let ui = theme::UiContext::new(
                    theme::ThemeOptions::default(),
                    false,
                    cx,
                );
                let config = crate::StudioConfig {
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root,
                    llm: flowy_agent::LlmConfig::default(),
                    drawer_width: 340.0,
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
                    composer.sync_draft_context(
                        ComposerSurfaceMode::HomeDraft,
                        None,
                    );
                    composer.host_mut().record_draft_edit(
                        &theme::InputContent::new("Home recovery draft intact"),
                        None,
                    );
                    composer.host_mut().flush_drafts();
                });

                let a =
                    p.agent.create_router_session().expect("create session A");
                let b =
                    p.agent.create_router_session().expect("create session B");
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

        let (reloaded, _) = draft_store::ComposerDraftStore::load(&store_root);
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
        let (reloaded_after_home, _) =
            draft_store::ComposerDraftStore::load(&store_root);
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
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir().join(format!(
            "flowy-composer-pending-rich-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&store_root).expect("create temp store");

        let (panel, vcx) = cx.add_window_view({
            let store_root = store_root.clone();
            move |window, cx| {
                let ui = theme::UiContext::new(
                    theme::ThemeOptions::default(),
                    false,
                    cx,
                );
                let config = crate::StudioConfig {
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root,
                    llm: flowy_agent::LlmConfig::default(),
                    drawer_width: 340.0,
                };
                crate::StudioPanel::new(config, ui, window, cx)
            }
        });

        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let (session_a, session_b) = vcx.update(|window, cx| {
            let (a, b) = panel.update(cx, |p, cx| {
                let a =
                    p.agent.create_router_session().expect("create session A");
                let b =
                    p.agent.create_router_session().expect("create session B");
                p.open_session(&a, cx);
                (a, b)
            });
            window.draw(cx).clear(cx);
            (a, b)
        });

        // Queue rich InputContent with an inline token and DO NOT draw yet.
        vcx.update(|_window, cx| {
            panel.update(cx, |p, cx| {
                let meta = token_catalog::ComposerTokenMetadata {
                    kind: token_catalog::ComposerTokenKind::WorkspaceFile,
                    display_label: "main.rs".to_owned(),
                    canonical_text: "@main.rs".to_owned(),
                    skill: None,
                    reference: Some(
                        flowy_agent::ContextReference::WorkspaceFile {
                            path: std::path::PathBuf::from("src/main.rs"),
                            display_label: Some("main.rs".to_owned()),
                            is_dir: false,
                        },
                    ),
                    attachment: None,
                };
                let token =
                    token_catalog::ComposerTokenCatalog::build_inline_token(
                        "tok-src-main",
                        &meta,
                    );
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

        let (reloaded, _) = draft_store::ComposerDraftStore::load(&store_root);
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
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir().join(format!(
            "flowy-composer-submit-tx-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&store_root).expect("create temp store");

        let (panel, vcx) = cx.add_window_view({
            let store_root = store_root.clone();
            move |window, cx| {
                let ui = theme::UiContext::new(
                    theme::ThemeOptions::default(),
                    false,
                    cx,
                );
                let config = crate::StudioConfig {
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root,
                    llm: flowy_agent::LlmConfig::default(),
                    drawer_width: 340.0,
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
                    composer.sync_draft_context(
                        ComposerSurfaceMode::HomeDraft,
                        None,
                    );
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

        let (reloaded_deferred, _) =
            draft_store::ComposerDraftStore::load(&store_root);
        assert!(
            reloaded_deferred.recoverable_home_draft().is_none(),
            "deferred submit must clear persisted __home__ draft on disk"
        );

        // (b) invalidate_submission clears any active submit transaction.
        // (c) commit_submit_transaction(false) preserves an in-flight follow-up
        // draft while commit_submit_transaction(true) clears it on disk.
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
                    composer.commit_submit_transaction(false, cx);
                });
                sid
            })
        });

        let (reloaded_followup, _) =
            draft_store::ComposerDraftStore::load(&store_root);
        assert_eq!(
            reloaded_followup
                .chat_draft_for(&session_id)
                .map(|d| d.text.as_str()),
            Some("In-flight follow-up draft"),
            "commit_submit_transaction(false) must preserve in-flight follow-up draft on disk"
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
                    composer.commit_submit_transaction(true, cx);
                });
            });
        });

        let (reloaded_cleared, _) =
            draft_store::ComposerDraftStore::load(&store_root);
        assert!(
            reloaded_cleared.chat_draft_for(&session_id).is_none(),
            "commit_submit_transaction(true) must clear the submitted draft on disk"
        );

        let _ = std::fs::remove_dir_all(&store_root);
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

        let skills: Vec<crate::ports::SkillChip> = vec![
            crate::ports::SkillChip {
                id: "flowy/review".into(),
                title: "Code Review".into(),
                summary: "Review changes".into(),
                official: false,
            },
            crate::ports::SkillChip {
                id: "flowy/excel".into(),
                title: "Excel Helper".into(),
                summary: "Spreadsheets".into(),
                official: true,
            },
            crate::ports::SkillChip {
                id: "flowy/pdf".into(),
                title: "PDF Reader".into(),
                summary: "PDFs".into(),
                official: true,
            },
            crate::ports::SkillChip {
                id: "flowy/sql".into(),
                title: "SQL Helper".into(),
                summary: "Queries".into(),
                official: false,
            },
            crate::ports::SkillChip {
                id: "flowy/slides".into(),
                title: "Slides Deck".into(),
                summary: "Decks".into(),
                official: false,
            },
            crate::ports::SkillChip {
                id: "flowy/extra".into(),
                title: "Sixth Skill".into(),
                summary: "Over limit".into(),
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
        let prompt =
            prompt_holder.borrow().clone().expect("prompt initialized");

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
                    window,
                    cx,
                )
            });
            assert_eq!(
                outcome,
                host::SkillInsertOutcome::FocusedExisting(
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
                        window,
                        cx,
                    );
                    assert_eq!(out, host::SkillInsertOutcome::Inserted);
                }
                let sixth = view.mount_skill(
                    &flowy_agent::SkillInvocationRef {
                        skill_id: skills[5].id.clone(),
                        display_label: skills[5].title.clone(),
                    },
                    window,
                    cx,
                );
                assert_eq!(sixth, host::SkillInsertOutcome::LimitReached);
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
            ComposerTokenCatalog, ComposerTokenKind, resolve_token_click,
            resolve_token_tooltip,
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
                ComposerTokenKind::ConversationThread,
                "Architecture Discussion"
            ))
        );
        assert_eq!(
            catalog
                .get("artifact:art-q3")
                .map(|m| (m.kind, m.display_label.as_str())),
            Some((ComposerTokenKind::DeliverableArtifact, "Q3 Report.pdf"))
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
            Some(TokenVisualAction::OpenExternalUrl(
                "https://example.com/docs".into()
            ))
        );

        // 2. Live SplitsSelection deferral + retry_deferred_link_pills recovery.
        let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
            Rc::new(RefCell::new(None));
        let prompt_init = Rc::clone(&prompt_holder);
        let (composer, vcx) = cx.add_window_view(move |window, cx| {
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
            view.sync_state(st, cx);
            view
        });
        let prompt =
            prompt_holder.borrow().clone().expect("prompt initialized");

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

    #[gpui::test]
    fn slice3_add_menu_four_groups_model_quiet_and_home_sparkle_easter_egg(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir().join(format!(
            "flowy-composer-slice3-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&store_root).expect("create temp store");

        let (panel, vcx) = cx.add_window_view({
            let store_root = store_root.clone();
            move |window, cx| {
                let ui = theme::UiContext::new(
                    theme::ThemeOptions::default(),
                    false,
                    cx,
                );
                let config = crate::StudioConfig {
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root,
                    llm: flowy_agent::LlmConfig::default(),
                    drawer_width: 340.0,
                };
                let mut panel = crate::StudioPanel::new(config, ui, window, cx);
                panel.cloud_ready = true;
                panel.set_installed_skills(
                    vec![crate::ports::SkillChip {
                        id: "flowy/excel".into(),
                        title: "Excel Helper".into(),
                        summary: "Spreadsheets & CSV".into(),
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

        // 1. Open `+` menu: verify Local files, Skill item, non-interactive
        //    Connectors, Preferences toggle; clicking Skill mounts inline token.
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
        assert!(vcx.debug_bounds("composer-add-menu-scroll").is_some());

        let (skill_center, files_seen, prefs_seen, connectors_interactive) =
            vcx.update(|window, cx| {
                let p = panel.read(cx);
                let files_lbl = p.t("composer.add_local_files");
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
                let skill_btn = buttons
                    .iter()
                    .find(|b| {
                        b.label().is_some_and(|l| l.contains("Excel Helper"))
                    })
                    .expect("Insert Skill button in + menu");
                (
                    skill_btn.bounds().center(),
                    files_seen,
                    prefs_seen,
                    conn_btn,
                )
            });
        assert!(files_seen, "+ menu must include Local files row");
        assert!(prefs_seen, "+ menu must include Preferences toggle");
        assert!(
            !connectors_interactive,
            "Connectors Coming soon row must stay non-interactive"
        );
        vcx.simulate_click(skill_center, gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.read_entity(&panel, |p, cx| {
            assert!(!p.is_add_menu_open());
            assert_eq!(
                p.composer.read(cx).mounted_skill_ids(cx),
                vec!["flowy/excel".to_owned()]
            );
        });

        // 2. Home Sparkle badge click cycles greeting (1x) -> warm-ink easter
        //    egg (3x) -> default title (4x).
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let sparkle_bounds = vcx
            .debug_bounds("home-sparkle-badge")
            .expect("home sparkle badge bounds");
        for expected_clicks in [1_u8, 2, 3, 0] {
            vcx.simulate_click(
                sparkle_bounds.center(),
                gpui::Modifiers::none(),
            );
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let p = panel.read(cx);
                assert_eq!(p.home_sparkle_clicks, expected_clicks);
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
            vcx.simulate_click(
                sparkle_bounds.center(),
                gpui::Modifiers::none(),
            );
            vcx.run_until_parked();
        }
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let p = panel.read(cx);
            assert_eq!(p.home_sparkle_clicks, 3);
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

    #[test]
    fn slice4_staged_storage_7d_gc_and_symlink_fail_closed() {
        use std::collections::HashSet;
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir()
            .join(format!("flowy-slice4-gc-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&root).expect("create root");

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

        let mut store = draft_store::ComposerDraftStore::load(&root).0;
        store.upsert(
            draft_store::HOME_DRAFT_KEY,
            draft_store::ComposerDraftSnapshot {
                text: "keep".into(),
                tokens: Vec::new(),
                active_quote: None,
                attachments: vec![draft_store::DraftAttachmentRecord {
                    path: staged_file.clone(),
                    mime: "text/plain".into(),
                    display_name: "keep.txt".into(),
                    byte_len: byte_len as u64,
                    staged: true,
                }],
                updated_at_ms: 1,
            },
        );
        store.save().expect("save draft store");

        // ComposerHost startup runs 7d orphan GC: deletes old_orphan only.
        let _host = host::ComposerHost::new(Some(&root));
        assert!(!old_orphan.exists(), "8d unreferenced orphan must be GCd");
        assert!(staged_file.exists(), "referenced old file must survive GC");
        assert!(
            fresh_orphan.exists(),
            "fresh unreferenced file must survive"
        );

        // Junction/reparse directory fail-closed guard.
        #[cfg(windows)]
        {
            let junc_root = std::env::temp_dir().join(format!(
                "flowy-slice4-junc-{}-{stamp}",
                std::process::id()
            ));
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
                assert!(keep.exists(), "GC must never delete through junction");
            }
            let _ = std::fs::remove_dir_all(&junc_root);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn slice4_smart_drop_routes_workspace_vs_tray_and_rejects_unsafe(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir()
            .join(format!("flowy-slice4-drop-{}-{stamp}", std::process::id()));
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
        let prompt =
            prompt_holder.borrow().clone().expect("prompt initialized");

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
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir()
            .join(format!("flowy-slice4-paste-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&store_root).expect("create temp store");

        let prompt_holder: Rc<RefCell<Option<gpui::Entity<TextareaState>>>> =
            Rc::new(RefCell::new(None));
        let prompt_init = Rc::clone(&prompt_holder);
        let root_clone = store_root.clone();

        let (composer, vcx) = cx.add_window_view(move |window, cx| {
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
                Some(&root_clone),
                cx,
            );
            view.sync_state(
                test_state(ComposerSurfaceMode::HomeDraft, false),
                cx,
            );
            view
        });
        let prompt =
            prompt_holder.borrow().clone().expect("prompt initialized");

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
            let sid = id.strip_prefix("pasted:").expect("pasted token prefix").to_owned();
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
            staged_storage::read_staged_text(&store_root, &staging_id)
                .as_deref(),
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
            assert!(items[0].attachment.path.exists());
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
    fn slice4_home_restart_recovery_pill_and_missing_attachment_guard(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir().join(format!(
            "flowy-slice4-recovery-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&store_root).expect("create temp store");
        let keep_file = store_root.join("keep.txt");
        let gone_file = store_root.join("gone.txt");
        std::fs::write(&keep_file, b"keep payload").expect("write keep");

        let mut store = draft_store::ComposerDraftStore::load(&store_root).0;
        store.upsert(
            draft_store::HOME_DRAFT_KEY,
            draft_store::ComposerDraftSnapshot {
                text: "Saved Home idea".into(),
                tokens: Vec::new(),
                active_quote: None,
                attachments: vec![
                    draft_store::DraftAttachmentRecord {
                        path: keep_file,
                        mime: "text/plain".into(),
                        display_name: "keep.txt".into(),
                        byte_len: 12,
                        staged: false,
                    },
                    draft_store::DraftAttachmentRecord {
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
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root: root_clone,
                    llm: flowy_agent::LlmConfig::default(),
                    drawer_width: 340.0,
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
        let dismiss_lbl = vcx2
            .read_entity(&panel2, |p, _| p.t("composer.dismiss_home_draft"));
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
        let (reloaded, _) = draft_store::ComposerDraftStore::load(&store_root);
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
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir().join(format!(
            "flowy-slice4-session-isolation-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&store_root).expect("create temp store");
        let brief = store_root.join("brief.pdf");
        std::fs::write(&brief, b"%PDF-1.4\n").expect("write brief.pdf");

        let root_clone = store_root.clone();
        let (panel, vcx) = cx.add_window_view(move |window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            let config = crate::StudioConfig {
                product: "Flowy",
                i18n: I18n::embedded("Flowy"),
                model: Model::Lite,
                plan: flowy_agent::Plan::Free,
                model_info_version: String::new(),
                model_info_open: false,
                store_root: root_clone,
                llm: flowy_agent::LlmConfig::default(),
                drawer_width: 340.0,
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
                    view.ingest_local_paths(vec![brief.clone()], window, cx);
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

    fn open_wide_window<V: gpui::Render + 'static>(
        cx: &gpui::TestAppContext,
        width: f32,
        height: f32,
        build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<'_, V>) -> V
        + 'static,
    ) -> (gpui::Entity<V>, gpui::VisualTestContext) {
        let mut view_slot = None;
        let mut handle_slot = None;
        cx.update(|cx| {
            let bounds = gpui::Bounds::centered(
                None,
                gpui::size(gpui::px(width), gpui::px(height)),
                cx,
            );
            let handle = cx
                .open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(
                            bounds,
                        )),
                        ..gpui::WindowOptions::default()
                    },
                    |window, cx| {
                        let entity = cx.new(|cx| build(window, cx));
                        view_slot = Some(entity.clone());
                        entity
                    },
                )
                .expect("open wide test window");
            handle_slot = Some(handle);
        });
        let view = view_slot.expect("window view created");
        let handle = handle_slot.expect("window handle created");
        let vcx = gpui::VisualTestContext::from_window(handle.into(), cx);
        (view, vcx)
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

        let (_composer, mut vcx) =
            open_wide_window(cx, 1280.0, 720.0, move |window, cx| {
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
            });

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
    fn composer_card_stays_centered_on_home_and_after_home_to_chat_flip(
        cx: &gpui::TestAppContext,
    ) {
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(gpui_kit::base::init);
        cx.update(|cx| cx.set_reduce_motion(false));
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let store_root = std::env::temp_dir().join(format!(
            "flowy-composer-center-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&store_root).expect("create temp store");

        let root_clone = store_root.clone();
        let (panel, mut vcx) =
            open_wide_window(cx, 1280.0, 720.0, move |window, cx| {
                let ui = theme::UiContext::new(
                    theme::ThemeOptions::default(),
                    false,
                    cx,
                );
                let config = crate::StudioConfig {
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root: root_clone,
                    llm: flowy_agent::LlmConfig::default(),
                    drawer_width: 340.0,
                };
                let mut panel = crate::StudioPanel::new(config, ui, window, cx);
                panel.cloud_ready = true;
                panel
            });

        let assert_card_centered =
            |vcx: &mut gpui::VisualTestContext, stage: &str| {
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
                panel.read(cx).composer.read(cx).host().surface_flip_epoch()
                    > 0,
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
}
