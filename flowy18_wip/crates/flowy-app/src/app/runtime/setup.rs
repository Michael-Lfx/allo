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
        let failed = matches!(s.phase, Phase::Failed(_));
        let mut header = v_flex()
            .w_full()
            .items_center()
            .text_center()
            .gap_2()
            .child(div().mb_3().child(flow_mark(
                t,
                s.phase,
                cx.reduce_motion(),
            )))
            .child(
                div()
                    .text_size(t.body_size() * 1.7)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(i18n.t("setup.title")),
            );
        if !failed {
            header = header.child(div().text_color(t.muted()).child(
                if s.core.is_some() {
                    i18n.t("setup.optional")
                } else {
                    i18n.t("setup.subtitle")
                },
            ));
        }
        panel = panel
            .max_w(px(380.))
            .gap_6()
            .child(header)
            .child(setup_status(s, t, i18n, cx.reduce_motion()));
    } else {
        panel = panel
            .mt_4()
            .child(
                div()
                    .text_size(t.section_title_size())
                    .child(i18n.t("env.popover_title")),
            )
            .child(step_rows(entity, t, i18n, cx))
            .child(environment_progress(t, i18n, s.phase));
    }
    let mut buttons = h_flex().justify_center().gap_2();
    if full && s.core.is_some() {
        let weak = entity.downgrade();
        let enter = flowy_ui::Button::new(
            "runtime-background",
            i18n.t("setup.background"),
        )
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |app, cx| {
                app.background = true;
                cx.notify();
            });
        });
        buttons = buttons.child(if matches!(s.phase, Phase::Failed(_)) {
            enter
        } else {
            enter.primary()
        });
    }
    if matches!(s.phase, Phase::Failed(_)) {
        buttons = buttons.child(retry_button(entity, s, i18n));
    }
    if (full && s.core.is_some()) || matches!(s.phase, Phase::Failed(_)) {
        panel = panel.child(buttons);
    }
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

const fn animate_setup(phase: Phase, reduced: bool) -> bool {
    !reduced && !matches!(phase, Phase::Ready | Phase::Failed(_))
}

// Keep both halves aligned on GPUI's shared clock without UIA redraws.
fn flow_mark(
    t: flowy_ui::ResolvedTheme,
    phase: Phase,
    reduced: bool,
) -> AnyElement {
    static RIBBON: std::sync::LazyLock<[String; 2]> =
        std::sync::LazyLock::new(|| [ribbon_half(0), ribbon_half(20)]);
    let mut mark = div().relative().size(px(164.));
    for (svg, color) in RIBBON.iter().zip([t.viz_teal(), t.viz_blue_ink()]) {
        let mut layer = gpui::svg()
            .data(svg.as_bytes())
            .absolute()
            .inset_0()
            .size_full()
            .text_color(color);
        if animate_setup(phase, reduced) {
            layer = layer.with_timed_transformation(
                gpui::TimedTransformation::new(flowy_ui::motion::SETUP_BREATH)
                    .from(
                        gpui::Transformation::scale(gpui::size(0.95, 0.95))
                            .with_alpha(0.82),
                    )
                    .to(gpui::Transformation::default())
                    .with_easing(gpui::Easing::EaseInOut)
                    .alternate()
                    .with_max_fps(30.),
            );
        }
        mark = mark.child(layer);
    }
    mark.into_any_element()
}

fn ribbon_half(start: u16) -> String {
    use std::f32::consts::TAU;
    use std::fmt::Write as _;
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-82 -82 164 164" fill="none" stroke="currentColor" stroke-width="0.95" stroke-opacity="0.68">"#,
    );
    for layer in start..start + 20 {
        let f = f32::from(layer) / 39.;
        let twist = f * 2.4;
        let base_radius = f.mul_add(18., 41.);
        svg.push_str(r#"<path d="M"#);
        for sample in 0_u16..128 {
            let angle = TAU * f32::from(sample) / 128.;
            let (sin, cos) = angle.sin_cos();
            let radius =
                angle.mul_add(3., twist).sin().mul_add(9., base_radius);
            let (offset_y, offset_x) = angle.mul_add(2., -twist).sin_cos();
            let x = offset_x.mul_add(11., radius * cos);
            let y = offset_y.mul_add(9., radius * sin);
            let _ = write!(svg, "{x:.2},{y:.2} ");
        }
        svg.push_str(r#"Z"/>"#);
    }
    svg.push_str("</svg>");
    svg
}

fn setup_status(
    s: &Status,
    t: flowy_ui::ResolvedTheme,
    i18n: &I18n,
    reduced: bool,
) -> AnyElement {
    let label = if !s.workspace_ready {
        i18n.t("setup.workspace")
    } else if s.component == Component::Core {
        i18n.t("setup.core")
    } else {
        i18n.t("setup.office")
    };
    let status = v_flex().w_full().gap_2().min_h(px(68.));
    if let Phase::Download {
        received,
        total,
        bytes_per_second,
    } = s.phase
    {
        let percent = download_percent(received, total);
        let mut details = h_flex()
            .w_full()
            .justify_between()
            .text_color(t.muted())
            .text_size(t.caption_size())
            .child(format!(
                "{} / {} MB",
                megabytes(received),
                megabytes(total)
            ));
        if bytes_per_second > 0 {
            details = details.child(speed_label(bytes_per_second));
        }
        return status
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(label),
                    )
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("{percent}%")),
                    ),
            )
            .child(progress_track(t, percent).w_full())
            .child(details)
            .into_any_element();
    }
    let mut status = status.items_center().text_center();
    if matches!(s.phase, Phase::Failed(_)) {
        return status
            .child(div().child(label))
            .child(environment_progress(t, i18n, s.phase))
            .into_any_element();
    }
    let message = match s.phase {
        Phase::Workspace | Phase::Failed(_) | Phase::Download { .. } => label,
        Phase::Checking => i18n.t("setup.check"),
        Phase::Verifying => i18n.t("skills.verifying"),
        Phase::Installing => i18n.t("ota.installing"),
        Phase::Ready => i18n.t("env.state_ready"),
    };
    if reduced || s.phase == Phase::Ready {
        status = status.child(div().text_color(t.muted()).child(message));
    } else {
        status = status.child(flowy_ui::loading_status(
            "runtime-phase",
            message,
            &t,
        ));
    }
    status.into_any_element()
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
    let active = if !s.workspace_ready {
        0
    } else if s.component == Component::Core {
        1
    } else {
        2
    };
    for (i, label) in [(1, i18n.t("setup.core")), (2, i18n.t("setup.office"))] {
        if i == 2 && s.core.is_none() {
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
        if done && setup.worker.is_none() && s.phase == Phase::Ready {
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
    fn ribbon_breathes_while_waiting_even_without_byte_updates() {
        for phase in [
            Phase::Workspace,
            Phase::Download {
                received: 0,
                total: 10,
                bytes_per_second: 0,
            },
            Phase::Verifying,
            Phase::Installing,
            Phase::Checking,
        ] {
            assert!(animate_setup(phase, false));
            assert!(!animate_setup(phase, true));
        }
        assert!(!animate_setup(Phase::Ready, false));
        assert!(!animate_setup(Phase::Failed(Failure::Download), false));
    }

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
