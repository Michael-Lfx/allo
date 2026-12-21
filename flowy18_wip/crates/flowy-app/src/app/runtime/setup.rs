//! Local discovery runs alongside login. Only Settings may request a component.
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
    requested: Option<Component>,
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
            requested: None,
        })
    }

    pub(in crate::app) fn start_environment(
        &mut self,
        requested: Option<Component>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.worker.is_some() {
            return;
        }
        self.requested = requested;
        self.status.phase = if requested.is_some() {
            Phase::Checking
        } else {
            Phase::Workspace
        };
        let service = self.service.clone();
        let worker = spawn_stream(
            self,
            cx,
            "flowy-setup",
            move |queue| {
                service
                    .prepare(requested, |s| push_stream_note(&queue, Some(s)));
            },
            |error| {
                tracing::warn!(%error, "runtime worker stopped");
                None
            },
            |setup, batch, cx| {
                for note in batch {
                    if let Some(s) = note {
                        setup.status = s;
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
    cx: &gpui::App,
) -> AnyElement {
    let setup = entity.read(cx);
    let s = &setup.status;
    let mut panel = v_flex()
        .w_full()
        .mt_4()
        .gap_3()
        .text_color(t.ink())
        .text_size(t.body_size())
        .child(
            div()
                .text_size(t.section_title_size())
                .child(i18n.t("env.popover_title")),
        );
    if s.workspace_ready {
        panel = panel.child(step_rows(entity, t, i18n, cx));
    }
    if s.phase != Phase::Ready {
        panel = panel.child(environment_progress(t, i18n, s.phase));
    }
    if !s.workspace_ready && matches!(s.phase, Phase::Failed(_)) {
        let weak = entity.downgrade();
        panel = panel.child(
            flowy_ui::Button::new("runtime-retry", i18n.t("library.retry"))
                .on_click(move |_, _, cx| {
                    let _ = weak
                        .update(cx, |app, cx| app.start_environment(None, cx));
                }),
        );
    }
    panel.into_any_element()
}

fn download_percent(received: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    let scaled = u128::from(received.min(total)) * 100 / u128::from(total);
    u8::try_from(scaled).unwrap_or(100)
}

fn progress_track(t: flowy_ui::ResolvedTheme, percent: u8) -> gpui::Div {
    div().h(px(3.)).bg(t.line()).rounded_full().child(
        div()
            .h_full()
            .w(gpui::relative(f32::from(percent) / 100.))
            .bg(t.viz_blue_ink())
            .rounded_full(),
    )
}

fn megabytes(bytes: u64) -> String {
    let tenths = bytes / 100_000;
    format!("{}.{}", tenths / 10, tenths % 10)
}

fn speed_label(bytes_per_second: u64) -> String {
    if bytes_per_second < 100_000 {
        return format!("{} KB/s", bytes_per_second.div_ceil(1000));
    }
    format!("{} MB/s", megabytes(bytes_per_second))
}

const fn installed(s: &Status, part: Component) -> bool {
    match part {
        Component::Core => s.core.is_some(),
        Component::Office => s.office.is_some(),
    }
}

fn step_rows(
    entity: &gpui::Entity<Setup>,
    t: flowy_ui::ResolvedTheme,
    i18n: &I18n,
    cx: &gpui::App,
) -> AnyElement {
    let setup = entity.read(cx);
    let s = &setup.status;
    let mut rows = v_flex().w_full().gap_3();
    for (part, label, id) in [
        (Component::Core, i18n.t("setup.core"), "repair-core"),
        (Component::Office, i18n.t("setup.office"), "repair-office"),
    ] {
        let selected = setup.requested == Some(part);
        let done = installed(s, part);
        let failed = selected && matches!(s.phase, Phase::Failed(_));
        let current = selected && setup.worker.is_some();
        let marker = if failed {
            "!"
        } else if current {
            "●"
        } else if done {
            "✓"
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
        if setup.worker.is_none() {
            let weak = entity.downgrade();
            let action = if failed {
                i18n.t("library.retry")
            } else if done {
                i18n.t("setup.repair")
            } else {
                i18n.t("skills.install")
            };
            row = row.child(div().flex_1()).child(
                flowy_ui::Button::new(id, action)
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
        Phase::Workspace => i18n.t("setup.workspace"),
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
            let percent = download_percent(received, total);
            let speed = speed_label(bytes_per_second);
            return h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .text_color(t.muted())
                .text_size(t.caption_size())
                .child(progress_track(t, percent).flex_1().min_w_0())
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

    #[test]
    fn download_progress_stays_bounded() {
        assert_eq!(download_percent(0, 0), 0);
        assert_eq!(download_percent(6, 100), 6);
        assert_eq!(download_percent(999, 1000), 99);
        assert_eq!(download_percent(101, 100), 100);
        assert_eq!(download_percent(u64::MAX, u64::MAX), 100);
    }

    #[test]
    fn local_scan_completion_is_not_component_readiness() {
        let mut s = Status {
            workspace_ready: true,
            phase: Phase::Ready,
            ..Status::default()
        };
        assert!(!installed(&s, Component::Core));
        assert!(!installed(&s, Component::Office));
        s.office = Some("office".into());
        assert!(!installed(&s, Component::Core));
        assert!(installed(&s, Component::Office));
        s.core = Some("core".into());
        assert!(installed(&s, Component::Core));
    }
}
