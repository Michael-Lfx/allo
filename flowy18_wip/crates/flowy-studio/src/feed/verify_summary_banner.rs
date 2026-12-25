//! Transparent-denominator four-state verification summary banner (`RenderOnce`).
//!
//! Displays `passed / total`, explicit `Failed` / `Unknown` / `Skipped` count
//! badges (never collapsing `Unknown` or `Skipped` into pass), a prominent
//! `Stale` invalidation alert [`theme::Notice`] when post-verification
//! mutations occur, and a strictly user-side "Undo" button backed by CAS/WAL.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_i18n::I18n;
use flowy_studio_ports::{UndoTargetSummary, VerifySummaryProjection};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    App, Context, Entity, FontWeight, IntoElement, RenderOnce, SharedString,
    Task, Window, div, prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

use crate::feed::ChatFeed;
use crate::pending_card::stable_card_hash;

/// Single-slot generation-fenced asynchronous refresher that offloads
/// [`project_session_verify_summary_and_undo_targets`] (disk SHA-256 +
/// `SQLite` freshness sync + WAL undo targets in one pass) onto GPUI's
/// background executor so the main UI thread never blocks on I/O.
pub struct VerifySummaryRefreshSlot {
    task: Option<Task<()>>,
    generation: Arc<AtomicU64>,
}

impl VerifySummaryRefreshSlot {
    #[must_use]
    pub fn new() -> Self {
        Self {
            task: None,
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Cancels any in-flight refresh and synchronously clears the banner + drawer undo state.
    pub fn clear<E: 'static>(
        &mut self,
        feed: &Entity<ChatFeed>,
        drawer: &Entity<crate::drawer::WorkbenchDrawer>,
        cx: &mut Context<'_, E>,
    ) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.task = None;
        feed.update(cx, |feed, cx| {
            feed.set_verify_summary(None, cx);
            feed.set_verify_undo_in_flight(false, cx);
        });
        drawer.update(cx, |drawer, cx| {
            drawer.set_session_undo_targets(None, Vec::new(), cx);
            drawer.set_undo_in_flight(false, cx);
        });
    }

