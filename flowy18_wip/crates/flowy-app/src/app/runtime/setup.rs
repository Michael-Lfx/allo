//! The app owns this worker even when the startup view has been dismissed.
use super::background_worker::{push_stream_note, spawn_stream};
use crate::i18n::I18n;
use flowy_runtime::{Component, Environment, Failure, Phase, Status};
use flowy_ui::prelude::*;
use gpui::{AnyElement, Context, Task, div, prelude::*, px};
use std::path::Path;

pub(in crate::app) struct Setup {
    pub(in crate::app) service: Environment,
    status: Status,
    worker: Option<Task<()>>,
    background: bool,
}

impl Setup {
    pub(in crate::app) fn new(root: &Path) -> Option<Self> {
        (cfg!(all(
            target_os = "windows",
            target_arch = "x86_64",
            not(test)
        )) && (!flowy_shell::is_isolated_e2e()
            || std::env::var("FLOWY_E2E_PREPARE_RUNTIME").as_deref()
                == Ok("1")))
        .then(|| Self {
            service: Environment::new(root),
            status: Status::default(),
            worker: None,
            background: false,
        })
    }
    pub(in crate::app) fn blocking(&self) -> bool {
        self.status.core.is_none()
            || (!self.background && self.status.phase != Phase::Ready)
    }
    fn update(&mut self, next: Status) {
        // The first notice is already stage two when the core survived a restart.
        if (self.status.phase == Phase::Workspace && next.core.is_some())
            || next.phase == Phase::Ready
        {
            self.background = true;
        }
        self.status = next;
    }
}

impl Setup {
    pub(in crate::app) fn start_environment(
        &mut self,
        repair: Option<Component>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.worker.is_some() {
            return;
        }
        let service = self.service.clone();
        let worker = spawn_stream(
            self,
            cx,
            "flowy-setup",
            move |queue| {
                service.prepare(repair, |s| push_stream_note(&queue, Some(s)));
            },
            |error| {
                tracing::warn!(%error, "runtime worker stopped");
                None
            },
            |setup, batch, cx| {
                for note in batch {
                    if let Some(s) = note {
                        setup.update(s);
                    } else {
                        setup.status.phase =
                            Phase::Failed(Failure::Installation);
                    }
                }
                let done = matches!(
                    setup.status.phase,
                    Phase::Ready | Phase::Failed(_)
                );
                if done {
                    setup.worker = None;
                }
                cx.notify();
                done
            },
        );
        self.worker = worker;
        cx.notify();
    }
}
pub(in crate::app) fn view(
    entity: &gpui::Entity<Setup>,
    t: flowy_ui::ResolvedTheme,
    i18n: &I18n,
    full: bool,
    cx: &gpui::App,
) -> AnyElement {
    let setup = entity.read(cx);
    let s = &setup.status;
    let mut panel = v_flex()
        .w_full()
        .gap_3()
        .text_color(t.ink())
        .text_size(t.body_size());
    if full {
        panel = panel.max_w(px(420.)).child(
            v_flex()
                .items_center()
                .gap_2()
                .mb_4()
                .child(
                    div()
                        .text_size(t.heading_size())
                        .child(crate::brand::product()),
                )
                .child(
                    div()
                        .text_size(t.section_title_size())
                        .child(i18n.t("setup.title")),
                )
                .child(
                    div().text_color(t.muted()).child(i18n.t("setup.subtitle")),
                ),
        );
    } else {
        panel = panel.mt_4().child(
            div()
                .text_size(t.section_title_size())
                .child(i18n.t("env.popover_title")),
        );
    }
    panel = panel.child(step_rows(entity, t, i18n, full, cx));
    panel = panel.child(environment_progress(t, i18n, s.phase));
    let mut buttons = h_flex().justify_center().gap_2();
    if full && s.core.is_some() {
        let weak = entity.downgrade();
        buttons = buttons.child(
            flowy_ui::Button::new(
                "runtime-background",
                i18n.t("setup.background"),
            )
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |app, cx| {
                    app.background = true;
                    cx.notify();
                });
            }),
        );
    }
    if matches!(s.phase, Phase::Failed(_)) {
        buttons = buttons.child(retry_button(entity, s, i18n));
    }
    panel = panel.child(buttons);
    if full {
        v_flex()
            .size_full()
            .flex_1()
            .justify_center()
            .items_center()
            .p_4()
            .child(panel)
            .into_any_element()
    } else {
        panel.into_any_element()
    }
}

fn retry_button(
    entity: &gpui::Entity<Setup>,
    s: &Status,
    i18n: &I18n,
) -> AnyElement {
    let weak = entity.downgrade();
    let retry = s.workspace_ready.then_some(s.component);
    flowy_ui::Button::new("runtime-retry", i18n.t("library.retry"))
        .primary()
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |app, cx| app.start_environment(retry, cx));
        })
        .into_any_element()
}

pub(in crate::app) fn background_progress(
    entity: &gpui::Entity<Setup>,
    t: flowy_ui::ResolvedTheme,
    i18n: &I18n,
    cx: &gpui::App,
) -> Option<AnyElement> {
    let setup = entity.read(cx);
    let status = &setup.status;
    if setup.blocking() || status.phase == Phase::Ready {
        return None;
    }
    let mut row = h_flex()
        .w_full()
        .px_4()
        .py_2()
        .items_center()
        .gap_3()
        .text_size(t.caption_size())
        .text_color(t.ink())
        .child(i18n.t("setup.office"))
        .child(div().flex_1().min_w_0().child(environment_progress(
            t,
            i18n,
            status.phase,
        )));
    if matches!(status.phase, Phase::Failed(_)) {
        row = row.child(retry_button(entity, status, i18n));
    }
    Some(row.into_any_element())
}

