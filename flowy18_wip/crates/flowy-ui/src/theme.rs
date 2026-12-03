//! Window-scoped, immutable design tokens. A render never changes theme state.
use crate::{Accent, Density};
use gpui::{Context, Pixels, Rgba, px, rgb};
use serde::{Deserialize, Serialize};

pub const DOCK_WIDTH: f32 = 248.0;
pub const DOCK_MIN_WIDTH: f32 = 200.0;
pub const DOCK_MAX_WIDTH: f32 = 360.0;
pub const TITLEBAR_HEIGHT: f32 = 40.0;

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
        rgb(if self.dark { 0x001c_1c1a } else { 0x00f8_f8f7 })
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
    pub fn library_selected(self) -> Rgba {
        rgb(if self.dark { 0x0036_3632 } else { 0x00f0_f0ef })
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
        rgb(if self.dark { 0x0036_3632 } else { 0x00e3_e3e3 })
    }
    pub fn dock_hover(self) -> Rgba {
        rgb(if self.dark { 0x0030_302e } else { 0x00e9_e9e9 })
    }
    pub fn account_menu_surface(self) -> Rgba {
        rgb(if self.dark { 0x0033_3331 } else { 0x00f7_f7f7 })
    }
    pub fn account_menu_hover(self) -> Rgba {
        rgb(if self.dark { 0x003b_3b38 } else { 0x00e9_e9e9 })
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
    pub fn ink(self) -> Rgba {
        rgb(if self.dark { 0x00f4_f3ef } else { 0x001c_1c1c })
    }
    pub fn muted(self) -> Rgba {
        rgb(if self.dark { 0x00a8_a49c } else { 0x006b_6861 })
    }
    /// Unselected library tabs. Lighter and cooler than `muted`.
    pub fn tab_idle(self) -> Rgba {
        rgb(if self.dark { 0x00a6_a6a2 } else { 0x008e_8e8e })
    }
    /// Selected library tab label. Dark gray, lighter than `ink`.
    pub fn tab_selected(self) -> Rgba {
        rgb(if self.dark { 0x00d6_d6d2 } else { 0x0036_3636 })
    }
    /// Selected library tab fill. Cooler than `soft`.
    pub fn tab_selected_bg(self) -> Rgba {
        rgb(if self.dark { 0x0034_3432 } else { 0x00ec_ecea })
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
        if self.dark {
            rgb(0x00f4_f3ef).opacity(0.22)
        } else {
            rgb(0x001c_1c1a).opacity(0.24)
        }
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
                hover: self.ink().opacity(if self.dark { 0.06 } else { 0.05 }),
                hover_border: self.control_border_hover(),
            },
            ControlVariant::Ghost => ControlColors {
                background: self.card().opacity(0.),
                foreground: self.ink(),
                border: self.line().opacity(0.),
                hover: self.ink().opacity(if self.dark { 0.06 } else { 0.05 }),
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
    /// Active motion policy for animations. Respects `FLOWY_REDUCED_MOTION=1`.
    pub fn motion_policy(self) -> MotionPolicy {
        if std::env::var_os("FLOWY_REDUCED_MOTION")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        {
            MotionPolicy::Reduced
        } else {
            MotionPolicy::Full
        }
    }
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
mod tests {
    use super::*;
    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (relative_luminance(a), relative_luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    fn composite_over(fg: Rgba, bg: Rgba) -> Rgba {
        let a = fg.a.clamp(0.0, 1.0);
        let inv = 1.0 - a;
        Rgba {
            r: fg.r.mul_add(a, bg.r * inv),
            g: fg.g.mul_add(a, bg.g * inv),
            b: fg.b.mul_add(a, bg.b * inv),
            a: 1.0,
        }
    }
    #[test]
    fn actual_color_pairs_are_readable_in_all_modes_and_accents() {
        for dark in [false, true] {
            for accent in Accent::ALL {
                let t = ResolvedTheme::resolve(
                    ThemeOptions {
                        accent,
                        ..ThemeOptions::default()
                    },
                    dark,
                );
                for v in [
                    ControlVariant::Primary,
                    ControlVariant::Secondary,
                    ControlVariant::Ghost,
                    ControlVariant::Danger,
                ] {
                    let c = t.control_colors(v);
                    for (surface_name, surface) in
                        [("card", t.card()), ("canvas", t.canvas())]
                    {
                        let resting_bg = composite_over(c.background, surface);
                        assert!(
                            contrast(c.foreground, resting_bg) >= 4.5,
                            "resting {v:?} {accent:?} dark={dark} on {surface_name}"
                        );
                        let hover_bg = composite_over(c.hover, surface);
                        assert!(
                            contrast(c.foreground, hover_bg) >= 4.5,
                            "hover {v:?} {accent:?} dark={dark} on {surface_name}"
                        );
                    }
                }
                assert!(
                    contrast(t.accent(), t.on_accent()) >= 4.5,
                    "accent {accent:?}"
                );
                for bg in [t.card(), t.canvas(), t.dock(), t.soft()] {
                    assert!(contrast(t.muted(), bg) >= 4.5);
                    assert!(contrast(t.status_active(), bg) >= 4.5);
                    assert!(
                        contrast(
                            t.status_active(),
                            composite_over(t.status_active_bg(), bg),
                        ) >= 4.5
                    );
                    assert!(contrast(t.focus_ring(), bg) >= 3.);
                    assert!(contrast(t.border_strong(), bg) >= 3.);
                    assert!(contrast(t.file_kind_pdf(), bg) >= 4.5);
                    assert!(contrast(t.file_kind_markdown(), bg) >= 4.5);
                }
                assert!(contrast(t.composer_muted(), t.composer()) >= 4.5);
                assert!(
                    contrast(
                        t.notification_badge_fg(),
                        t.notification_badge_bg()
                    ) >= 4.5,
                    "notification badge dark={dark} must meet WCAG AA"
                );
            }
        }
    }
    #[test]
    fn primary_and_danger_controls_have_visible_hover_feedback() {
        for dark in [false, true] {
            let theme = ResolvedTheme::resolve(ThemeOptions::default(), dark);
            for variant in [
                ControlVariant::Primary,
                ControlVariant::Secondary,
                ControlVariant::Ghost,
                ControlVariant::Danger,
            ] {
                let colors = theme.control_colors(variant);
                assert_ne!(colors.hover, colors.background);
            }
            for variant in [ControlVariant::Secondary, ControlVariant::Danger] {
                let colors = theme.control_colors(variant);
                assert_ne!(colors.hover_border, colors.border);
            }
        }
    }

    #[test]
    fn primary_and_outline_controls_follow_monochrome_contract_in_both_themes()
    {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                accent: Accent::Default,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                accent: Accent::Default,
                ..ThemeOptions::default()
            },
            false,
        );

        let light_primary = light.control_colors(ControlVariant::Primary);
        assert_eq!(light_primary.background, rgb(0x001c_1c1c));
        assert_eq!(light_primary.foreground, rgb(0x00fa_faf8));
        assert_eq!(light_primary.border, rgb(0x001c_1c1c));
        assert_eq!(light_primary.hover, rgb(0x001c_1c1c).opacity(0.88));
        assert_eq!(light_primary.hover_border, rgb(0x001c_1c1c).opacity(0.88));

        let dark_primary = dark.control_colors(ControlVariant::Primary);
        assert_eq!(dark_primary.background, rgb(0x00f4_f3ef));
        assert_eq!(dark_primary.foreground, rgb(0x001c_1c1a));
        assert_eq!(dark_primary.border, rgb(0x00f4_f3ef));
        assert_eq!(dark_primary.hover, rgb(0x00f4_f3ef).opacity(0.88));
        assert_eq!(dark_primary.hover_border, rgb(0x00f4_f3ef).opacity(0.88));

        for theme in [light, dark] {
            let secondary = theme.control_colors(ControlVariant::Secondary);
            assert!(secondary.background.a.abs() < f32::EPSILON);
            assert_eq!(secondary.foreground, theme.ink());
            assert_eq!(secondary.border, theme.control_border());
            assert_eq!(secondary.hover_border, theme.control_border_hover());

            let danger = theme.control_colors(ControlVariant::Danger);
            assert!(danger.background.a.abs() < f32::EPSILON);
            assert_eq!(danger.foreground, theme.danger());
            assert_eq!(danger.hover_border, theme.danger());

            let ghost = theme.control_colors(ControlVariant::Ghost);
            assert!(ghost.background.a.abs() < f32::EPSILON);
            assert_eq!(ghost.foreground, theme.ink());
            assert!(ghost.border.a.abs() < f32::EPSILON);
            assert!(ghost.hover_border.a.abs() < f32::EPSILON);
        }

        for is_dark in [false, true] {
            for accent in Accent::ALL {
                let theme = ResolvedTheme::resolve(
                    ThemeOptions {
                        accent,
                        ..ThemeOptions::default()
                    },
                    is_dark,
                );
                let primary = theme.control_colors(ControlVariant::Primary);
                assert_eq!(primary.background, theme.fill());
                assert_eq!(primary.foreground, theme.on_fill());
                assert_eq!(primary.border, theme.fill());
                assert!(
                    contrast(primary.foreground, primary.background) >= 4.5,
                    "Primary {accent:?} dark={is_dark} must meet WCAG AA"
                );
            }
            let blue = ResolvedTheme::resolve(
                ThemeOptions {
                    accent: Accent::Blue,
                    ..ThemeOptions::default()
                },
                is_dark,
            );
            assert_eq!(blue.accent(), rgb(0x002e_68f5));
            assert_eq!(blue.fill(), rgb(0x002e_68f5));
            assert_eq!(blue.swatch(Accent::Blue), rgb(0x002e_68f5));

            assert!(
                contrast(blue.library_on_file(), blue.library_document())
                    >= 4.5
            );
            assert!(
                contrast(blue.library_on_file(), blue.library_website()) >= 4.5
            );
        }
    }

    #[test]
    fn control_padding_matches_design_ladder_and_scales_with_density() {
        for (density, expected) in [
            (Density::Compact, [px(10.), px(12.), px(16.)]),
            (Density::Regular, [px(12.), px(14.), px(18.)]),
            (Density::Comfortable, [px(14.), px(16.), px(20.)]),
        ] {
            let theme = ResolvedTheme::resolve(
                ThemeOptions {
                    density,
                    ..ThemeOptions::default()
                },
                false,
            );
            assert_eq!(theme.control_padding(ControlSize::Small), expected[0]);
            assert_eq!(theme.control_padding(ControlSize::Medium), expected[1]);
            assert_eq!(theme.control_padding(ControlSize::Large), expected[2]);
        }
    }

    #[test]
    fn window_snapshots_do_not_share_mutable_state() {
        let light = ThemeState::new(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            true,
        );
        let dark = ThemeState::new(
            ThemeOptions {
                mode: ThemeMode::Dark,
                accent: Accent::Orange,
                ..ThemeOptions::default()
            },
            false,
        );
        assert!(!light.resolved().dark);
        assert!(dark.resolved().dark);
        assert_ne!(light.resolved().ink(), dark.resolved().ink());
    }
    #[test]
    fn auto_and_explicit_modes_resolve_before_render() {
        for system in [false, true] {
            assert_eq!(
                ResolvedTheme::resolve(ThemeOptions::default(), system).dark,
                system
            );
            assert!(
                !ResolvedTheme::resolve(
                    ThemeOptions {
                        mode: ThemeMode::Light,
                        ..ThemeOptions::default()
                    },
                    system
                )
                .dark
            );
            assert!(
                ResolvedTheme::resolve(
                    ThemeOptions {
                        mode: ThemeMode::Dark,
                        ..ThemeOptions::default()
                    },
                    system
                )
                .dark
            );
        }
    }

    #[test]
    fn botanical_viz_ink_tokens_meet_wcag_aa_on_card_and_canvas() {
        for dark in [false, true] {
            let t = ResolvedTheme::resolve(ThemeOptions::default(), dark);
            let ink_pairs = [
                ("viz_blue_ink", t.viz_blue_ink()),
                ("viz_teal_ink", t.viz_teal_ink()),
                ("viz_green_ink", t.viz_green_ink()),
                ("viz_purple_ink", t.viz_purple_ink()),
                ("viz_warn_ink", t.viz_warn_ink()),
                ("viz_danger_ink", t.viz_danger_ink()),
            ];
            for (name, ink) in ink_pairs {
                for (surface_name, surface) in
                    [("card", t.card()), ("canvas", t.canvas())]
                {
                    let ratio = contrast(ink, surface);
                    assert!(
                        ratio >= 4.5,
                        "{name} dark={dark} on {surface_name} contrast={ratio:.2} < 4.5"
                    );
                }
            }
            assert!(contrast(t.viz_ctx_normal(), t.card()) >= 4.5);
            assert!(contrast(t.viz_ctx_normal(), t.canvas()) >= 4.5);
        }

        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );

        assert_eq!(light.viz_blue(), rgb(0x0069_8cc7));
        assert_eq!(dark.viz_blue(), rgb(0x007e_a2d9));
        assert_eq!(light.viz_teal(), rgb(0x004e_9ba2));
        assert_eq!(dark.viz_teal(), rgb(0x006c_b4ba));
        assert_eq!(light.viz_green(), rgb(0x005e_9662));
        assert_eq!(dark.viz_green(), rgb(0x0074_b078));
        assert_eq!(light.viz_purple(), rgb(0x00a1_7cb9));
        assert_eq!(dark.viz_purple(), rgb(0x00b8_96cc));
        assert_eq!(light.viz_warn(), rgb(0x00b8_8022));
        assert_eq!(dark.viz_warn(), rgb(0x00d4_a24c));
        assert_eq!(light.viz_danger(), rgb(0x00cf_5e3a));
        assert_eq!(dark.viz_danger(), rgb(0x00df_7a5e));
        assert_eq!(light.viz_fawn(), rgb(0x00b0_7f77));
        assert_eq!(dark.viz_fawn(), rgb(0x00c9_9b93));

        assert!((light.viz_blue_bg().a - 0.11).abs() < 0.001);
        assert!((dark.viz_blue_bg().a - 0.13).abs() < 0.001);
        assert!((light.viz_teal_bg().a - 0.10).abs() < 0.001);
        assert!((dark.viz_teal_bg().a - 0.13).abs() < 0.001);
        assert!((light.viz_green_bg().a - 0.10).abs() < 0.001);
        assert!((dark.viz_green_bg().a - 0.13).abs() < 0.001);
        assert!((light.viz_warn_bg().a - 0.10).abs() < 0.001);
        assert!((dark.viz_warn_bg().a - 0.13).abs() < 0.001);
        assert!((light.viz_danger_bg().a - 0.08).abs() < 0.001);
        assert!((dark.viz_danger_bg().a - 0.13).abs() < 0.001);
    }

    #[test]
    fn viz_neutral_ramp_and_heatmaps_match_steps_and_clamp_bounds() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );

        let expected_light_ramp = [
            rgb(0x002f_2e29),
            rgb(0x0052_5048),
            rgb(0x0074_7167),
            rgb(0x0096_9287),
            rgb(0x00b8_b4a8),
        ];
        let expected_dark_ramp = [
            rgb(0x00df_dcd4),
            rgb(0x00b9_b5ab),
            rgb(0x0095_9187),
            rgb(0x0074_7169),
            rgb(0x0057_554e),
        ];
        for (rank, expected) in expected_light_ramp.into_iter().enumerate() {
            assert_eq!(light.viz_neutral_ramp(rank), expected);
        }
        for (rank, expected) in expected_dark_ramp.into_iter().enumerate() {
            assert_eq!(dark.viz_neutral_ramp(rank), expected);
        }
        assert_eq!(light.viz_neutral_ramp(5), light.viz_neutral_ramp(4));
        assert_eq!(light.viz_neutral_ramp(99), light.viz_neutral_ramp(4));
        assert_eq!(
            light.viz_neutral_ramp(usize::MAX),
            light.viz_neutral_ramp(4)
        );
        assert_eq!(dark.viz_neutral_ramp(5), dark.viz_neutral_ramp(4));
        assert_eq!(dark.viz_neutral_ramp(99), dark.viz_neutral_ramp(4));
        assert_eq!(dark.viz_neutral_ramp(usize::MAX), dark.viz_neutral_ramp(4));

        let expected_light_blue = [
            rgb(0x00ef_efea),
            rgb(0x00db_e5f3),
            rgb(0x00b6_cae6),
            rgb(0x008c_aad7),
            rgb(0x005f_82bc),
        ];
        let expected_light_green = [
            rgb(0x00ef_efea),
            rgb(0x00dc_ead9),
            rgb(0x00b4_d2b2),
            rgb(0x0086_b385),
            rgb(0x0055_8858),
        ];
        for (level, (blue, green)) in expected_light_blue
            .into_iter()
            .zip(expected_light_green)
            .enumerate()
        {
            let lvl = level as u8;
            assert_eq!(light.heatmap_blue(lvl), blue);
            assert_eq!(light.heatmap_green(lvl), green);
        }
        assert_eq!(light.heatmap_blue(5), light.heatmap_blue(4));
        assert_eq!(light.heatmap_blue(99), light.heatmap_blue(4));
        assert_eq!(light.heatmap_green(5), light.heatmap_green(4));
        assert_eq!(light.heatmap_green(99), light.heatmap_green(4));

        assert_eq!(dark.heatmap_blue(0), rgb(0x00f4_f3ef).opacity(0.055));
        assert_eq!(dark.heatmap_green(0), rgb(0x00f4_f3ef).opacity(0.055));
        for (level, alpha) in [(1_u8, 0.22), (2, 0.44), (3, 0.68), (4, 1.0)] {
            assert_eq!(
                dark.heatmap_blue(level),
                dark.viz_blue().opacity(alpha)
            );
            assert_eq!(
                dark.heatmap_green(level),
                dark.viz_green().opacity(alpha)
            );
        }
        assert_eq!(dark.heatmap_blue(4), dark.viz_blue());
        assert_eq!(dark.heatmap_green(4), dark.viz_green());
        assert_eq!(dark.heatmap_blue(99), dark.heatmap_blue(4));
        assert_eq!(dark.heatmap_blue(u8::MAX), dark.heatmap_blue(4));
        assert_eq!(dark.heatmap_green(99), dark.heatmap_green(4));
        assert_eq!(dark.heatmap_green(u8::MAX), dark.heatmap_green(4));
    }

    #[test]
    fn readable_on_fill_switches_at_wcag_luminance_threshold() {
        let dark_ink = rgb(0x001c_1c1c);
        let warm_ivory = rgb(0x00fa_faf8);
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );

        for light_surface in [
            light.card(),
            light.canvas(),
            light.viz_blue(),
            light.viz_green(),
            rgb(0x00ff_ffff),
            rgb(0x0076_7676),
        ] {
            assert_eq!(
                ResolvedTheme::readable_on_fill(light_surface),
                dark_ink
            );
        }

        for dark_fill in [
            dark.card(),
            dark.canvas(),
            light.ink(),
            light.viz_purple_ink(),
            rgb(0x0000_0000),
            rgb(0x0075_7575),
        ] {
            assert_eq!(ResolvedTheme::readable_on_fill(dark_fill), warm_ivory);
        }

        // Out-of-range channel floats clamp safely without NaN flip.
        assert_eq!(
            ResolvedTheme::readable_on_fill(Rgba {
                r: -0.5,
                g: -0.5,
                b: -0.5,
                a: 1.0,
            }),
            warm_ivory
        );
        assert_eq!(
            ResolvedTheme::readable_on_fill(Rgba {
                r: 1.5,
                g: 1.5,
                b: 1.5,
                a: 1.0,
            }),
            dark_ink
        );
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use gpui::{
        AppContext, Entity, IntoElement, Render, Styled, Subscription,
        TestAppContext, Window, div,
    };
    struct WindowTheme {
        theme: Entity<ThemeState>,
        _subscription: Subscription,
    }
    impl Render for WindowTheme {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            div()
                .size_full()
                .bg(self.theme.read(cx).resolved().canvas())
        }
    }
    #[gpui::test]
    fn changing_one_window_theme_does_not_recolor_another(
        cx: &mut TestAppContext,
    ) {
        let make = |dark: bool, cx: &mut Context<'_, WindowTheme>| {
            let theme =
                cx.new(|_| ThemeState::new(ThemeOptions::default(), dark));
            let subscription = cx.observe(&theme, |_, _, cx| cx.notify());
            WindowTheme {
                theme,
                _subscription: subscription,
            }
        };
        let (first, first_cx) = cx.add_window_view(|_, cx| make(false, cx));
        first_cx.update(|window, cx| window.draw(cx).clear(cx));
        let first_theme =
            first_cx.read_entity(&first, |view, _| view.theme.clone());
        let _ = first_cx;
        let (second, second_cx) = cx.add_window_view(|_, cx| make(true, cx));
        second_cx.update(|window, cx| window.draw(cx).clear(cx));
        second_cx.update(|_, cx| {
            first_theme.update(cx, |theme, cx| {
                theme.update(
                    ThemeOptions {
                        mode: ThemeMode::Dark,
                        accent: Accent::Orange,
                        ..ThemeOptions::default()
                    },
                    false,
                    cx,
                );
            });
            assert_eq!(
                first_theme.read(cx).resolved().options.accent,
                Accent::Orange
            );
        });
        second_cx.read_entity(&second, |view, cx| {
            let theme = view.theme.read(cx).resolved();
            assert!(theme.dark);
            assert_eq!(theme.options.accent, Accent::Default);
        });
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    use gpui::rgb;

    #[test]
    fn library_tabs_match_the_reference() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(light.tab_idle(), rgb(0x008e_8e8e));
        assert_eq!(light.tab_selected(), rgb(0x0036_3636));
        assert_eq!(light.tab_selected_bg(), rgb(0x00ec_ecea));
        assert_eq!(light.toolbar_icon(), rgb(0x005c_5c5c));
        assert_ne!(light.tab_selected(), light.ink());
    }

    #[test]
    fn library_item_hover_matches_the_reference() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(light.library_selected(), rgb(0x00f0_f0ef));

        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(dark.library_selected(), rgb(0x0036_3632));
    }

    #[test]
    fn dock_navigation_surfaces_match_the_reference() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(light.dock(), rgb(0x00f1_f1f1));
        assert_eq!(light.dock_selected(), rgb(0x00e3_e3e3));
        assert_eq!(light.dock_hover(), rgb(0x00e9_e9e9));
        assert_ne!(light.dock_selected(), light.dock_hover());
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_ne!(dark.dock_selected(), dark.dock());
        assert_ne!(dark.dock_hover(), dark.dock());
    }

    #[test]
    fn super_agent_semantic_tokens_adapt_across_light_and_dark() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_ne!(light.assistant_badge_bg(), dark.assistant_badge_bg());
        assert_ne!(light.pill_surface(), dark.pill_surface());
        assert!(
            light.status_active_bg().a > 0.05
                && light.status_active_bg().a < 0.25
        );
        assert!(dark.status_active_bg().a > light.status_active_bg().a);
        assert!(
            light.status_verified_bg().a > 0.05
                && light.status_verified_bg().a < 0.25
        );
        assert!(
            light.status_attention_bg().a > 0.05
                && light.status_attention_bg().a < 0.25
        );
        assert!(light.danger_bg().a > 0.05 && light.danger_bg().a < 0.25);
    }

    #[test]
    fn file_kind_pdf_and_markdown_have_distinct_dual_theme_tokens() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(light.file_kind_pdf(), rgb(0x00b9_1c1c));
        assert_eq!(dark.file_kind_pdf(), rgb(0x00f8_7171));
        assert_ne!(light.file_kind_pdf(), dark.file_kind_pdf());

        assert_eq!(light.file_kind_markdown(), rgb(0x000e_7490));
        assert_eq!(dark.file_kind_markdown(), rgb(0x0022_d3ee));
        assert_ne!(light.file_kind_markdown(), dark.file_kind_markdown());

        for theme in [light, dark] {
            let palette = [
                theme.file_kind_sheet(),
                theme.file_kind_slides(),
                theme.file_kind_doc(),
                theme.file_kind_pdf(),
                theme.file_kind_markdown(),
                theme.file_kind_code(),
            ];
            for (idx, color) in palette.iter().enumerate() {
                for other in palette.iter().skip(idx + 1) {
                    assert_ne!(color, other);
                }
            }
        }
    }

    #[test]
    fn scrollbar_thumb_tokens_adapt_across_themes_and_states() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_ne!(light.scrollbar_thumb(), dark.scrollbar_thumb());
        assert_ne!(light.scrollbar_thumb_hover(), dark.scrollbar_thumb_hover());
        for theme in [light, dark] {
            assert!(theme.scrollbar_thumb().a > 0.1);
            assert!(
                theme.scrollbar_thumb().a < theme.scrollbar_thumb_hover().a
            );
            assert!(
                theme.scrollbar_thumb_hover().a
                    < theme.scrollbar_thumb_active().a
            );
        }
    }

    #[test]
    fn unified_tokens_radii_strokes_type_scale_and_monochrome_palette() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );

        assert_eq!(light.accent(), light.ink());
        assert_eq!(dark.accent(), dark.ink());
        assert_eq!(light.on_accent(), light.on_ink());
        assert_eq!(dark.on_accent(), dark.on_ink());
        assert_eq!(light.auth_accent(), light.fill());
        assert_eq!(dark.auth_accent(), dark.fill());
        assert_eq!(light.auth_on_accent(), light.on_fill());
        assert_eq!(dark.auth_on_accent(), dark.on_fill());
        assert_eq!(light.starter_ink(), light.ink());
        assert_eq!(dark.starter_ink(), dark.ink());
        assert_eq!(light.focus_ring(), rgb(0x004a_4843));
        assert_eq!(dark.focus_ring(), rgb(0x00c8_c6be));
        assert_eq!(light.status_active(), rgb(0x003f_434a));
        assert_eq!(dark.status_active(), rgb(0x00c8_cacf));
        assert_eq!(light.danger(), rgb(0x009f_2d2d));
        assert_eq!(dark.danger(), rgb(0x00f6_7e7e));

        for theme in [light, dark] {
            assert_eq!(theme.radius_control(), px(8.));
            assert_eq!(theme.radius_tile(), px(10.));
            assert_eq!(theme.radius_card(), px(12.));
            assert_eq!(theme.modal_radius(), px(16.));
            assert_eq!(theme.radius_composer(), px(20.));
            assert_eq!(theme.radius_pill(), px(999.));

            assert_eq!(theme.control_height(ControlSize::Small), px(28.));
            assert_eq!(theme.control_height(ControlSize::Medium), px(32.));
            assert_eq!(theme.control_height(ControlSize::Large), px(36.));

            assert_eq!(
                theme.control_text_size(ControlSize::Small),
                theme.helper_size()
            );
            assert_eq!(
                theme.control_text_size(ControlSize::Medium),
                theme.body_size()
            );
            assert_eq!(
                theme.control_text_size(ControlSize::Large),
                theme.body_size()
            );
            assert_eq!(
                theme.control_line_height_for(ControlSize::Small),
                px(18.)
            );
            assert_eq!(
                theme.control_line_height_for(ControlSize::Medium),
                px(20.)
            );
            assert_eq!(
                theme.control_line_height_for(ControlSize::Large),
                px(20.)
            );

            assert_eq!(theme.control_line_height(), px(20.));
            assert_eq!(theme.multiline_line_height(), px(21.));
            assert_eq!(theme.page_title_size(), px(20.));
            assert_eq!(theme.section_title_size(), px(15.));
            assert_eq!(theme.helper_size(), px(12.));

            assert!(theme.hairline().a < theme.control_border().a);
            assert!(theme.control_border().a < theme.control_border_hover().a);
            assert!(theme.modal_border().a >= 0.09);

            // Softened neutrals: avoid pure #000000 / #ffffff on core UI surfaces/text.
            let pure_black = rgb(0x0000_0000);
            let pure_white = rgb(0x00ff_ffff);
            for color in [
                theme.card(),
                theme.canvas(),
                theme.ink(),
                theme.on_ink(),
                theme.on_accent(),
                theme.on_fill(),
                theme.pill_surface(),
            ] {
                assert_ne!(color, pure_black);
                assert_ne!(color, pure_white);
            }
        }

        assert!((dark.scrim().a - 0.68).abs() < 0.001);
        assert!((light.scrim().a - 0.30).abs() < 0.001);
        assert!((dark.scrim_over_blur().a - 0.46).abs() < 0.001);
        assert!((light.scrim_over_blur().a - 0.20).abs() < 0.001);
        assert_ne!(dark.scrim_over_blur().opacity(1.0), rgb(0x0000_0000));
    }
}