    /// Schedules an off-UI-thread projection refresh for `session` (clearing
    /// synchronously when `session` is `None` or changes) and applies both the
    /// feed verification banner and drawer WAL undo targets only if both
    /// generation and active session still match upon completion.
    pub fn schedule<E: 'static>(
        &mut self,
        agent: &flowy_agent::AgentHandle,
        session: Option<&str>,
        feed: &Entity<ChatFeed>,
        drawer: &Entity<crate::drawer::WorkbenchDrawer>,
        cx: &mut Context<'_, E>,
    ) {
        let gen_id = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.task = None;
        let Some(sid) = session.filter(|s| !s.trim().is_empty()) else {
            feed.update(cx, |feed, cx| feed.set_verify_summary(None, cx));
            drawer.update(cx, |drawer, cx| {
                drawer.set_session_undo_targets(None, Vec::new(), cx);
                drawer.set_undo_in_flight(false, cx);
            });
            return;
        };
        drawer.update(cx, |drawer, cx| {
            drawer.clear_undo_targets_if_session_changed(Some(sid), cx);
        });
        let agent_bg = agent.clone();
        let sid_bg = sid.to_owned();
        let bg = cx.background_executor().spawn(async move {
            project_session_verify_summary_and_undo_targets(
                &agent_bg,
                Some(&sid_bg),
            )
        });
        let gen_shared = Arc::clone(&self.generation);
        let agent_check = agent.clone();
        let expected_sid = sid.to_owned();
        let feed_target = feed.clone();
        let drawer_target = drawer.clone();
        self.task = Some(cx.spawn(async move |weak, cx| {
            let (projected, undo_targets) = bg.await;
            let _ = weak.update(cx, |_, cx| {
                if gen_shared.load(Ordering::Acquire) != gen_id {
                    return;
                }
                if agent_check.active_session_id().as_deref()
                    != Some(expected_sid.as_str())
                {
                    return;
                }
                feed_target.update(cx, |feed, cx| {
                    feed.set_verify_summary(projected, cx);
                });
                drawer_target.update(cx, |drawer, cx| {
                    drawer.set_session_undo_targets(
                        Some(expected_sid.clone()),
                        undo_targets,
                        cx,
                    );
                });
            });
        }));
    }
    /// Propagates rollback in-flight state to both feed banner and drawer Undo buttons.
    pub fn set_undo_in_flight<E: 'static>(
        in_flight: bool,
        feed: &Entity<ChatFeed>,
        drawer: &Entity<crate::drawer::WorkbenchDrawer>,
        cx: &mut Context<'_, E>,
    ) {
        feed.update(cx, |feed, cx| {
            feed.set_verify_undo_in_flight(in_flight, cx);
        });
        drawer.update(cx, |drawer, cx| {
            drawer.set_undo_in_flight(in_flight, cx);
        });
    }

    /// Schedules a refresh only if the active session has not yet finished
    /// loading drawer undo targets (avoids clobbering already-loaded session
    /// targets when toggling the drawer on the same conversation).
    pub fn schedule_if_drawer_stale<E: 'static>(
        &mut self,
        agent: &flowy_agent::AgentHandle,
        feed: &Entity<ChatFeed>,
        drawer: &Entity<crate::drawer::WorkbenchDrawer>,
        cx: &mut Context<'_, E>,
    ) {
        let active = agent.active_session_id();
        let stale = {
            let drawer_ref = drawer.read(cx);
            !drawer_ref.undo_targets_loaded
                || drawer_ref.undo_targets_session_id != active
        };
        if active.is_some() && stale {
            self.schedule(agent, active.as_deref(), feed, drawer, cx);
        }
    }

    /// Emits a host-only `StudioEvent::UndoVerifiedMutation` bound to the
    /// currently active session (shared by feed banner and workbench drawer).
    pub fn emit_undo_event<
        E: gpui::EventEmitter<crate::StudioEvent> + 'static,
    >(
        agent: &flowy_agent::AgentHandle,
        run_id: String,
        task_id: String,
        target_wal_seq: u64,
        cx: &mut Context<'_, E>,
    ) {
        if let Some(session_id) = agent.active_session_id() {
            cx.emit(crate::StudioEvent::UndoVerifiedMutation {
                session_id,
                run_id,
                task_id,
                target_wal_seq,
            });
        }
    }
}

impl Default for VerifySummaryRefreshSlot {
    fn default() -> Self {
        Self::new()
    }
}

fn map_undo_targets(
    targets: Vec<flowy_agent::VerifiedUndoTarget>,
) -> Vec<UndoTargetSummary> {
    targets
        .into_iter()
        .map(|target| {
            UndoTargetSummary::new(
                target.task_id,
                &target.path.to_string_lossy(),
                target.target_wal_seq,
            )
        })
        .collect()
}

/// Projects both the active session's latest live freshness-checked
/// verification summary and active WAL rollback anchors (`mutation_wal`
/// `Committed`, including non-Office `.md`/`.txt`/code files) in a single pass
/// from [`flowy_agent::AgentHandle`].
#[must_use]
pub fn project_session_verify_summary_and_undo_targets(
    agent: &flowy_agent::AgentHandle,
    session_id: Option<&str>,
) -> (Option<VerifySummaryProjection>, Vec<UndoTargetSummary>) {
    let Some(sid) = session_id else {
        return (None, Vec::new());
    };
    let (ctx, undo_targets) = agent.latest_verify_summary_and_undo_targets(sid);
    let summary = ctx.map(|summary_ctx| {
        let report_undo_targets = map_undo_targets(summary_ctx.undo_targets);
        VerifySummaryProjection::from_report_record(
            &summary_ctx.report,
            &summary_ctx.artifact_path.to_string_lossy(),
            report_undo_targets,
        )
    });
    (summary, map_undo_targets(undo_targets))
}