fn step_rows(
    entity: &gpui::Entity<Setup>,
    t: flowy_ui::ResolvedTheme,
    i18n: &I18n,
    full: bool,
    cx: &gpui::App,
) -> AnyElement {
    let setup = entity.read(cx);
    let s = &setup.status;
    let mut rows = v_flex().w_full().gap_3();
    let active = if !s.workspace_ready {
        0
    } else if s.component == Component::Core {
        1
    } else {
        2
    };
    let labels = [
        i18n.t("setup.workspace"),
        i18n.t("setup.core"),
        i18n.t("setup.office"),
    ];
    for (i, label) in labels.into_iter().enumerate() {
        if (i == 2 && s.core.is_none()) || (i == 0 && !full) {
            continue;
        }
        let done = s.phase == Phase::Ready || i < active;
        let failed = i == active && matches!(s.phase, Phase::Failed(_));
        let current = i == active && !done && !failed;
        let marker = if done {
            "✓"
        } else if failed {
            "!"
        } else if current {
            "●"
        } else {
            "○"
        };
        let mut row = h_flex().gap_2().items_center().w_full();
        if current && !cx.reduce_motion() {
            row = row.child(flowy_ui::loading_status(
                "runtime-active",
                label,
                &t,
            ));
        } else {
            row = row
                .child(
                    div()
                        .text_color(if failed {
                            t.danger()
                        } else if done {
                            t.accent()
                        } else {
                            t.muted()
                        })
                        .child(marker),
                )
                .child(label);
        }
        if !full && done && setup.worker.is_none() && s.phase == Phase::Ready {
            let weak = entity.downgrade();
            let (id, part) = if i == 1 {
                ("repair-core", Component::Core)
            } else {
                ("repair-office", Component::Office)
            };
            row = row.child(div().flex_1()).child(
                flowy_ui::Button::new(id, i18n.t("setup.repair"))
                    .size(flowy_ui::ControlSize::Small)
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.start_environment(Some(part), cx);
                        });
                    }),
            );
        }
        rows = rows.child(row);
    }
    rows.into_any_element()
}

fn environment_progress(
    t: flowy_ui::ResolvedTheme,
    i18n: &I18n,
    phase: Phase,
) -> AnyElement {
    let text = match phase {
        Phase::Workspace => return div().into_any_element(),
        Phase::Ready => i18n.t("env.state_ready"),
        Phase::Checking => i18n.t("setup.check"),
        Phase::Verifying => i18n.t("skills.verifying"),
        Phase::Installing => i18n.t("ota.installing"),
        Phase::Failed(error) => match error {
            Failure::Space => i18n.t("setup.space"),
            Failure::Storage => i18n.t("setup.storage"),
            Failure::Integrity => i18n.t("setup.integrity"),
            Failure::Download => i18n.t("ota.err_network"),
            Failure::Busy => i18n.t("setup.busy"),
            Failure::Check | Failure::Installation => i18n.t("setup.failed"),
        },
        Phase::Download {
            received,
            total,
            bytes_per_second,
        } => {
            let percent =
                u8::try_from(received.saturating_mul(100) / total.max(1))
                    .unwrap_or(100)
                    .min(100);
            let tenths = bytes_per_second / 100_000;
            let speed = format!("{}.{} MB/s", tenths / 10, tenths % 10);
            return h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .text_color(t.muted())
                .text_size(t.caption_size())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(6.))
                        .bg(t.line())
                        .rounded_full()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(f32::from(percent) / 100.))
                                .bg(t.accent())
                                .rounded_full(),
                        ),
                )
                .child(
                    div().w(px(44.)).text_right().child(format!("{percent}%")),
                )
                .child(div().w(px(94.)).text_right().child(speed))
                .into_any_element();
        }
    };
    div()
        .text_size(t.caption_size())
        .text_color(if matches!(phase, Phase::Failed(_)) {
            t.danger()
        } else {
            t.muted()
        })
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup {
            service: Environment::new(Path::new("unused")),
            status: Status::default(),
            worker: None,
            background: false,
        }
    }

    #[test]
    fn first_run_gates_core_then_allows_background() {
        let mut state = setup();
        assert!(state.blocking());
        state.update(Status {
            phase: Phase::Failed(Failure::Download),
            ..Status::default()
        });
        assert!(state.blocking());
        state.update(Status {
            workspace_ready: true,
            component: Component::Office,
            core: Some("core".into()),
            phase: Phase::Installing,
            office: None,
        });
        assert!(state.blocking());
        state.background = true;
        assert!(!state.blocking());
        state.status.phase = Phase::Failed(Failure::Download);
        assert!(!state.blocking());
    }

    #[test]
    fn existing_core_resumes_office_without_blocking() {
        let mut state = setup();
        state.update(Status {
            workspace_ready: true,
            component: Component::Office,
            core: Some("core".into()),
            phase: Phase::Verifying,
            office: None,
        });
        assert!(!state.blocking());
    }
}
