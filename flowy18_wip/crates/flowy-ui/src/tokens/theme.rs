//! Window-scoped, immutable design tokens. A render never changes theme state.
use crate::{Accent, Density};
use gpui::{Context, Pixels, Rgba, px, rgb};
use serde::{Deserialize, Serialize};

pub const DOCK_WIDTH: f32 = 248.0;
pub const DOCK_MIN_WIDTH: f32 = 200.0;
pub const DOCK_MAX_WIDTH: f32 = 360.0;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    Auto,
}
impl ThemeMode {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Light => "look.light",
            Self::Dark => "look.dark",
            Self::Auto => "look.auto",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeOptions {
    pub mode: ThemeMode,
    pub accent: Accent,
    pub density: Density,
    pub font_size: u8,
}
impl Default for ThemeOptions {
    fn default() -> Self {
        Self {
            mode: ThemeMode::Auto,
            accent: Accent::Default,
            density: Density::Compact,
            font_size: 14,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionPolicy {
    #[default]
    Reduced,
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlVariant {
    Primary,
    #[default]
    Secondary,
    Ghost,
    Danger,
}

#[derive(Clone, Copy, Debug)]
pub struct ControlColors {
    pub background: Rgba,
    pub foreground: Rgba,
    pub border: Rgba,
    pub hover: Rgba,
    pub hover_border: Rgba,
}

fn mix_rgb(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    Rgba {
        r: (to.r - from.r).mul_add(amount, from.r),
        g: (to.g - from.g).mul_add(amount, from.g),
        b: (to.b - from.b).mul_add(amount, from.b),
        a: from.a,
    }
}

fn relative_luminance(color: Rgba) -> f32 {
    fn linear(channel: f32) -> f32 {
        let v = channel.clamp(0.0, 1.0);
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }
    0.0722f32.mul_add(
        linear(color.b),
        0.7152f32.mul_add(linear(color.g), 0.2126 * linear(color.r)),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedTheme {
    pub options: ThemeOptions,
    pub dark: bool,
}
impl Default for ResolvedTheme {
    fn default() -> Self {
        Self::resolve(ThemeOptions::default(), false)
    }
}
impl ResolvedTheme {
    pub const fn resolve(options: ThemeOptions, system_dark: bool) -> Self {
        let dark = match options.mode {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::Auto => system_dark,
        };
        Self { options, dark }
    }
    /// Fixed-size chart ticks and notification counters with a 12px line box.
    pub const MICRO_LABEL_SIZE: Pixels = px(10.);

    /// Small secondary copy stays legible when the user reduces the base size.
    pub fn caption_size(self) -> Pixels {
        px(f32::from(self.options.font_size.saturating_sub(2).max(12)))
    }
    /// Secondary helper and description copy size (tracks [`Self::caption_size`]).
    pub fn helper_size(self) -> Pixels {
        self.caption_size()
    }
    pub fn body_size(self) -> Pixels {
        px(f32::from(self.options.font_size.max(12)))
    }
    /// Single-line control and input line height (`base + 6px`, `14px -> 20px`).
    pub fn control_line_height(self) -> Pixels {
        self.body_size() + px(6.)
    }
    /// Multiline editor and paragraph line height (`1.5x` [`Self::body_size`]).
    pub fn multiline_line_height(self) -> Pixels {
        self.body_size() * 1.5
    }
    /// Section heading size within pages and modals (`base + 1px`, default `15px`).
    pub fn section_title_size(self) -> Pixels {
        self.body_size() + px(1.)
    }
    /// Unified modal and page H1 heading size (`base + 6px`, default `20px`).
    pub fn page_title_size(self) -> Pixels {
        self.body_size() + px(6.)
    }
    pub fn heading_size(self) -> Pixels {
        self.body_size() * 1.5
    }
    pub fn display_size(self) -> Pixels {
        self.body_size() * 4.
    }
    pub fn canvas(self) -> Rgba {
        rgb(if self.dark { 0x001c_1c1a } else { 0x00fe_fefe })
    }
    pub fn library_ink(self) -> Rgba {
        rgb(if self.dark { 0x00f4_f3ef } else { 0x001a_1a1a })
    }
    pub fn library_line(self) -> Rgba {
        rgb(if self.dark { 0x0035_3532 } else { 0x00e9_e9e8 })
    }
    pub fn library_muted(self) -> Rgba {
        rgb(if self.dark { 0x00ad_ada8 } else { 0x0073_7373 })
    }
    /// Neutral for neutral interactive surfaces only.
    pub fn hover_bg(self) -> Rgba {
        rgb(if self.dark { 0x0034_3434 } else { 0x00f5_f5f5 })
    }
    pub fn selected_bg(self) -> Rgba {
        rgb(if self.dark { 0x0041_4141 } else { 0x00eb_ebeb })
    }
    pub fn selected_ink(self) -> Rgba {
        rgb(if self.dark { 0x00f0_f0f0 } else { 0x0029_2929 })
    }
    pub fn library_selected(self) -> Rgba {
        self.selected_bg()
    }
    /// File-type colors are identity marks, not action states.
    pub fn library_image(self) -> Rgba {
        rgb(0x00ff_ab0f)
    }
    pub fn library_on_file(self) -> Rgba {
        rgb(0x00fa_faf8)
    }
    /// Document badge identity fill (matches light `file_kind_doc`, >= 4.5:1 with `library_on_file`).
    pub fn library_document(self) -> Rgba {
        rgb(0x0025_63eb)
    }
    /// Website badge identity fill (matches light `file_kind_markdown`, >= 4.5:1 with `library_on_file`).
    pub fn library_website(self) -> Rgba {
        rgb(0x000e_7490)
    }
    pub fn library_app(self) -> Rgba {
        rgb(if self.dark { 0x0065_6561 } else { 0x0033_3333 })
    }
    pub fn dock(self) -> Rgba {
        rgb(if self.dark { 0x0024_2422 } else { 0x00f1_f1f1 })
    }
    pub fn dock_selected(self) -> Rgba {
        self.selected_bg()
    }
    pub fn dock_hover(self) -> Rgba {
        self.hover_bg()
    }
    pub fn account_menu_surface(self) -> Rgba {
        rgb(if self.dark { 0x0033_3331 } else { 0x00f7_f7f7 })
    }
    pub fn account_menu_hover(self) -> Rgba {
        self.hover_bg()
    }
    /// Restrained notification unread badge surface (`>= 4.5:1` against [`Self::notification_badge_fg`]).
    pub fn notification_badge_bg(self) -> Rgba {
        rgb(if self.dark { 0x00cc_3d3d } else { 0x00c8_3737 })
    }
    /// Warm-ivory foreground for unread counter badges on [`Self::notification_badge_bg`].
    pub fn notification_badge_fg(self) -> Rgba {
        rgb(0x00fa_faf8)
    }
    pub fn card(self) -> Rgba {
        rgb(if self.dark { 0x002c_2c2a } else { 0x00fc_fcfb })
    }
    pub fn user_bubble(self) -> Rgba {
        rgb(if self.dark { 0x0024_394e } else { 0x00e8_f3fe })
    }
    /// Reading color for conversation text on the canvas and user bubbles.
    pub fn message_ink(self) -> Rgba {
        if self.dark {
            self.ink()
        } else {
            rgb(0x000a_0a0a)
        }
    }
    pub fn ink(self) -> Rgba {
        rgb(if self.dark { 0x00f4_f3ef } else { 0x001c_1c1c })
    }
    pub fn muted(self) -> Rgba {
        rgb(if self.dark { 0x00a8_a49c } else { 0x0052_504b })
    }
    /// Unselected library tabs. Lighter and cooler than `muted`.
    pub fn tab_idle(self) -> Rgba {
        rgb(if self.dark { 0x00a6_a6a2 } else { 0x008e_8e8e })
    }
    /// Selected library tab label.
    pub fn tab_selected(self) -> Rgba {
        self.selected_ink()
    }
    /// Selected library tab fill.
    pub fn tab_selected_bg(self) -> Rgba {
        self.selected_bg()
    }
    /// Search, sort, and unselected view icons.
    pub fn toolbar_icon(self) -> Rgba {
        rgb(if self.dark { 0x00b0_b0ac } else { 0x005c_5c5c })
    }
    /// Hairline around the library search field and toolbar buttons.
    pub fn chrome_line(self) -> Rgba {
        rgb(if self.dark { 0x003a_3a38 } else { 0x00e6_e6e6 })
    }
    /// Track behind the library view switch.
    pub fn chrome_track(self) -> Rgba {
        rgb(if self.dark { 0x002a_2a28 } else { 0x00f3_f3f3 })
    }
    pub fn line(self) -> Rgba {
        rgb(if self.dark { 0x003e_3e3a } else { 0x00e6_e2da })
    }
    pub fn border_strong(self) -> Rgba {
        rgb(if self.dark { 0x0096_938c } else { 0x0085_8178 })
    }
    /// Subtle overflow-only scrollbar thumb tokens derived from `ink()`.
    pub fn scrollbar_thumb(self) -> Rgba {
        self.ink().opacity(if self.dark { 0.24 } else { 0.20 })
    }
    pub fn scrollbar_thumb_hover(self) -> Rgba {
        self.ink().opacity(if self.dark { 0.46 } else { 0.38 })
    }
    pub fn scrollbar_thumb_active(self) -> Rgba {
        self.ink().opacity(if self.dark { 0.64 } else { 0.56 })
    }
    /// Subtle 1px structural divider and light object-card stroke.
    pub fn hairline(self) -> Rgba {
        if self.dark {
            rgb(0x00f4_f3ef).opacity(0.06)
        } else {
            rgb(0x001c_1c1a).opacity(0.07)
        }
    }
    /// Default 1px border for inputs, selects, search boxes, and secondary buttons.
    pub fn control_border(self) -> Rgba {
        if self.dark {
            rgb(0x00f4_f3ef).opacity(0.12)
        } else {
            rgb(0x001c_1c1a).opacity(0.14)
        }
    }
    /// Elevated 1px border when hovering or expanding interactive controls.
    pub fn control_border_hover(self) -> Rgba {
        self.selected_ink().opacity(0.22)
    }
    /// Crisp 1px outer ring separating modal shells and floating surfaces from scrims.
    pub fn modal_border(self) -> Rgba {
        if self.dark {
            rgb(0x00f4_f3ef).opacity(0.14)
        } else {
            rgb(0x001c_1c1a).opacity(0.10)
        }
    }
    pub fn soft(self) -> Rgba {
        rgb(if self.dark { 0x0034_3432 } else { 0x00ef_eee9 })
    }
    /// Subtle surfaces in streamed and completed output.
    pub fn output_soft(self) -> Rgba {
        if self.dark {
            self.soft()
        } else {
            rgb(0x00f2_f2f2)
        }
    }
    pub fn composer(self) -> Rgba {
        rgb(if self.dark { 0x0034_3432 } else { 0x002c_2c2a })
    }
    pub fn on_composer(self) -> Rgba {
        rgb(0x00f4_f3ef)
    }
    pub fn composer_muted(self) -> Rgba {
        rgb(0x00a8_a49c)
    }
    pub fn danger(self) -> Rgba {
        rgb(if self.dark { 0x00f6_7e7e } else { 0x009f_2d2d })
    }
    pub fn on_ink(self) -> Rgba {
        rgb(if self.dark { 0x001c_1c1a } else { 0x00fa_faf8 })
    }
    pub fn accent(self) -> Rgba {
        match self.options.accent {
            Accent::Default => self.ink(),
            other => self.swatch(other),
        }
    }
    pub fn on_accent(self) -> Rgba {
        match self.options.accent {
            Accent::Default => self.on_ink(),
            Accent::Green | Accent::Orange => rgb(0x000a_0a09),
            _ => rgb(0x00fa_faf8),
        }
    }
    pub fn fill(self) -> Rgba {
        match self.options.accent {
            Accent::Default => self.ink(),
            other => self.swatch(other),
        }
    }
    pub fn on_fill(self) -> Rgba {
        match self.options.accent {
            Accent::Default => self.on_ink(),
            Accent::Green | Accent::Orange => rgb(0x000a_0a09),
            _ => rgb(0x00fa_faf8),
        }
    }
    /// High-contrast warm neutral ring for keyboard focus states.
    pub fn focus_ring(self) -> Rgba {
        rgb(if self.dark { 0x00c8_c6be } else { 0x004a_4843 })
    }
    pub fn swatch(self, accent: Accent) -> Rgba {
        match accent {
            Accent::Default => self.muted(),
            Accent::Blue => rgb(0x002e_68f5),
            Accent::Green => rgb(0x001f_8a4c),
            Accent::Orange => rgb(0x00d4_6b08),
            Accent::Red => rgb(0x00c4_3737),
            Accent::Purple => rgb(0x006b_46c1),
        }
    }
    /// Warm-ink foreground used when starter chips highlight on hover.
    pub fn starter_ink(self) -> Rgba {
        self.ink()
    }
    /// Discrete spacing recipe. Arbitrary values are snapped to the nearest defined step.
    pub fn space(self, base: f32) -> Pixels {
        const STEPS: [f32; 9] = [2., 4., 8., 12., 16., 24., 32., 48., 64.];
        let value = STEPS
            .into_iter()
            .min_by(|a, b| (a - base).abs().total_cmp(&(b - base).abs()))
            .unwrap_or(8.);
        let adjustment = match self.options.density {
            Density::Compact => 0.,
            Density::Regular => 2.,
            Density::Comfortable => 4.,
        };
        px(value + if value >= 8. { adjustment } else { 0. })
    }
    pub fn control_height(self, size: ControlSize) -> Pixels {
        let base = match size {
            ControlSize::Small => 28.,
            ControlSize::Medium => 32.,
            ControlSize::Large => 36.,
        };
        let density = match self.options.density {
            Density::Compact => 0.,
            Density::Regular => 4.,
            Density::Comfortable => 8.,
        };
        px(f32::from(self.options.font_size.saturating_sub(14))
            .mul_add(2., base + density))
    }
    /// Horizontal padding for buttons (`10 / 12 / 16px` at `Compact`, scaling with `Density`).
    pub fn control_padding(self, size: ControlSize) -> Pixels {
        let base = match size {
            ControlSize::Small => 10.,
            ControlSize::Medium => 12.,
            ControlSize::Large => 16.,
        };
        let adjustment = match self.options.density {
            Density::Compact => 0.,
            Density::Regular => 2.,
            Density::Comfortable => 4.,
        };
        px(base + adjustment)
    }
    /// Typography size for controls sized by [`ControlSize`] (`Small` tracks
    /// [`Self::helper_size`], while `Medium` and `Large` track [`Self::body_size`]).
    pub fn control_text_size(self, size: ControlSize) -> Pixels {
        match size {
            ControlSize::Small => self.helper_size(),
            ControlSize::Medium | ControlSize::Large => self.body_size(),
        }
    }
    /// Single-line control line height paired with [`Self::control_text_size`]
    /// (`text_size + 6px`: `18px` for `Small`, `20px` for `Medium`/`Large` at `14px`).
    pub fn control_line_height_for(self, size: ControlSize) -> Pixels {
        self.control_text_size(size) + px(6.)
    }
    /// Backdrop scrim behind centered modal shells when no blurred snapshot is
    /// available (headless tests, non-Windows platforms, or after live resize /
    /// theme switches).
    pub fn scrim(self) -> Rgba {
        rgb(0x000a_0a09).opacity(if self.dark { 0.68 } else { 0.30 })
    }
    /// Lighter backdrop veil composited above a live blurred modal snapshot so
    /// the softly blurred workspace remains perceptible behind centered modals.
    pub fn scrim_over_blur(self) -> Rgba {
        rgb(0x000a_0a09).opacity(if self.dark { 0.46 } else { 0.20 })
    }
    /// Corner radius for single-line inputs, selects, buttons, and menu rows (`8px`).
    pub const fn radius_control(self) -> Pixels {
        px(8.)
    }
    /// Corner radius for compact selector tiles and icon bases (`10px`).
    pub const fn radius_tile(self) -> Pixels {
        px(10.)
    }
    /// Corner radius for object cards, embedded form sections, and text areas (`12px`).
    pub const fn radius_card(self) -> Pixels {
        px(12.)
    }
    /// Corner radius for all modal shells and large floating panels (`16px`).
    pub const fn modal_radius(self) -> Pixels {
        px(16.)
    }
    /// Corner radius for the primary chat composer container (`20px`).
    pub const fn radius_composer(self) -> Pixels {
        px(20.)
    }
    /// Full pill corner radius for badges, status pills, and circular triggers (`999px`).
    pub const fn radius_pill(self) -> Pixels {
        px(999.)
    }
    pub fn control_colors(self, variant: ControlVariant) -> ControlColors {
        match variant {
            ControlVariant::Primary => {
                let background = self.fill();
                let hover = if self.options.accent == Accent::Default {
                    background.opacity(0.88)
                } else {
                    // Shift colored preference swatches toward higher contrast on
                    // hover rather than fading toward `card()`, keeping >= 4.5:1.
                    let target = match self.options.accent {
                        Accent::Green | Accent::Orange => rgb(0x00fa_faf8),
                        _ => rgb(0x000a_0a09),
                    };
                    mix_rgb(background, target, 0.12)
                };
                ControlColors {
                    background,
                    foreground: self.on_fill(),
                    border: background,
                    hover,
                    hover_border: hover,
                }
            }
            ControlVariant::Secondary => ControlColors {
                background: self.card().opacity(0.),
                foreground: self.ink(),
                border: self.control_border(),
                hover: self.hover_bg(),
                hover_border: self.control_border_hover(),
            },
            ControlVariant::Ghost => ControlColors {
                background: self.card().opacity(0.),
                foreground: self.ink(),
                border: self.line().opacity(0.),
                hover: self.hover_bg(),
                hover_border: self.line().opacity(0.),
            },
            ControlVariant::Danger => ControlColors {
                background: self.card().opacity(0.),
                foreground: self.danger(),
                border: self.danger().opacity(if self.dark {
                    0.72
                } else {
                    0.62
                }),
                hover: self.danger().opacity(if self.dark {
                    0.10
                } else {
                    0.08
                }),
                hover_border: self.danger(),
            },
        }
    }
    pub fn auth_accent(self) -> Rgba {
        self.fill()
    }
    pub fn auth_on_accent(self) -> Rgba {
        self.on_fill()
    }
    pub fn auth_brand_canvas(self) -> Rgba {
        rgb(if self.dark { 0x0024_2422 } else { 0x00e8_e6e1 })
    }
    /// Warm-ink surface behind the Chief Assistant / Router geometric mark.
    pub fn assistant_badge_bg(self) -> Rgba {
        rgb(if self.dark { 0x0038_3530 } else { 0x0023_211e })
    }
    /// High-contrast warm ivory glyph on top of [`Self::assistant_badge_bg`].
    pub fn assistant_badge_fg(self) -> Rgba {
        rgb(if self.dark { 0x00f4_f1ea } else { 0x00f7_f5f0 })
    }
    /// Restrained neutral-slate indicator tint for live/running states.
    pub fn status_active(self) -> Rgba {
        rgb(if self.dark { 0x00c8_cacf } else { 0x003f_434a })
    }
    /// Soft translucent fill paired with [`Self::status_active`].
    pub fn status_active_bg(self) -> Rgba {
        self.status_active()
            .opacity(if self.dark { 0.16 } else { 0.11 })
    }
    /// Subtle verified-receipt accent tint.
    pub fn status_verified(self) -> Rgba {
        rgb(if self.dark { 0x0034_d399 } else { 0x0015_803d })
    }
    /// Soft translucent fill paired with [`Self::status_verified`].
    pub fn status_verified_bg(self) -> Rgba {
        self.status_verified()
            .opacity(if self.dark { 0.16 } else { 0.11 })
    }
    /// Warm amber tint for attention states and override audit records.
    pub fn status_attention(self) -> Rgba {
        rgb(if self.dark { 0x00fb_bf24 } else { 0x00b4_5309 })
    }
    /// Soft translucent fill paired with [`Self::status_attention`].
    pub fn status_attention_bg(self) -> Rgba {
        self.status_attention()
            .opacity(if self.dark { 0.18 } else { 0.12 })
    }
    /// Soft translucent fill paired with [`Self::danger`].
    pub fn danger_bg(self) -> Rgba {
        self.danger().opacity(if self.dark { 0.18 } else { 0.11 })
    }
    /// Elevated capsule surface for floating pills above the composer.
    pub fn pill_surface(self) -> Rgba {
        rgb(if self.dark { 0x0028_2826 } else { 0x00fc_fcfb })
    }
    /// Identity tint for spreadsheet deliverables (XLSX / CSV).
    pub fn file_kind_sheet(self) -> Rgba {
        rgb(if self.dark { 0x0034_d399 } else { 0x0015_803d })
    }
    /// Identity tint for presentation deliverables (PPTX). Light mode uses
    /// `#b45309` (≥ 5.0:1 against white) to meet WCAG AA contrast.
    pub fn file_kind_slides(self) -> Rgba {
        rgb(if self.dark { 0x00fb_bf24 } else { 0x00b4_5309 })
    }
    /// Identity tint for document deliverables (DOCX).
    pub fn file_kind_doc(self) -> Rgba {
        rgb(if self.dark { 0x0060_a5fa } else { 0x0025_63eb })
    }
    /// Identity tint for PDF deliverables (PDF).
    pub fn file_kind_pdf(self) -> Rgba {
        rgb(if self.dark { 0x00f8_7171 } else { 0x00b9_1c1c })
    }
    /// Identity tint for Markdown deliverables (MD / Markdown).
    pub fn file_kind_markdown(self) -> Rgba {
        rgb(if self.dark { 0x0022_d3ee } else { 0x000e_7490 })
    }
    /// Identity tint for code & web deliverables (HTML / CSS / JS / TS / PY / RS / JSON).
    pub fn file_kind_code(self) -> Rgba {
        rgb(if self.dark { 0x00a7_8bfa } else { 0x006d_28d9 })
    }
    /// Neutral identity tint for other local deliverables.
    pub fn file_kind_other(self) -> Rgba {
        self.muted()
    }
    /// Active paths and glyphs on the conversation task tree.
    pub fn task_branch(self) -> Rgba {
        rgb(if self.dark { 0x0094_a6ff } else { 0x0054_62f5 })
    }
    /// Primary botanical chart series (`Bluebell`) for running Work nodes and trend lines.
    pub fn viz_blue(self) -> Rgba {
        rgb(if self.dark { 0x007e_a2d9 } else { 0x0069_8cc7 })
    }
    /// Readable label ink paired with [`Self::viz_blue`].
    pub fn viz_blue_ink(self) -> Rgba {
        rgb(if self.dark { 0x008f_b0e3 } else { 0x003d_629c })
    }
    /// Soft translucent fill paired with [`Self::viz_blue`].
    pub fn viz_blue_bg(self) -> Rgba {
        self.viz_blue().opacity(if self.dark { 0.13 } else { 0.11 })
    }
    /// Secondary botanical series (`Rain`) for child Work dispatch, packs, and dependency edges.
    pub fn viz_teal(self) -> Rgba {
        rgb(if self.dark { 0x006c_b4ba } else { 0x004e_9ba2 })
    }
    /// Readable label ink paired with [`Self::viz_teal`].
    pub fn viz_teal_ink(self) -> Rgba {
        rgb(if self.dark { 0x0073_bcc2 } else { 0x002c_5b60 })
    }
    /// Soft translucent fill paired with [`Self::viz_teal`].
    pub fn viz_teal_bg(self) -> Rgba {
        self.viz_teal().opacity(if self.dark { 0.13 } else { 0.10 })
    }
    /// Botanical verification series (`Grass`) for verified deliverables, completed Works, and grants.
    pub fn viz_green(self) -> Rgba {
        rgb(if self.dark { 0x0074_b078 } else { 0x005e_9662 })
    }
    /// Readable label ink paired with [`Self::viz_green`].
    pub fn viz_green_ink(self) -> Rgba {
        rgb(if self.dark { 0x007e_c082 } else { 0x0039_603c })
    }
    /// Soft translucent fill paired with [`Self::viz_green`].
    pub fn viz_green_bg(self) -> Rgba {
        self.viz_green()
            .opacity(if self.dark { 0.13 } else { 0.10 })
    }
    /// Tertiary categorical series (`Lavender`) for secondary model tiers and tool definitions.
    pub fn viz_purple(self) -> Rgba {
        rgb(if self.dark { 0x00b8_96cc } else { 0x00a1_7cb9 })
    }
    /// Readable label ink paired with [`Self::viz_purple`].
    pub fn viz_purple_ink(self) -> Rgba {
        rgb(if self.dark { 0x00bd_a0d1 } else { 0x0065_417b })
    }
    /// Botanical warning series (`Acorn`) for pending approvals and `60%-79%` context pressure.
    pub fn viz_warn(self) -> Rgba {
        rgb(if self.dark { 0x00d4_a24c } else { 0x00b8_8022 })
    }
    /// Readable label ink paired with [`Self::viz_warn`].
    pub fn viz_warn_ink(self) -> Rgba {
        rgb(if self.dark { 0x00d8_aa54 } else { 0x007e_5612 })
    }
    /// Soft translucent fill paired with [`Self::viz_warn`].
    pub fn viz_warn_bg(self) -> Rgba {
        self.viz_warn().opacity(if self.dark { 0.13 } else { 0.10 })
    }
    /// Botanical danger series (`Sun`) for failed Work interrupts and `>= 80%` context pressure.
    pub fn viz_danger(self) -> Rgba {
        rgb(if self.dark { 0x00df_7a5e } else { 0x00cf_5e3a })
    }
    /// Readable label ink paired with [`Self::viz_danger`].
    pub fn viz_danger_ink(self) -> Rgba {
        rgb(if self.dark { 0x00e2_846a } else { 0x00a2_3514 })
    }
    /// Soft translucent fill paired with [`Self::viz_danger`].
    pub fn viz_danger_bg(self) -> Rgba {
        self.viz_danger()
            .opacity(if self.dark { 0.13 } else { 0.08 })
    }
    /// Soft warm categorical slice (`Fawn`), e.g. conversation history token breakdown.
    pub fn viz_fawn(self) -> Rgba {
        rgb(if self.dark { 0x00c9_9b93 } else { 0x00b0_7f77 })
    }
    /// Calm neutral fill for normal `< 60%` capacity and context bars.
    pub fn viz_ctx_normal(self) -> Rgba {
        rgb(if self.dark { 0x00a8_a49b } else { 0x0052_5048 })
    }
    /// Ranked neutral luminance ramp (`0..=4`, clamped) for single-metric ordered bars.
    pub fn viz_neutral_ramp(self, rank: usize) -> Rgba {
        const LIGHT: [u32; 5] = [
            0x002f_2e29,
            0x0052_5048,
            0x0074_7167,
            0x0096_9287,
            0x00b8_b4a8,
        ];
        const DARK: [u32; 5] = [
            0x00df_dcd4,
            0x00b9_b5ab,
            0x0095_9187,
            0x0074_7169,
            0x0057_554e,
        ];
        let steps = if self.dark { DARK } else { LIGHT };
        rgb(steps[rank.min(4)])
    }
    fn heatmap_step(self, level: u8, light: [u32; 5], dark_tint: Rgba) -> Rgba {
        const DARK_ALPHAS: [f32; 4] = [0.22, 0.44, 0.68, 1.0];
        let idx = usize::from(level.min(4));
        if self.dark {
            if idx == 0 {
                rgb(0x00f4_f3ef).opacity(0.055)
            } else {
                dark_tint.opacity(DARK_ALPHAS[idx - 1])
            }
        } else {
            rgb(light[idx])
        }
    }
    /// Activity and credit-burn heatmap scale (`0..=4`, clamped).
    pub fn heatmap_blue(self, level: u8) -> Rgba {
        const LIGHT: [u32; 5] = [
            0x00ef_efea,
            0x00db_e5f3,
            0x00b6_cae6,
            0x008c_aad7,
            0x005f_82bc,
        ];
        self.heatmap_step(level, LIGHT, self.viz_blue())
    }
    /// Deliverable verification heatmap scale (`0..=4`, clamped).
    pub fn heatmap_green(self, level: u8) -> Rgba {
        const LIGHT: [u32; 5] = [
            0x00ef_efea,
            0x00dc_ead9,
            0x00b4_d2b2,
            0x0086_b385,
            0x0055_8858,
        ];
        self.heatmap_step(level, LIGHT, self.viz_green())
    }
    /// Select dark ink or warm ivory foreground using WCAG relative luminance (`> 0.179`).
    pub fn readable_on_fill(fill: Rgba) -> Rgba {
        rgb(if relative_luminance(fill) > 0.179 {
            0x001c_1c1c
        } else {
            0x00fa_faf8
        })
    }
    /// Active deterministic motion policy for theme components.
    ///
    /// Precedence: `FLOWY_REDUCED_MOTION` > `FLOWY_E2E_ISOLATED=1` > `Full`.
    pub fn motion_policy(self) -> MotionPolicy {
        super::motion_policy::active_motion_policy()
    }
}

/// Active desktop boot motion policy including cached OS reduced-motion preference.
///
/// Precedence: `FLOWY_REDUCED_MOTION` > `FLOWY_E2E_ISOLATED=1` > OS setting > `Full`.
#[must_use]
pub fn desktop_motion_policy() -> MotionPolicy {
    super::motion_policy::desktop_motion_policy()
}

#[derive(Debug)]
pub struct ThemeState {
    resolved: ResolvedTheme,
}
impl ThemeState {
    pub const fn new(options: ThemeOptions, system_dark: bool) -> Self {
        Self {
            resolved: ResolvedTheme::resolve(options, system_dark),
        }
    }
    pub const fn resolved(&self) -> ResolvedTheme {
        self.resolved
    }
    pub fn update(
        &mut self,
        options: ThemeOptions,
        system_dark: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let next = ResolvedTheme::resolve(options, system_dark);
        if self.resolved != next {
            self.resolved = next;
            cx.notify();
        }
    }
}

#[cfg(test)]
#[path = "theme_tests.rs"]
mod theme_tests;