/// User-side callback invoked when clicking "Undo" on [`VerifySummaryBanner`].
///
/// Arguments are `(run_id, task_id, target_wal_seq, window, cx)`. Strictly a
/// human UI affordance — never exposed as a model-callable tool.
pub type VerifyUndoCallback =
    Rc<dyn Fn(&str, &str, u64, &mut Window, &mut App) + 'static>;

/// Pure `RenderOnce` banner presenting a [`VerifySummaryProjection`].
#[derive(IntoElement)]
#[must_use]
pub struct VerifySummaryBanner {
    projection: VerifySummaryProjection,
    i18n: I18n,
    undo_in_flight: bool,
    on_undo: Option<VerifyUndoCallback>,
    theme_override: Option<theme::ResolvedTheme>,
}

impl VerifySummaryBanner {
    pub const fn new(projection: VerifySummaryProjection, i18n: I18n) -> Self {
        Self {
            projection,
            i18n,
            undo_in_flight: false,
            on_undo: None,
            theme_override: None,
        }
    }

    pub const fn undo_in_flight(mut self, in_flight: bool) -> Self {
        self.undo_in_flight = in_flight;
        self
    }

    pub fn on_undo(mut self, handler: VerifyUndoCallback) -> Self {
        self.on_undo = Some(handler);
        self
    }

    pub const fn theme(mut self, theme: theme::ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl std::fmt::Debug for VerifySummaryBanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifySummaryBanner")
            .field("projection", &self.projection)
            .field("undo_in_flight", &self.undo_in_flight)
            .field("has_on_undo", &self.on_undo.is_some())
            .finish_non_exhaustive()
    }
}

impl RenderOnce for VerifySummaryBanner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let hash = stable_card_hash(&[
            &self.projection.run_id,
            &self.projection.task_id,
            &self.projection.artifact_sha256_short,
        ]);

        let passed = self.projection.passed_count();
        let failed = self.projection.failed_count();
        let unknown = self.projection.unknown_count();
        let skipped = self.projection.skipped_count();
        let total = self.projection.total_count();
        let is_stale = self.projection.is_stale();
        let fully_passed = self.projection.is_fully_passed();

        let denom_text = self.i18n.tf(
            "verify.summary.denominator",
            &[
                ("passed", &passed.to_string()),
                ("total", &total.to_string()),
            ],
        );
        let denom_tone = if is_stale || failed > 0 {
            theme::PillTone::Danger
        } else if !fully_passed {
            theme::PillTone::Warning
        } else {
            theme::PillTone::Success
        };
        let title = self.i18n.t("verify.summary.title");
        let denom_status_label = format!("{title} \u{00b7} {denom_text}");
        let denom_pill = div()
            .id(("verify-summary-status", hash))
            .role(gpui::Role::Status)
            .aria_label(denom_status_label)
            .child(
                theme::StatusPill::new(denom_text)
                    .tone(denom_tone)
                    .compact()
                    .debug_selector("verify-summary-denominator")
                    .theme(theme),
            )
            .test_support();
        let subtitle = if self.projection.artifact_sha256_short.is_empty() {
            self.projection.artifact_name.clone()
        } else {
            format!(
                "{} \u{00b7} {}",
                self.projection.artifact_name,
                self.i18n.tf(
                    "verify.card.hash",
                    &[("hash", &self.projection.artifact_sha256_short)],
                )
            )
        };

        let mut card = theme::PanelCard::new(SharedString::from(title))
            .id(("verify-summary-banner", hash))
            .debug_selector("chat-verify-summary-banner")
            .subtitle(SharedString::from(subtitle))
            .trailing(denom_pill)
            .theme(theme)
            .w_full();

        if failed > 0 || unknown > 0 || skipped > 0 {
            let mut pills = h_flex().w_full().flex_wrap().gap(theme.space(6.));
            if failed > 0 {
                pills = pills.child(
                    theme::StatusPill::new(self.i18n.tf(
                        "verify.summary.failed_count",
                        &[("count", &failed.to_string())],
                    ))
                    .danger()
                    .compact()
                    .debug_selector("verify-pill-failed")
                    .theme(theme),
                );
            }
            if unknown > 0 {
                pills = pills.child(
                    theme::StatusPill::new(self.i18n.tf(
                        "verify.summary.unknown_count",
                        &[("count", &unknown.to_string())],
                    ))
                    .warning()
                    .compact()
                    .debug_selector("verify-pill-unknown")
                    .theme(theme),
                );
            }
            if skipped > 0 {
                pills = pills.child(
                    theme::StatusPill::new(self.i18n.tf(
                        "verify.summary.skipped_count",
                        &[("count", &skipped.to_string())],
                    ))
                    .compact()
                    .debug_selector("verify-pill-skipped")
                    .theme(theme),
                );
            }
            card = card.child(pills);
        }

        if is_stale {
            let stale_title = self.i18n.t("verify.summary.stale_title");
            let stale_body = self.i18n.t("verify.summary.stale_body");
            card = card.child(
                theme::Notice::new(("verify-stale-notice", hash), stale_body)
                    .error()
                    .bordered()
                    .title(stale_title.clone())
                    .aria_label(stale_title)
                    .icon(
                        theme::icons::circle_alert()
                            .size(px(14.))
                            .text_color(theme.danger()),
                    )
                    .debug_selector("verify-summary-stale-notice")
                    .theme(theme),
            );
        }

        if let Some(first_target) = self.projection.undo_targets.first() {
            let undo_disabled = self.undo_in_flight;
            let run_id = self.projection.run_id;
            let task_id = first_target.task_id.clone();
            let target_wal_seq = first_target.target_wal_seq;
            let extra_targets =
                self.projection.undo_targets.len().saturating_sub(1);
            let display_path = if extra_targets > 0 {
                format!("{} (+{extra_targets})", first_target.display_path)
            } else {
                first_target.display_path.clone()
            };
            let on_undo = self.on_undo;

            let undo_btn = theme::Button::new(
                ("verify-summary-undo-btn", hash),
                self.i18n.t("verify.summary.undo"),
            )
            .variant(theme::ControlVariant::Secondary)
            .size(theme::ControlSize::Small)
            .disabled(undo_disabled)
            .loading(undo_disabled)
            .on_click(move |_, window, cx| {
                if undo_disabled {
                    return;
                }
                if let Some(cb) = &on_undo {
                    cb(&run_id, &task_id, target_wal_seq, window, cx);
                }
            });

            card = card.child(theme::h_divider()).child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(theme.space(8.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(theme.space(6.))
                            .child(
                                theme::icons::file_text()
                                    .size(px(12.))
                                    .text_color(theme.muted()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(theme.caption_size())
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(
                                        display_path,
                                    )),
                            ),
                    )
                    .child(crate::library::test_control(
                        "verify-summary-undo",
                        undo_btn,
                    )),
            );
        }

        card
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use flowy_i18n::{I18n, Locale};
    use flowy_studio_ports::{
        UndoTargetSummary, VerifyCheckState, VerifyCheckSummary,
        VerifyReportFreshness, VerifySummaryProjection,
    };
    use flowy_ui::{GlobalTheme, ThemeMode, ThemeOptions, UiContext};
    use gpui::{
        Context, Render, TestAppContext, Window, accesskit, div, prelude::*, px,
    };
    use gpui_kit::test::TestQueryExt as _;

    use super::{
        VerifySummaryBanner, project_session_verify_summary_and_undo_targets,
    };
    use crate::feed::{ArtifactAction, ChatFeed};

    fn check(name: &str, state: VerifyCheckState) -> VerifyCheckSummary {
        VerifyCheckSummary {
            check_name: name.to_owned(),
            phase: "L2".to_owned(),
            state,
            code: None,
            detail: None,
        }
    }

    #[gpui::test]
    fn verify_summary_banner_renders_four_states_stale_alert_and_undo_callback(
        cx: &mut TestAppContext,
    ) {
        let undo_calls: Arc<Mutex<Vec<(String, String, u64)>>> =
            Arc::new(Mutex::new(Vec::new()));

        struct BannerHost {
            projection: VerifySummaryProjection,
            i18n: I18n,
            undo_in_flight: bool,
            undo_calls: Arc<Mutex<Vec<(String, String, u64)>>>,
        }

        impl Render for BannerHost {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let log = Arc::clone(&self.undo_calls);
                div().w(px(640.)).p_4().child(
                    VerifySummaryBanner::new(
                        self.projection.clone(),
                        self.i18n.clone(),
                    )
                    .undo_in_flight(self.undo_in_flight)
                    .on_undo(Rc::new(
                        move |run_id, task_id, wal_seq, _, _| {
                            log.lock().expect("lock").push((
                                run_id.to_owned(),
                                task_id.to_owned(),
                                wal_seq,
                            ));
                        },
                    )),
                )
            }
        }

        // Light theme + Fresh mixed 4-state transparent denominator
        let mixed = VerifySummaryProjection {
            run_id: "run-7".to_owned(),
            task_id: "task-7".to_owned(),
            artifact_name: "budget.xlsx".to_owned(),
            artifact_path: "/work/budget.xlsx".to_owned(),
            artifact_sha256_short: "a1b2c3d4".to_owned(),
            freshness: VerifyReportFreshness::Fresh,
            stale_reason: None,
            checks: vec![
                check("zip", VerifyCheckState::Passed),
                check("dates", VerifyCheckState::Failed),
                check("vlookup", VerifyCheckState::Unknown),
                check("pivot", VerifyCheckState::Skipped),
            ],
            undo_targets: vec![UndoTargetSummary::new(
                "task-7",
                "/work/budget.xlsx",
                4,
            )],
        };

        let (view, vcx) = cx.add_window_view(|_, cx| {
            let _ui = UiContext::new(ThemeOptions::default(), false, cx);
            BannerHost {
                projection: mixed,
                i18n: I18n::embedded("Flowy"),
                undo_in_flight: false,
                undo_calls: Arc::clone(&undo_calls),
            }
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(vcx.debug_bounds("chat-verify-summary-banner").is_some());
        assert!(vcx.debug_bounds("verify-summary-denominator").is_some());
        assert!(vcx.debug_bounds("verify-pill-failed").is_some());
        assert!(vcx.debug_bounds("verify-pill-unknown").is_some());
        assert!(vcx.debug_bounds("verify-pill-skipped").is_some());
        assert!(
            vcx.debug_bounds("verify-summary-stale-notice").is_none(),
            "fresh report must not display stale alert"
        );

        let undo = vcx
            .debug_bounds("verify-summary-undo")
            .expect("undo button painted");
        vcx.simulate_click(undo.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            undo_calls.lock().expect("lock").as_slice(),
            &[("run-7".to_owned(), "task-7".to_owned(), 4)]
        );

        // Dark theme + Stale invalidation alert + English locale + undo_in_flight blocks clicks
        undo_calls.lock().expect("lock").clear();
        let stale = VerifySummaryProjection {
            run_id: "run-8".to_owned(),
            task_id: "task-8".to_owned(),
            artifact_name: "deck.pptx".to_owned(),
            artifact_path: "/work/deck.pptx".to_owned(),
            artifact_sha256_short: "deadbeef".to_owned(),
            freshness: VerifyReportFreshness::Stale,
            stale_reason: Some("artifact_modified_after_verify".to_owned()),
            checks: vec![check("slides", VerifyCheckState::Passed)],
            undo_targets: vec![UndoTargetSummary::new(
                "task-8",
                "/work/deck.pptx",
                9,
            )],
        };
        let mut en = I18n::embedded("Flowy");
        en.set_locale(Locale::En);
        let expected_stale_title = en.t("verify.summary.stale_title");
        vcx.update(|window, cx| {
            let dark = flowy_ui::ResolvedTheme::resolve(
                ThemeOptions {
                    mode: ThemeMode::Dark,
                    ..ThemeOptions::default()
                },
                true,
            );
            GlobalTheme::set_static(dark, cx);
            view.update(cx, |host, cx| {
                host.projection = stale;
                host.i18n = en.clone();
                host.undo_in_flight = true;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        assert!(vcx.debug_bounds("verify-summary-stale-notice").is_some());
        assert!(vcx.debug_bounds("verify-pill-failed").is_none());
        vcx.update(|window, _| {
            let alert = window
                .find_all_by_label(&expected_stale_title)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("stale alert visible");
            assert_eq!(alert.role(), Some(accesskit::Role::Alert));
        });
        let undo_busy = vcx
            .debug_bounds("verify-summary-undo")
            .expect("busy undo button painted");
        vcx.simulate_click(undo_busy.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(
            undo_calls.lock().expect("lock").is_empty(),
            "in-flight undo button must suppress duplicate clicks"
        );
    }

    #[gpui::test]
    fn chat_feed_renders_verify_summary_banner_and_emits_undo_event(
        cx: &mut TestAppContext,
    ) {
        let emitted: Arc<Mutex<Vec<ArtifactAction>>> =
            Arc::new(Mutex::new(Vec::new()));
        let emitted_sub = Arc::clone(&emitted);
        let (feed, vcx) = cx.add_window_view(|_, cx| {
            let ui = UiContext::new(ThemeOptions::default(), false, cx);
            ChatFeed::new(ui, I18n::embedded("Flowy"), Some("s-1".into()), cx)
        });
        vcx.update(|_, cx| {
            cx.subscribe(&feed, move |_, event: &ArtifactAction, _| {
                emitted_sub.lock().expect("lock").push(event.clone());
            })
            .detach();
            feed.update(cx, |feed, cx| {
                feed.set_verify_summary(
                    Some(VerifySummaryProjection {
                        run_id: "run-feed-1".to_owned(),
                        task_id: "task-feed-1".to_owned(),
                        artifact_name: "report.xlsx".to_owned(),
                        artifact_path: "/work/report.xlsx".to_owned(),
                        artifact_sha256_short: "cafebabe".to_owned(),
                        freshness: VerifyReportFreshness::Stale,
                        stale_reason: Some(
                            "artifact_modified_after_verify".to_owned(),
                        ),
                        checks: vec![
                            check("zip", VerifyCheckState::Passed),
                            check("formula", VerifyCheckState::Unknown),
                        ],
                        undo_targets: vec![UndoTargetSummary::new(
                            "task-feed-1",
                            "/work/report.xlsx",
                            5,
                        )],
                    }),
                    cx,
                );
            });
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(vcx.debug_bounds("chat-verify-summary-banner").is_some());
        assert!(vcx.debug_bounds("verify-summary-stale-notice").is_some());
        let undo = vcx
            .debug_bounds("verify-summary-undo")
            .expect("feed banner undo button rendered");
        vcx.simulate_click(undo.center(), gpui::Modifiers::none());
        vcx.run_until_parked();

        assert!(matches!(
            emitted.lock().expect("lock").as_slice(),
            [ArtifactAction::UndoVerifiedMutation {
                run_id,
                task_id,
                target_wal_seq: 5,
            }] if run_id == "run-feed-1" && task_id == "task-feed-1"
        ));
    }

    #[gpui::test]
    fn chat_feed_clears_verify_summary_when_switching_sessions(
        cx: &mut TestAppContext,
    ) {
        let (feed, vcx) = cx.add_window_view(|_, cx| {
            let ui = UiContext::new(ThemeOptions::default(), false, cx);
            ChatFeed::new(
                ui,
                I18n::embedded("Flowy"),
                Some("session-a".into()),
                cx,
            )
        });
        vcx.update(|_, cx| {
            feed.update(cx, |feed, cx| {
                feed.set_verify_summary(
                    Some(VerifySummaryProjection {
                        run_id: "run-a".to_owned(),
                        task_id: "task-a".to_owned(),
                        artifact_name: "a.xlsx".to_owned(),
                        artifact_path: "/work/a.xlsx".to_owned(),
                        artifact_sha256_short: "11223344".to_owned(),
                        freshness: VerifyReportFreshness::Fresh,
                        stale_reason: None,
                        checks: vec![check("zip", VerifyCheckState::Passed)],
                        undo_targets: vec![
                            UndoTargetSummary::new("task-a", "/work/a.xlsx", 2),
                            UndoTargetSummary::new("task-a", "/work/b.xlsx", 2),
                        ],
                    }),
                    cx,
                );
            });
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            vcx.debug_bounds("chat-verify-summary-banner").is_some(),
            "Session A banner should paint before session switch"
        );

        // Switching to Session B MUST clear Session A's verify_summary banner!
        vcx.update(|window, cx| {
            feed.update(cx, |feed, cx| {
                feed.sync_rows(Some("session-b".into()), Vec::new(), cx);
            });
            window.draw(cx).clear(cx);
        });
        assert!(
            vcx.debug_bounds("chat-verify-summary-banner").is_none(),
            "Session A's Undo banner must never leak onto Session B"
        );
    }

    #[gpui::test]
    fn verify_summary_banner_exposes_localized_status_and_undo_a11y_labels(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::test::TestQueryExt as _;

        for (locale, expected_title, expected_undo) in [
            (Locale::ZhCn, "核验摘要", "撤销修改"),
            (Locale::En, "Verification summary", "Undo changes"),
        ] {
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(locale);
            let expected_denom = i18n.tf(
                "verify.summary.denominator",
                &[("passed", "2"), ("total", "2")],
            );
            let expected_status =
                format!("{expected_title} \u{00b7} {expected_denom}");
            assert!(
                !expected_status.contains("verify."),
                "status label must not leak raw i18n keys: {expected_status}"
            );

            let (feed, vcx) = cx.add_window_view(|_, cx| {
                let ui = UiContext::new(ThemeOptions::default(), false, cx);
                ChatFeed::new(ui, i18n.clone(), Some("session-a11y".into()), cx)
            });
            vcx.update(|_, cx| {
                feed.update(cx, |feed, cx| {
                    feed.set_verify_summary(
                        Some(VerifySummaryProjection {
                            run_id: "run-a11y".to_owned(),
                            task_id: "task-a11y".to_owned(),
                            artifact_name: "deck.pptx".to_owned(),
                            artifact_path: "/work/deck.pptx".to_owned(),
                            artifact_sha256_short: "aabbccdd".to_owned(),
                            freshness: VerifyReportFreshness::Fresh,
                            stale_reason: None,
                            checks: vec![
                                check("slides", VerifyCheckState::Passed),
                                check("anchors", VerifyCheckState::Passed),
                            ],
                            undo_targets: vec![UndoTargetSummary::new(
                                "task-a11y",
                                "/work/deck.pptx",
                                3,
                            )],
                        }),
                        cx,
                    );
                });
            });
            vcx.update(|window, cx| window.draw(cx).clear(cx));

            let (status_hits, undo_hits) = vcx.update(|window, _| {
                (
                    window.find_all_by_label(&expected_status),
                    window.find_all_by_label(expected_undo),
                )
            });
            assert_eq!(
                status_hits.len(),
                1,
                "VerifySummaryBanner must expose localized Role::Status label {expected_status:?}"
            );
            assert_eq!(
                undo_hits.len(),
                1,
                "VerifySummaryBanner must keep Undo button independently accessible as {expected_undo:?}"
            );
        }
    }

    #[test]
    fn project_session_verify_summary_and_undo_targets_handles_none_and_empty_session()
     {
        let root =
            crate::test_support::temp_test_path("verify-summary-single-pass");
        let _ = std::fs::remove_dir_all(&root);
        let agent = flowy_agent::AgentHandle::with_config(
            root.clone(),
            flowy_agent::LlmConfig::default(),
        );
        let (none_summary, none_undo) =
            project_session_verify_summary_and_undo_targets(&agent, None);
        assert!(none_summary.is_none());
        assert_eq!(none_undo, Vec::new());

        let (missing_summary, missing_undo) =
            project_session_verify_summary_and_undo_targets(
                &agent,
                Some("unknown-session"),
            );
        assert!(missing_summary.is_none());
        assert_eq!(missing_undo, Vec::new());

        drop(agent);
        let _ = std::fs::remove_dir_all(&root);
    }
}
