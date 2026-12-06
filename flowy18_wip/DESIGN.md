---
name: Flowy 1.8
description: Restrained, warm-ink monochrome native GPUI desktop workspace with outline-first controls.
colors:
  canvas-light: "#f8f8f7"
  dock-light: "#f1f1f1"
  card-light: "#fcfcfb"
  soft-light: "#efeee9"
  ink-light: "#1c1c1c"
  muted-light: "#6b6861"
  accent-light: "#1c1c1c"
  on-accent-light: "#fafaf8"
  canvas-dark: "#1c1c1a"
  dock-dark: "#242422"
  card-dark: "#2c2c2a"
  soft-dark: "#343432"
  ink-dark: "#f4f3ef"
  muted-dark: "#a8a49c"
  accent-dark: "#f4f3ef"
  on-accent-dark: "#1c1c1a"
  success-light: "#15803d"
  success-dark: "#34d399"
  warning-light: "#b45309"
  warning-dark: "#fbbf24"
  danger-light: "#9f2d2d"
  danger-dark: "#f67e7e"
typography:
  hero:
    fontFamily: "system-ui (SF Pro / Segoe UI / probed Linux sans), locale-scoped OS CJK fallback"
    fontSize: "32px"
    fontWeight: 600
    lineHeight: "40px"
  page-title:
    fontFamily: "system-ui (SF Pro / Segoe UI / probed Linux sans), locale-scoped OS CJK fallback"
    fontSize: "20px"
    fontWeight: 500
    lineHeight: "28px"
  section-title:
    fontFamily: "system-ui (SF Pro / Segoe UI / probed Linux sans), locale-scoped OS CJK fallback"
    fontSize: "15px"
    fontWeight: 500
    lineHeight: "22px"
  body:
    fontFamily: "system-ui (SF Pro / Segoe UI / probed Linux sans), locale-scoped OS CJK fallback"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: "21px"
  control:
    fontFamily: "system-ui (SF Pro / Segoe UI / probed Linux sans), locale-scoped OS CJK fallback"
    fontSize: "14px"
    fontWeight: 500
    lineHeight: "20px"
  helper:
    fontFamily: "system-ui (SF Pro / Segoe UI / probed Linux sans), locale-scoped OS CJK fallback"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: "18px"
rounded:
  control: "8px"
  tile: "10px"
  card: "12px"
  modal: "16px"
  composer: "20px"
  pill: "999px"
spacing:
  xxs: "2px"
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
  xxl: "32px"
  3xl: "48px"
  4xl: "64px"
components:
  button-primary:
    backgroundColor: "{colors.accent-light}"
    textColor: "{colors.on-accent-light}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 12px"
  button-secondary:
    backgroundColor: "transparent"
    textColor: "{colors.ink-light}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 12px"
  button-danger:
    backgroundColor: "transparent"
    textColor: "{colors.danger-light}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 12px"
  button-send:
    backgroundColor: "{colors.accent-light}"
    textColor: "{colors.on-accent-light}"
    rounded: "{rounded.pill}"
    height: "32px"
    width: "32px"
  text-field:
    backgroundColor: "{colors.soft-light}"
    textColor: "{colors.ink-light}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 12px"
  select-field:
    backgroundColor: "{colors.card-light}"
    textColor: "{colors.ink-light}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 12px"
  object-card:
    backgroundColor: "{colors.card-light}"
    textColor: "{colors.ink-light}"
    rounded: "{rounded.card}"
    padding: "12px"
  modal-shell:
    backgroundColor: "{colors.card-light}"
    textColor: "{colors.ink-light}"
    rounded: "{rounded.modal}"
    padding: "24px"
  composer:
    backgroundColor: "{colors.card-dark}"
    textColor: "{colors.ink-dark}"
    rounded: "{rounded.composer}"
    padding: "12px"
---

# Design System: Flowy 1.8 (GPUI Desktop)

> Self-contained single source of truth for `flowy18_wip/` (`gpui-pre =0.3.14` + `gpui-kit =0.11.0` across all 6 UI crates: `flowy-ui`, `flowy-library`, `flowy-composer`, `flowy-board`, `flowy-studio`, and `flowy-app`). This specification is completely detached from the repository root Tauri/React `DESIGN.md`. For `/impeccable`, run with `IMPECCABLE_CONTEXT_DIR=flowy18_wip` so [PRODUCT.md](PRODUCT.md) and this file load together.

## Overview

**Creative North Star: "Quiet Kinetic Workspace"**

Flowy 1.8 is a native local-first desktop workspace where users alternate between scanning dense agent outputs, reviewing delivered artifacts, and issuing focused instructions. At rest, warm-ink neutral surfaces stay calm and effortless to read across both Light and Dark themes. During interaction, controls snap cleanly into focus, modals center reliably with generous breathing room, and short directional motion preserves spatial continuity without delaying work.

**Product Register and Structural Posture**

- **Register**: `product` (task-first desktop utility; earned familiarity and cross-screen consistency over novelty).
- **Color posture**: **Restrained Monochrome & Outline-First** warm-ink neutral ladder (`fill()`/`on_fill()` monochrome inversion reserved for `Primary`, transparent unfilled outline for `Secondary` & `Danger`, zero default cyan/teal AI-template accent).
- **Geometry discipline**: unified 5-tier radius scale (`8 / 10 / 12 / 16 / 20px` plus `999px` pills), unified 3-tier stroke scale (`hairline` / `control_border` / `modal_border`), and pixel-isomorphic `32px`/`36px` form controls.
- **Explicit rejections**: no pure `#000000` or `#ffffff`, no saturated default cyan/blue accents, no gray cards wrapping every setting row, no `.border_l_2()` colored side-stripes, no fake CSS blur comments, no bounce or overshoot curves, and no browser layout assumptions.

## Colors

All UI colors live in [`ResolvedTheme`](crates/flowy-ui/src/tokens/theme.rs), read via [`ActiveTheme`](crates/flowy-ui/src/traits/active_theme.rs) (`cx.theme()`, backed by live `GlobalTheme` registered in `UiContext::new` or `GlobalTheme::set_static` in isolated tests) or an explicit `ResolvedTheme` snapshot override. Calling `rgb()` / `rgba()` directly in any business UI crate (`flowy-library`, `flowy-composer`, `flowy-board`, `flowy-studio`, `flowy-app`, outside the explicitly named `authoredColors` artwork allowlist in [`scripts/check-ui-contracts.mjs`](scripts/check-ui-contracts.mjs)) or calling legacy global `theme::*()` helpers is forbidden.

### Monochrome Restraint and Outline-First Discipline

- **Monochrome `Primary` Fill Inversion**:
  - Under `Accent::Default`, `fill()` / `accent()` resolve to `ink()` (`#1c1c1c` Light / `#f4f3ef` Dark) and `on_fill()` / `on_accent()` resolve to `on_ink()` (`#fafaf8` Light / `#1c1c1a` Dark), giving high-contrast monochrome inversion (`16.31:1` Light, `15.37:1` Dark).
  - `ControlVariant::Primary` resolves to `fill()` + `on_fill()` (hover `fill().opacity(0.88)` under `Accent::Default`, contrast-preserving shift under user swatches), honoring user-picked `Accent::Blue|Green|Orange|Red|Purple` when explicitly selected.
- **Unfilled Outline-First `Secondary` & `Danger`**:
  - `ControlVariant::Secondary` rests transparent (`card().opacity(0.)`) with `1px control_border()` and `ink()` foreground; hovering lifts to translucent `ink` (`5%` Light / `6%` Dark) + `control_border_hover()`, compositing cleanly over `card()`, `canvas()`, `dock()`, and `soft()`.
  - `ControlVariant::Danger` rests transparent (`card().opacity(0.)`) with `danger()` foreground and outline (`62%` Light `#9f2d2d` / `72%` Dark `#f67e7e`), hovering to translucent `danger()` fill (`8%` Light / `10%` Dark) + full `danger()` border (`>= 4.5:1` composited contrast in both resting and hover states).
- **Calm Neutral Focus, Status, and Selection**: Routine sidebar navigation (`dock_selected`, `dock_hover`), list selection (`library_selected`), filter tabs (`tab_selected_bg`), `focus_ring()` (`#4a4843` Light / `#c8c6be` Dark), `starter_ink()` (`ink()`), and `status_active()` (`#3f434a` Light / `#c8cacf` Dark) stay calm and neutral. Semantic status hues remain strictly reserved for `status_verified` (green), `status_attention` (amber), `danger` (red), and `file_kind_*` identity badges.
- **Zero Pure `#000` or `#fff`**: Surfaces, foregrounds, icons, and scrim bases always carry a warm-ink tint so high contrast never flashes harsh pure black or stark pure white.

### Surface, Ink, Status, and Identity Tokens

| Role | Light | Dark | Semantic Usage |
| --- | --- | --- | --- |
| `canvas()` | `#f8f8f7` | `#1c1c1a` | Primary application stage backdrop |
| `dock()` | `#f1f1f1` | `#242422` | Persistent left sidebar and modal left rail |
| `dock_hover()` | `#e9e9e9` | `#30302e` | Neutral hover elevation in sidebar / rail rows |
| `dock_selected()` | `#e3e3e3` | `#363632` | Calm neutral active row in sidebar / rail |
| `card()` | `#fcfcfb` | `#2c2c2a` | Modal shells, popovers, selects, object cards (never `#ffffff`) |
| `soft()` | `#efeee9` | `#343432` | Default input wells, subtle chip surfaces, notices |
| `pill_surface()` | `#fcfcfb` | `#282826` | Floating status capsules above composer |
| `ink()` | `#1c1c1c` | `#f4f3ef` | Primary readable text and primary icons |
| `on_ink()` | `#fafaf8` | `#1c1c1a` | Foreground when placed on `ink()` fill |
| `muted()` | `#6b6861` | `#a8a49c` | Secondary descriptions, helper text, metadata, and input placeholder copy (`>= 4.5:1`) |
| `toolbar_icon()` | `#5c5c5c` | `#b0b0ac` | Unselected toolbar icons and search magnifier |
| `tab_idle()` / `tab_selected()` | `#8e8e8e` / `#363636` | `#a6a6a2` / `#d6d6d2` | Filter tab text steps |
| `tab_selected_bg()` | `#ececea` | `#343432` | Neutral selected filter chip surface |
| `accent()` / `fill()` / `auth_accent()` | `#1c1c1c` (`ink()`) | `#f4f3ef` (`ink()`) | Monochrome `Primary` CTA & auth accent under `Accent::Default` (swatches follow preference) |
| `on_accent()` / `on_fill()` | `#fafaf8` (`on_ink()`) | `#1c1c1a` (`on_ink()`) | Text/icon on `fill()` / `accent()` (never `#ffffff` or `#000000`) |
| `focus_ring()` | `#4a4843` | `#c8c6be` | Restrained high-contrast neutral keyboard focus border (`>= 3.0:1`) |
| `starter_ink()` | `#1c1c1c` (`ink()`) | `#f4f3ef` (`ink()`) | Starter chip hover label & icon color (`muted()` at rest) |
| `status_active()` / `_bg()` | `#3f434a` (`11%`) | `#c8cacf` (`16%`) | Restrained neutral-slate running task indicator & pulse dot (`>= 4.5:1`) |
| `status_verified()` / `_bg()` | `#15803d` (`11%`) | `#34d399` (`16%`) | Verified receipt / completed check |
| `status_attention()` / `_bg()` | `#b45309` (`12%`) | `#fbbf24` (`18%`) | Pending approval, warning, override notice |
| `danger()` / `_bg()` | `#9f2d2d` (`11%`) | `#f67e7e` (`18%`) | Outlined destructive button (`8%/10%` hover fill), error border, alert copy (`>= 4.5:1`) |
| `notification_badge_bg()` / `_fg()` | `#c83737` / `#fafaf8` | `#cc3d3d` / `#fafaf8` | Unread counter badge on compact icon triggers (`>= 4.5:1`, warm ivory foreground) |
| `scrim()` | `#0a0a09` at `0.30` | `#0a0a09` at `0.68` | Solid modal overlay backdrop fallback when no live blurred snapshot is active (never `rgb(0)`) |
| `scrim_over_blur()` | `#0a0a09` at `0.20` | `#0a0a09` at `0.46` | Lighter modal veil composited over a live [`backdrop_blur`](crates/flowy-ui/src/window/backdrop_blur.rs) snapshot |

- **File-Type Identity Marks**: `file_kind_sheet` (`#15803d` / `#34d399`), `file_kind_slides` (`#b45309` / `#fbbf24`), `file_kind_doc` (`#2563eb` / `#60a5fa`), `file_kind_pdf` (`#b91c1c` / `#f87171`), `file_kind_markdown` (`#0e7490` / `#22d3ee`), `file_kind_code` (`#6d28d9` / `#a78bfa`), `file_kind_other` (`muted()`), plus Library badge fills `library_image` (`#ffab0f`), `library_document` (`#2563eb`), `library_website` (`#0e7490`), `library_app` (`#333333` / `#656561`), and `library_on_file` (`#fafaf8`, `>= 4.5:1` on `library_document` and `library_website`). These identify file kinds only and never signify interactive state.
- **Accessibility Contrast Floor**: All body text, captions, and button foreground pairs must satisfy `>= 4.5:1` contrast; focus rings and control outlines must satisfy `>= 3.0:1`. Status must always pair color with text, icon, or badge shape.

### Data Visualization & Botanical Chart Palette

Data-heavy surfaces (Progress Board, sparklines, heatmaps, model/credit rings, orchestration graphs, Gantt timelines, and multi-agent context breakdowns) extend Flowy 1.8's warm-ink monochrome restraint with a Linger-inspired botanical/mineral palette (`500` fills paired with darkened `700` text in Light; desaturated warm-graphite equivalents in Dark). All chart colors MUST resolve through [`ResolvedTheme`](crates/flowy-ui/src/tokens/theme.rs), never hardcoded `rgb()` literals in `flowy-studio` or `flowy-app`.

| Token Role | Light (`500` fill / `700` ink) | Dark (Botanical Dark) | Semantic Visualization Usage |
| --- | --- | --- | --- |
| `viz_blue` (`Bluebell`) | `#698cc7` / `#3d629c` | `#7ea2d9` / `#8fb0e3` | Primary trend series, running Work nodes, primary model/plan slice |
| `viz_teal` (`Rain`) | `#4e9ba2` / `#2c5b60` | `#6cb4ba` / `#73bcc2` | Secondary series (child Work dispatch, pack credits, MCP tools, dependency edges) |
| `viz_green` (`Grass`) | `#5e9662` / `#39603c` | `#74b078` / `#7ec082` | Verified deliverables, completed Works, daily check-in grants |
| `viz_purple` (`Lavender`) | `#a17cb9` / `#65417b` | `#b896cc` / `#bda0d1` | Tertiary categorical slice (secondary model tier, tool definitions) |
| `viz_warn` (`Acorn`) | `#b88022` / `#7e5612` | `#d4a24c` / `#d8aa54` | Pending decision / approval states, `60%-79%` context pressure |
| `viz_danger` (`Sun`) | `#cf5e3a` / `#a23514` | `#df7a5e` / `#e2846a` | Failed Work / error interrupts, `>= 80%` context pressure |
| `viz_fawn` (`Fawn`) | `#b07f77` | `#c99b93` | Soft warm categorical slice (e.g., conversation history tokens) |
| `viz_ctx_normal` | `#525048` | `#a8a49b` | Calm neutral fill for normal `< 60%` capacity & context bars |
| `viz_neutral_ramp(0..=4)` | `#2f2e29` -> `#525048` -> `#747167` -> `#969287` -> `#b8b4a8` | `#dfdcd4` -> `#b9b5ab` -> `#959187` -> `#747169` -> `#57554e` | Ranked single-metric bar lists (deliverable formats, top skills/MCP) |
| `heatmap_blue(0..=4)` | `#efefea`, `#dbe5f3`, `#b6cae6`, `#8caad7`, `#5f82bc` | `5.5%` ivory, `viz_blue` at `22% / 44% / 68% / 100%` | Activity & credit-burn heatmaps |
| `heatmap_green(0..=4)` | `#efefea`, `#dcead9`, `#b4d2b2`, `#86b385`, `#558858` | `5.5%` ivory, `viz_green` at `22% / 44% / 68% / 100%` | Deliverable verification heatmaps |

- **No Glow Rule**: Charts, dots, and cards never paint colored drop-shadows, glowing dot halos, heavy opaque gradients, or `.border_l_2()` colored side-stripes. Sparkline area washes cap at `13%` opacity in Light (`18%` in Dark); donut ring strokes stay slim (`7.5px-10px`).
- **Tonal Rank vs. Categorical Hue**: Ranked bar lists representing a single metric MUST use `viz_neutral_ramp` (value communicated by length and luminance, never rainbow hues). Distinct multi-category breakdowns and multi-Work blocks draw from the 6-hue botanical subset (`Bluebell / Rain / Grass / Lavender / Acorn / Sun`) with `10%-13%` soft fills and `>= 4.5:1` darkened `700` / Botanical Dark ink (for arbitrary badge fills, switch foreground ink via WCAG relative luminance `> 0.179`).
- **Routine Chrome Stays Ink-First**: Routine counters, account/balance chips, running pills, and selected navigation/agent rows remain calm neutral (`soft()` / `ink()` / `hairline()`), reserving botanical hues strictly for data series and genuine intervention states (`decision`, `error`, `verified`).
- **Zero-Global GPUI Plot Contract**: Interactive GPUI charts (hover crosshairs, snapped data points, floating X/Y tooltips) compose stateless `gpui_kit::base::plot::{scale, shape}` primitives with window-local `window.insert_hitbox` + `on_mouse_event` + `&ResolvedTheme`. Do NOT call `gpui_kit::component::chart::*` or `gpui_kit::base::plot::hover::track_hover`, which read global `Theme::global(cx)` and break window-scoped themes and headless `#[gpui::test]`.

## Typography

### Font Stack and Rendering Constraints

- **Pure OS-Native Sans & Mono Stacks** ([`typeface.rs`](crates/flowy-ui/src/tokens/typeface.rs)): Zero bundled external webfonts. `init_system_fonts(cx)` probes `cx.text_system().all_font_names()` once at startup so every platform resolves a real multi-weight installed family without falling into GPUI's weight-400 fallback stack:
  - **UI Sans (`ui_font()` / `ui_font_for_locale(code)`)**: macOS `.SystemUIFont` (`SF Pro`), Windows `Segoe UI`, Linux probed installed sans (`Inter` → `IBM Plex Sans` → `Noto Sans` → `Ubuntu` → `Cantarell` → `Adwaita Sans` → `DejaVu Sans` → `Liberation Sans`).
  - **Monospace (`mono_font()`)**: macOS `SF Mono` → `Menlo` → `Monaco`, Windows `Cascadia Mono` → `Consolas`, Linux `JetBrains Mono` → `Noto Sans Mono` → `Ubuntu Mono` → `Liberation Mono` → `DejaVu Sans Mono`. Never hardcode `"Menlo"`, `"Consolas"`, `"Segoe UI"`, CSS generics like `"monospace"`, or `Font::default()` outside `flowy-ui/src/tokens/typeface.rs`.
  - **Locale-Scoped CJK Fallback**: Only the 5 CJK locales (`zh-CN`, `zh-TW`, `zh-HK`, `ja`, `ko`) prepend their script-specific native OS family (`PingFang SC/TC/HK` / `Hiragino Sans` / `Apple SD Gothic Neo` on macOS; `Microsoft YaHei UI` / `Microsoft JhengHei UI` / `Yu Gothic UI` / `Malgun Gothic` on Windows; `Noto Sans CJK SC/TC/HK/JP/KR` on Linux). All other 18 locales keep `fallbacks: None` so the OS cascade handles scripts and emoji without cross-script Han hijacking.
  - **Root Attachment & `.font()` Weight Rule**: Attach `ui_font_for_locale(locale.code())` at the window root (`FlowyApp::render`) and on explicit `TextRun` builders (`markdown`, `quick_search`, `conversation_actions`). Because GPUI's `.font(Font)` resets `font_weight` to `NORMAL`, always place `.font_weight(...)` *after* `.font(ui_font())`, and never call `.font(ui_font())` on a child node whose parent owns `.font_weight(...)`.
- **No `letter_spacing`**: `gpui-pre =0.3.14` does not implement `.letter_spacing(...)`. Hierarchy relies solely on size, line-height, weight, and ink contrast.
- **Numeric & Prose Discipline**: Use tabular figures where metrics or counters update inline. Cap prose width near `65-75ch` (`PAGE_MAX_WIDTH = 980px` max primary column with pure-flex `PAGE_INSET = 24px` horizontal inset in `TopBar` / `PageColumn`, avoiding stale `window.viewport_size()`).

### Explicit `TypeScale` (Derived from User Base `theme.body_size()`)

User-adjustable base font size `base = theme.body_size()` defaults to `14px` (configurable `12-16px`). Every role derives linearly via `type_delta()` while clamping `helper` / `caption` at a minimum of `12px` for legibility.

| Role | Default (`base=14`) | Line Height | Weight | Mandatory Usage |
| --- | --- | --- | --- | --- |
| `Hero` (`TitleLevel::Hero`) | `32px` | `40px` (`1.25x`) | `Semibold (600)` | Home hero headline only; never inside modals or cards |
| `page_title` (`page_title_size()` / `TitleLevel::Page`) | `20px` (`base + 6`) | `28px` (`1.40x`) | `Medium (500)` | All modal `Header` slots and settings H1 headings (eliminates cross-tab drift) |
| `section_title` (`section_title_size()` / `TitleLevel::Section`) | `15px` (`base + 1`) | `22px` (`1.45x`) | `Medium (500)` | `SettingSection` titles and panel subheadings |
| `body` / `control` (`body_size()` / `control_text_size`) | `14px` (`Medium`/`Large` `base`) / `12px` (`Small` `helper_size()`) | `20px` (`Medium`/`Large` control) / `18px` (`Small` control) / `21px` multiline (`1.5x`) | `Normal (400)` prose & values / `Medium (500)` titles, buttons, active nav | Inputs, selects, `Medium`/`Large` buttons (`14px`), `Small` 28px toolbar/card buttons & compact triggers (`12px`), setting row titles, navigation rows, chat prose |
| `helper` / `caption` (`helper_size()` / `caption_size()`) | `12px` (`max(base - 2, 12)`) | `18px` (`1.50x`) | `Normal (400)` | `ControlSize::Small` (`28px`) buttons and inline compact triggers, setting descriptions, group labels, shortcut hints, secondary metadata |

- **Explicit Lock Rule**: Every reusable control (`Button`, `TextField`, `TextAreaField`, `SearchField`, `SelectField`, `SettingRow`) must explicitly attach `.font(ui_font())`, `.text_size(...)`, and `.line_height(...)` inside the control itself. Never depend on parent containers for inherited font sizes or line heights. Compact `ControlSize::Small` (`28px`) buttons MUST use `theme.control_text_size(ControlSize::Small)` (`helper_size()`, `12px`) and `theme.control_line_height_for(ControlSize::Small)` (`18px`) so compact toolbar or card controls never overpower surrounding card copy (`Medium`/`Large` keep `body_size()` `14px` / `20px`); inline peer dropdown triggers and segmented controls in the same bar MUST match `control_height(ControlSize::Small)` and `helper_size()`.
- **Stable Two-Row Data-Card Header Rule**: Data cards whose header combines a variable-length entity/agent badge with a usage summary MUST use a fixed two-row column layout (Row 1 `.flex_none()` title + shrinking `.min_w_0()` single-line truncated badge; Row 2 `.w_full().truncate()` summary line) rather than `.flex_wrap()` wrapping between 1 and 2 lines when switching agents.
- **Multiline Line Height Token**: `ResolvedTheme::multiline_line_height(self)` returns `self.body_size() * 1.5` (`21px` at `14px`), shared identically between rendered multiline text and placeholder hints in `TextAreaField`, composer, and automation editors.

### Spacing and Density Ladder

`ResolvedTheme::space(base)` snaps spacing to discrete steps `[2, 4, 8, 12, 16, 24, 32, 48, 64]`, adding a density offset on steps `>= 8` (`Density::Compact: +0`, `Regular: +2`, `Comfortable: +4`):

- `2px`: title-to-helper vertical gap inside `SettingRow`.
- `4px`: compact icon-to-label or badge gaps.
- `8px`: leading icon-to-text gap inside inputs/search/buttons; grid/list tight gaps.
- `12px`: horizontal control inner padding (`TextField`, `SelectField`, `Button`), `ObjectCard` internal padding.
- `16px`: `SettingSection` vertical separation (`py(px(16.))`), modal body block gap.
- `24px`: modal viewport safe inset (`p(px(24.))`), modal header/body/footer horizontal inset (`px(px(24.))`), and pure-flex `PAGE_INSET` horizontal page margin.
- `32px`+: major page vertical rhythm.

## Elevation

Depth in Flowy 1.8 is communicated through warm-ink tonal separation, a strict 5-tier corner radius hierarchy, a 3-tier stroke scale, and layered ambient shadows. Nested decorative card stacks are forbidden.

### 5-Tier Corner Radius Tokens

Business code in UI crates (`flowy-library`, `flowy-composer`, `flowy-board`, `flowy-studio`, `flowy-app`) must use named tokens on `ResolvedTheme` instead of arbitrary pixel radii:

| Token (`ResolvedTheme`) | Value | Sole Applicable Surfaces |
| --- | --- | --- |
| `radius_control()` | `8px` | Single-line `TextField`, `SearchField`, `SelectField`, `Button`, navigation selected rows, `menu_item`, `TopBarTab`, top-bar buttons, credits/workspace/environment chips |
| `radius_tile()` | `10px` | Compact selection tiles (Light/Dark/Auto theme cards), `36x36` icon tiles inside `ObjectCard`, `icon_segment_group` track |
| `radius_card()` | `12px` | `ObjectCard` (skills, connectors, library items, home starter cards), embedded form sections, `TextAreaField` |
| `modal_radius()` | `16px` | Every modal shell (`ModalShell`, `SplitModalShell`, `dialog`) and large floating panel (replaces legacy `20px`) |
| `radius_composer()` / `radius_pill()` | `20px` / `999px` | Main chat Composer outer container (`20px`); strictly circles, avatars, `32x32` send button, `6px` status dots, `Switch` track/thumb, and scrollbar thumbs (`999px`) |

- **Strict `radius_pill()` (`999px`) Whitelist**: Reserve `radius_pill()` (`999px`) strictly for true circular elements (avatars, `32x32` circular send button, `6px` status dots), `Switch` tracks/thumbs, and scrollbar thumbs. Never use `999px` / `.rounded_full()` on top-bar buttons, credits chips, workspace chips, environment chips, tabs, or counter badges—use `radius_control()` (`8px`) for interactive top-bar chips/buttons/tabs and concentric `5-6px` (`px(5.)` via `top_bar_badge`) rounded rectangles for inline counter badges.

### 3-Tier Stroke Tokens and Divider Builders

All borders and separators converge to three semantic tokens in [`crates/flowy-ui/src/tokens/theme.rs`](crates/flowy-ui/src/tokens/theme.rs) plus two shared divider helpers, retiring scattered `line()`, `chrome_line()`, and `quiet_field_border()` ad-hoc splits:

| Token / Helper | Visual Strength | Sole Applicable Surfaces |
| --- | --- | --- |
| `theme.hairline()` | Light `7%` warm ink (`#1c1c1a` alpha) / Dark `6%` warm ivory (`#f4f3ef` alpha) | Horizontal section/row dividers, split-modal left-rail vertical divider, light `ObjectCard` outline |
| `theme.control_border()` / `control_border_hover()` | Light `14%` (hover `24%`) / Dark `12%` (hover `22%`) | `TextField`, `TextAreaField`, `SearchField`, `SelectField`, `Secondary` buttons |
| `theme.modal_border()` | Light `10%` warm ink (`#1c1c1a`) / Dark `14%` warm ivory (`#f4f3ef`) | Crisp `1px` outer outline separating modals, menus, tooltips, and popovers from `scrim()` |
| `flowy_ui::h_divider(theme)` / `v_divider(theme)` | `w_full().h(px(1.))` / `h_full().w(px(1.))` + `bg(theme.hairline())` | Unique horizontal and vertical separator builders; never hand-code `.border_t_1()` dividers |

### Modal Scrim and Backdrop Blur (`backdrop_blur.rs`)

- **Single-Point Mount & Active Presentation**: `gpui-pre =0.3.14` stays completely unpatched (no native element-level `backdrop-filter`). Instead, internal `pub(crate)` module [`crates/flowy-ui/src/window/backdrop_blur.rs`](crates/flowy-ui/src/window/backdrop_blur.rs) provides a self-contained capture, blur, and cache component mounted at one single site inside `animate_modal_layer` ([`crates/flowy-ui/src/components/overlays/modal_shell.rs`](crates/flowy-ui/src/components/overlays/modal_shell.rs)):
  - **Windows Zero-Copy ROI Live Capture**: Guards window visibility (`IsWindowVisible && !IsIconic`) and integer overflow bounds before creating a top-down 32bpp BGRA DIB, captures via `PrintWindow(PW_RENDERFULLCONTENT)` followed by `GdiFlush()`, validates a `4×4` interior grid directly on the DIB client ROI (fail-closed rejection of black/blank frames), downsamples in-place (`u64` accumulation) to half logical resolution (DPI-scaled, min `16px`, opaque alpha), runs a row-major 3-pass separable clamped box blur (radius `2`, `sigma ≈ 2.45` half-res px ≈ `4.9px` logical Gaussian blur preserving recognizable frosted icon/row silhouettes with zero dark border halos), and renders `gpui::img(snapshot)` behind `theme.scrim_over_blur()` (`#0a0a09` at `0.46` Dark / `0.20` Light) fading in with `FAST` (`150ms`).
  - **Zero Popup Ghost, Stacked Modals & Deterministic VRAM Cleanup**: Direct modal opens (`None -> Some` with no active popup) capture synchronously with `0` frame delay; hostile popup-to-modal transitions (e.g. Avatar Menu → Settings) clear open menus, hold Frame N+1 transparent while blocking late popups, and guard Frame N+2 capture with a monotonic generation token + fail-closed `DwmFlush()` check before revealing the modal + ghost-free blur. Secondary stacked modals (`ModalShell::stacked(true)`, such as `SkillUnlock` / `SkillDocs` over `Skill`) skip rendering an opaque snapshot and paint translucent `theme.scrim()` over the lower dialog; inline drawers (`OverlayHost::set_modal_with_options(..., capture_backdrop = false, ...)`, such as `board-inspector-drawer`) skip capture cleanly. Switching modals retains matching snapshots; closing, live window resizing, or live theme toggling immediately releases the GPU atlas texture via `cx.drop_image(img, Some(window))` without replaying scrim animations.
- **Honest Cross-Platform Graceful Degradation**: Non-Windows platforms (`#[cfg(not(target_os = "windows"))]`), headless `TestWindow` runs, hidden/minimized windows, failed `DwmFlush()`/`GdiFlush()`, rejected blank frames, and post-resize or post-theme-flip modals cleanly return `None` and fall back to solid `theme.scrim()` (`#0a0a09` at `0.68` Dark / `0.30` Light) paired with `.border_1().border_color(theme.modal_border())` and layered warm `#0a0a09` elevation shadows (`modal_shadow` / `popover_shadow`). Do not re-introduce dead `scrim_blur()` tokens or comments claiming native GPUI CSS blur.

### Motion Rules (`flowy-ui/src/tokens/motion.rs`)

[`crates/flowy-ui/src/tokens/motion.rs`](crates/flowy-ui/src/tokens/motion.rs) is the single code owner for all durations, easing curves, spring configs, and motion wrappers ([`crates/flowy-studio/src/motion.rs`](crates/flowy-studio/src/motion.rs) only re-exports `flowy_ui::motion::*`).

- **Zero Inline `Duration::from_millis`**: Writing `Duration::from_millis(...)` inline inside UI crates (`flowy-ui`, `flowy-library`, `flowy-composer`, `flowy-board`, `flowy-studio`, `flowy-app`) is forbidden and blocked by static contract checks. Move every UI timing constant (including popover fade and toast auto-dismiss timeouts) into `flowy-ui/src/tokens/motion.rs`.
- **Duration Ladder (Carbon-Aligned)**:

| Token | Duration | Role |
| --- | --- | --- |
| `FAST_FADE` | `90ms` | Tooltip / hover popover subtle opacity reveal |
| `FAST` | `150ms` | High-frequency state swaps (chips, toggles, scrim fade) |
| `COUNTER_ROLL` | `180ms` | Rolling pill counter transitions |
| `AUTO_HEIGHT` | `220ms` | Pre-measured collapsible height reveals |
| `MODERATE` | `240ms` | Medium content swaps, settled card collapse |
| `FLIP` | `280ms` | Sidebar FLIP vertical row glide |
| `SLOW` | `320ms` | Large travel such as deliverables drawer open/close (routine UI stays `<= 400ms`; `800ms` is the full-screen ceiling) |
| `SPIN_ICON` | `900ms` | Continuous GPU rotation for loading spinner (`loader_circle`) |
| `FLOW_EDGE` / `RING_PULSE` / `PULSE` | `1200ms` / `1600ms` / `2400ms` | Conditional active-branch & live-dot cycles only |
| `SEARCH_DEBOUNCE` | `300ms` | Debounce window for remote market / library search inputs |
| `COPY_FEEDBACK` / `DRAWER_COPY_FEEDBACK` | `1200ms` / `1500ms` | Transient checkmark feedback after copying chat or drawer content |
| `ARCHIVE_UNDO_TIMEOUT` | `5s` | Auto-dismiss window for conversation archive undo notices |

- **Curves and Springs (Zero Overshoot for Geometry)**:
  - Allowed curves: `standard()` `(0.2, 0.0, 0.38, 0.9)`, `entrance()` `(0.0, 0.0, 0.38, 0.9)`, `exit()` `(0.2, 0.0, 1.0, 0.9)`, `out_quint()`, `flip_glide()` `(0.22, 1.0, 0.36, 1.0)`, `pulsing_sine()`.
  - Allowed springs:
    - `spring_snappy()` (`420.0, 34.0, 1.0`, light underdamping ~0.83) for compact floating popovers, menus, and icon flips (`rotating_icon` / `rotating_chevron`).
    - `spring_sheet()` (`320.0, 30.0, 1.0`, light underdamping ~0.84) for modal sheets and side drawers.
    - `spring_crit()` (`400.0, 40.0, 1.0`, strict critical damping ratio `1.0`, exact zero overshoot) for geometric bounds, `SegmentedControl` sliding indicators, category progress bars, sliders, and bidirectional `collapsible_reveal` height interpolation.
  - **Removed overshoot**: `damped_pop` (`1.08` overshoot) has been removed from `motion.rs` and replaced by monotonic `out_quint()` / `entrance()` and `spring_crit()`.
- **GPUI 120fps Native Motion Primitives (`flowy-ui/src/tokens/motion.rs` and `components/segmented_tabs.rs`)**:
  - **Persistent-ID `with_spring` interruptible physics**: Bind animations to stable `ElementId`s so mid-flight reversals (collapse while expanding, tab re-selection, chevron flip reversal) preserve instantaneous position and velocity instead of snapping back to start.
  - **Bidirectional `collapsible_reveal`**: Driven by `spring_crit()` with `(measured: Entity<f32>, estimated_height: f32)` so even the very first open (`measured == 0.0`) glides smoothly from `0` without jumping; inner content sits inside `flex_shrink_0` + `measure_height` so intermediate clipping never squashes natural height; settled collapsed state (`!expanded && phase <= 0.005`, or immediately when `!expanded` under `MotionPolicy::Reduced`) unmounts children completely for zero Focus/UIA leaks, while settled open state (`expanded && phase >= 0.995`) releases `.h(...)` and `.overflow_hidden()`.
  - **Sliding-pill `SegmentedControl`**: Uses `PrepaintBounds` on both track and option buttons to store track-relative `(tab.origin.x - track.origin.x, tab.size.width)` inside `window.use_keyed_state` (immune to page scroll and window resize), snaps on frame 0 before initial bounds exist so the pill never flies in from `x = 0`, and animates `(rel_x, width)` via `spring_crit()` and GPU `paint_quad` underneath `interactive()` buttons.
  - **`rotating_icon` / `rotating_chevron`**: Persistent-ID `with_spring(spring_snappy())` + GPU `Transformation::rotate(radians(...))` (never `TimedTransformation`, which is reserved for continuous `spinning()` loaders); snaps directly under `MotionPolicy::Reduced`.
  - **Directional and counter reveals (`view_transition_reveal` / `counter_roll_reveal`)**: `MODERATE` (`240ms`) and `COUNTER_ROLL` (`180ms`) with `out_quint()`, pairing opacity with `ENTER_OFFSET` (`8px`) horizontal or `4px` vertical travel scaled by `travel_scale(policy)` (pure opacity fade with zero spatial travel under `Reduced`).
  - **Zero-reflow GPU `Element::paint` chart morphing**: Interpolate bar heights and arc angles inside `Element::paint` (`paint_quad` / `paint_path`) with a timed `MODERATE` (`240ms`) + `out_quint()` ease (`morph_progress` in [`crates/flowy-board/src/charts/mod.rs`](crates/flowy-board/src/charts/mod.rs)) without triggering Taffy layout reflows; `spring_crit()` is reserved for `SegmentedControl`, `collapsible_reveal`, and category progress bars.
- **Zero-Jitter Multi-Column Law**:
  - Side-by-side multi-column cards MUST never expand inline accordions (expanding one card stretches or desynchronizes sibling columns in the same row). Detailed breakdowns from multi-column cards belong in window-root `ModalShell` or drawers.
  - Inline bidirectional `collapsible_reveal` is reserved for full-width page-floor cards, standalone single-column sections, or drawer/feed interiors where vertical expansion pushes only uniform lower flow.
- **Visibility and Accessibility Rules**:
  - **Dark-canvas visibility**: Opacity fade alone disappears on `#1c1c1a`; pair reveal animations with `ENTER_OFFSET` (`8px`) positional travel.
  - **Reduced motion**: Drive animations via `theme.motion_policy()` and `travel_scale(policy)` (returns `0.0` under `MotionPolicy::Reduced`, controlled by OS or `FLOWY_REDUCED_MOTION`). **Never** hardcode `cx.set_reduce_motion(true)` anywhere.
  - **Leaf-level attachment**: Attach `.with_spring(...)` / `.with_animation(...)` only on leaf content nodes, never wrapping outer layout frames or rounded-clipping containers. Never animate unmeasured layout bounds (`auto_height_reveal` pre-measures height with `PrepaintBounds`).
- **Linger-Aligned Micro-Motion & Ambient Ceiling**:
  - **Cadence parity**: Routine hover, chip, and segmented-control swaps run at `FAST` (`150ms`); collapsible height and column adjustments run at `AUTO_HEIGHT` (`220ms`) / `MODERATE` (`240ms`); list reordering uses `FLIP` (`280ms`) with `flip_glide()`; tooltip and chart crosshair reveals use `FAST_FADE` (`90ms`); inline status/counter transitions favor short vertical roll (`COUNTER_ROLL` `180ms` scaled by `travel_scale(policy)`).
  - **Ambient loop ceiling (`<= 2px` / `>= 1.5s`)**: Any continuous liveness animation (working dot pulse, active topology edge flow, loading ring) MUST stay within `<= 2px` displacement and `>= 1500ms` period (`RING_PULSE` `1600ms`, `PULSE` `2400ms`), running ONLY while work is actively executing or awaiting decision (zero decorative idle loops).
  - **Explicit non-adoptions**: Do not import CSS overshoot springs (`scale(1.1)` pill pops or `1.08` bounce curves) or CSS `mask-image` sweep effects (`town-response-arrive`); Flowy 1.8 preserves strict monotonic `Zero Bounce / Zero Overshoot` curves and GPUI-native transforms.

## Components

Business code across `flowy-library`, `flowy-composer`, `flowy-board`, `flowy-studio`, and `flowy-app` must compose UI exclusively from `flowy-ui` primitives rather than assembling raw `div().on_click()`, raw `text_input` / `text_area`, or ad-hoc modal shells.

### Component Authoring & Shared Molecules (`RenderOnce` + `GlobalTheme`)

- **Declarative `RenderOnce` + `flowy_ui::prelude::*`**: Standard components in `flowy-ui` implement `#[derive(IntoElement)]` + `RenderOnce`, read `cx.theme()` via [`ActiveTheme`](crates/flowy-ui/src/traits/active_theme.rs), and share unified traits from [`prelude.rs`](crates/flowy-ui/src/prelude.rs) (`Clickable`, `Disableable`, `Toggleable`, `FixedWidth`, `StyledExt`, `h_flex`, `v_flex`). `inspectLegacyThemeRender` in [`scripts/lib/architecture-gates.mjs`](scripts/lib/architecture-gates.mjs) forbids adding new `pub fn render(...)` / `render_interactive(...)` methods in `flowy-ui` (`LEGACY_THEME_RENDER_ALLOWLIST` retains only `ModalShell` and `SplitModalShell`).
- **Shared Molecules**: Prefer [`PanelCard`](crates/flowy-ui/src/components/panel_card.rs) for structured dashboard/panel containers, [`Notice` / `StatusPill` / `EmptyState`](crates/flowy-ui/src/components/feedback.rs) for inline banners, status badges, and empty views, [`ProgressRing`](crates/flowy-ui/src/components/progress_ring.rs) for compact radial usage/progress gauges, and [`RichTextarea`](crates/flowy-ui/src/components/form_controls/rich_textarea.rs) for tokenized multiline composers.

### Modal Shells (`ModalShell` and `SplitModalShell`)

All modals must use [`ModalShell` / `SplitModalShell`](crates/flowy-ui/src/components/overlays/mod.rs); hand-assembling `modal_layer` + `dialog` in application crates is forbidden. Business open state remains in `ActiveDialog`; `OverlayHost` is the sole owner of focus capture, Escape / outside-click `CloseReason`, and focus restoration (supporting explicit targets via `set_modal_with_restore` / `set_modal_restore_focus` so host views never race with `restore_after_paint`).

- **Centering & Safe Inset**: Outer layer uses `.size_full().flex().items_center().justify_center().p(px(24.))`, guaranteeing strict horizontal + vertical centering and `24px` viewport clearance at any window size.
- **Responsive Sizing Presets**: Size panels with `.w_full().max_w(px(...)).max_h_full()`, never from `window.viewport_size()`:
  - `ModalSize::Compact`: `max_w = 460px` (rename, confirm, single-field prompts).
  - `ModalSize::Medium`: `max_w = 640px` (forms, import dialogs, previews).
  - `ModalSize::Large`: `max_w = 960px` (settings center, market/skills hub, multi-pane previews).
- **Outer Shell Chrome**: `.rounded(theme.modal_radius())` (`16px`) + `.border_1().border_color(theme.modal_border())` + warm `modal_shadow` + `.overflow_hidden()`.
- **Built-in Corner-Safe Slots**:
  - `Header`: `.rounded_t(r)`, fixed `h(px(56.))`, `px(px(24.))`, left `page_title` (`20/28 Medium`), vertically centered `x` close `IconButton` on right, bottom `h_divider(theme)`.
  - `ScrollBody`: built-in `scroll_area` + `.scrollbar_inset(r)` + `px(px(24.))`, `flex_1().min_h_0()`.
  - `Footer`: `.rounded_b(r)`, top `h_divider(theme)`, alternative action(s) on left, single `Primary` action on right.
- **`SplitModalShell` (Settings & Multi-Tab Modals)**: Adds a fixed `LeftRail` (`w(px(224.))`, `.rounded_l(r)`, right `v_divider(theme)`, built-in top `SearchField` + grouped navigation items using `radius_control()` `8px`). Switching tabs keeps outer shell dimensions completely locked.
- **Fixed-Height Zero-Jitter Law (Tab & Filter Modals)**: Modals hosting tabs or live filters (e.g., `AgentTrace`, `ContextDetail`, `SplitModalShell`) MUST lock a fixed viewport-clamped height via `ModalShell::height(px(...))` + internal `ScrollBody`, guaranteeing `0px` outer frame height jitter when switching tabs, live filters, or empty/populated states.

### Buttons (`Button` and `IconButton`)

Built in [`crates/flowy-ui/src/components/button.rs`](crates/flowy-ui/src/components/button.rs):

- **Geometry**: `radius_control()` (`8px`), height locked to `theme.control_height(size)` (`Small = 28px`, `Medium = 32px`, `Large = 36px`), horizontal padding via `theme.control_padding(size)` (`Small = 10px`, `Medium = 12px`, `Large = 16px` at `Compact`, scaling `+2px` / `+4px` with `Density`), tiered typography via `theme.control_text_size(size)` + `theme.control_line_height_for(size)` (`Small = helper_size() 12px / 18px`, `Medium`/`Large = body_size() 14px / 20px`) + `FontWeight::MEDIUM`, leading/trailing icon `gap(px(6.))`, single-line centered non-wrapping label. Compact toolbar/card peers (such as scope dropdown triggers and segmented controls) MUST align to `control_height(ControlSize::Small)` and `helper_size()` (`12px`), and compact card headers pairing a variable-length badge with a summary line MUST use a fixed two-row layout with single-line badge truncation rather than `flex_wrap` height jumps.
- **Variants (`ControlVariant`)**:
  - `Primary`: at most one per visible toolbar, card, or footer (`fill()` + `on_fill()`, `0.88` hover under `Accent::Default`; warm `#1c1c1c` / `#fafaf8` in Light and `#f4f3ef` / `#1c1c1a` in Dark, honoring user-selected preference swatches).
  - `Secondary`: default safe outline action (`card().opacity(0.)` unfilled surface + `1px control_border()`, hovering to `ink` `5%`/`6%` + `control_border_hover()`). When multiple action buttons share a horizontal settings/action row, apply a consistent minimum width (e.g. `px(72.)`) so right edges align cleanly.
  - `Ghost`: supporting toolbar tools, close triggers, copy/expand actions (`card().opacity(0.)` + transparent border, `ink` `5%`/`6%` hover; `IconButton` always carries a localized `a11y_label`).
  - `Danger`: irreversible deletion only — unfilled red outline (`card().opacity(0.)` + `danger()` foreground + `62%`/`72%` `danger()` border, hovering to `8%`/`10%` `danger()` tint + full `danger()` border; stopping a task or closing a modal is `Secondary` or `Ghost`, not `Danger`).
- **State Continuity**: Keep `Primary` variant visible while disabled or loading. Disabled controls leave the Tab path; loading controls preserve Tab focus, spin `loader_circle` via `MotionPolicy`, and ignore repeat clicks. Place alternative actions before `Primary` in reading order. Use `interactive()` (never bare `div().on_click()`) for navigation rows, chips, and custom cards.

### Segmented Controls (`SegmentedControl`)

Defined in [`crates/flowy-ui/src/components/segmented_tabs.rs`](crates/flowy-ui/src/components/segmented_tabs.rs) and exported from `flowy_ui`:

- **Geometry & Tokens**: Locked to `theme.control_height(ControlSize::Small)` (`28px`), `radius_control()` (`8px`) outer track (`theme.soft()` + `1px hairline()`, `p(2px)` + `gap(2px)`), `helper_size()` (`12px`) / `control_line_height_for(Small)` (`18px`) option typography, and elevated `px(6.)`-radius sliding active pill (`theme.card()` + `hairline()` in Light; elevated warm graphite + `control_border()` in Dark) rendered via GPU `paint_quad` underneath `interactive()` (`Role::Button`) options.
- **Physics & Accessibility**: Tracks option bounds relative to the track via `PrepaintBounds` + `window.use_keyed_state`, snaps before frame-0 bounds exist, glides via `spring_crit()` under `MotionPolicy::Full` and snaps immediately under `MotionPolicy::Reduced`, and avoids `Role::MenuItemRadio` or `.aria_expanded(...)` to preserve Windows UIA `InvokePattern`.

### Unified Top Bar & Platform-Adaptive Window Chrome (`TopBar`, `TopBarTabStrip`, `WindowCaptionBar`)

Built in [`crates/flowy-ui/src/window/top_bar.rs`](crates/flowy-ui/src/window/top_bar.rs), [`crates/flowy-ui/src/window/caption_bar.rs`](crates/flowy-ui/src/window/caption_bar.rs), and [`crates/flowy-ui/src/window/native_titlebar.rs`](crates/flowy-ui/src/window/native_titlebar.rs):

- **3-OS Adaptive Window Chrome (`should_render_custom_caption_bar` + `WindowOptions`)**:
  - **Windows**: Opens with `appears_transparent: true`, syncs Win11 DWM border/dark frame via `sync_native_titlebar_appearance`, and paints a `36px` (`WINDOW_CAPTION_HEIGHT = 36.0`) warm-ink [`WindowCaptionBar`](crates/flowy-ui/src/window/caption_bar.rs) across both `Screen::Login` and `Screen::Main`: no brand mark or text menu bar; on `Screen::Main` the leading slot hosts the 4 `28px` shell nav controls (`shell_nav_caption_controls`: toggle dock, search, back, forward), the middle is a full-width `WindowControlArea::Drag` spacer, and the right holds `.occlude()` `42×35px` `Min`/`Max`/`Close` buttons preserving Win11 Snap Layouts flyout and close-to-tray behavior (`Screen::Login` omits leading controls). Because shell nav lives permanently in the top caption bar, the left dock omits `dock-top-bar` and collapsed pane top bars do not duplicate nav controls.
  - **Linux**: Requests `WindowDecorations::Client` and checks `window.window_decorations()` via `should_render_custom_caption_bar`; Wayland/X11 CSD renders the `36px` `WindowCaptionBar` (with `shell_nav_caption_controls`, `window.start_window_move()`, and `window.show_window_menu(pos)`) and omits `dock-top-bar`, while SSD tiling compositors (`Decorations::Server`) skip the custom bar and fall back to `dock-top-bar` + collapsed-dock pane nav so controls are never lost.
  - **macOS**: Keeps a single-row `44px` chrome without a separate caption bar (`appears_transparent: true`, `traffic_light_position: (14, 16)`), mounts a transparent `44px` `login-drag-strip` on `Screen::Login`, enables `.draggable(true)` on workspace/drawer top bars (`WindowControlArea::Drag` on empty spacers + double-click zoom, interactive slots `.occlude()`d), and reserves `MACOS_TRAFFIC_LIGHT_INSET = 76.0` on `dock-top-bar` and collapsed-dock main top bars so `[toggle][search]` and `[←][→]` fit cleanly even at `DOCK_MIN_WIDTH = 200px`.
- **Fixed `44px` Workspace `TopBar` (`TOP_BAR_HEIGHT = 44.0`) & Dock Symmetry**: `TopBar` locks `h(px(TOP_BAR_HEIGHT))` and `flex_shrink_0()` across `TopBarSurface::{Canvas, Dock, Card}` with `leading`, `center`, `trailing`, `leading_inset`, and `draggable`, plus optional bottom `1px` `h_divider(theme)`. When `dock-top-bar` is active (macOS and Linux SSD), expanded `dock-top-bar` anchors `[toggle][search]` flush left (`leading`) and `[←][→]` flush right (`trailing`) with no middle vertical divider, while collapsed-dock main `TopBar` keeps its compact `4`-button nav strip with a trailing `1px` `v_divider`. Only `top_bar_title` uses `body_size()` + `FontWeight::MEDIUM`; all non-title top-bar chrome (`TopBarTab` active & inactive labels, `top_bar_badge`, status/credits pills, and secondary action chips) uses uniform `caption` (`12px` / `caption.line_height`) + `FontWeight::NORMAL`.
- **Hard `<= 32px` Control Ceiling (`top_bar_control_height`)**: Controls inside `TopBar` scale cleanly by density (`Compact = 28px`, `Regular = 30px`, `Comfortable = 32px`) with a hard `<= 32px` ceiling across all densities and font sizes (`12..=16px`) so single-row chrome never clips inside `44px`.
- **Unified Pinned & Dynamic Tabs (`TopBarTab` + `TopBarTabStrip`)**:
  - Pinned (`pinned: true`, no close button; supports `compact: true` for narrow-drawer inactive pinned tabs showing icon + optional badge while keeping localized `aria_label`) and dynamic (`pinned: false`, inline `×` close `IconButton`) tabs share one visual language: `radius_control()` (`8px`), `h(top_bar_control_height(theme))`, `Role::TabList` / `Role::Tab` / `aria_selected`, `caption` (`12px`) `FontWeight::NORMAL` label + `13px` icon, optional `6px` `attention_dot`, optional concentric `5px` `top_bar_badge`, and optional trailing `+` trigger (`on_add`).
  - Overflowing strips wrap tabs in a single-row horizontal `scroll_area` (`ScrollArea::horizontal()`), never raw `.overflow_x_scroll()`.
- **Concentric Badges (`top_bar_badge`) & Persistent Nav (`shell_nav_controls` / `shell_nav_caption_controls`)**: Inline counter/status badges inside top-bar buttons and tabs use `px(5.)` concentric rounded rectangles with `caption` typography and neutral warm-ink tint (never `999px`). `shell_nav_controls`, `shell_nav_split_groups`, and `shell_nav_caption_controls` share one implementation for `titlebar-toggle-dock`, `titlebar-search`, `titlebar-back`, and `titlebar-forward`.

### Text Inputs (`TextField`, `TextAreaField`, `SearchField`)

Defined in [`crates/flowy-ui/src/components/form_controls/text_fields.rs`](crates/flowy-ui/src/components/form_controls/text_fields.rs). Direct raw `text_input()` calls outside `flowy-ui` are forbidden by static gate (except registered allowlist exceptions such as transparent 6-cell OTP input overlays); shared multiline surfaces use `TextAreaField` or `text_area_with_padding()`.

| Property | `TextField` / `SearchField` (Single-Line) | `TextAreaField` (Multi-Line / Composer / Automation) |
| --- | --- | --- |
| **Radius & Border** | `radius_control()` (`8px`) + `1px control_border()` (`_hover()` / automatic `focus_ring()` via `InputFieldElement` / `danger()`) + `.overflow_hidden()` | `radius_card()` (`12px`; main Composer shell `20px`) + `1px control_border()` (automatic `focus_ring()` / `danger()`) + `.overflow_hidden()` |
| **Height** | `theme.control_height(size)` (`Small 28` / `Medium 32` / `Large 36`) | Explicit `.h(px(..))` on shell (never `min_h` alone) |
| **Padding** | Uniform `px(12.)` horizontal (`SearchField`: `14px` leading search icon + `gap(px(8.))`, clicking outer icon/padding focuses input, clear control when non-empty) | Native `gpui_kit::base::input` `set_editor_paddings(Edges { top: 10, right: 12, bottom: 10, left: 12 })` |
| **Typography** | Explicit `.font(ui_font()).text_size(theme.body_size()).line_height(theme.control_line_height())` inside control | Explicit `.font(ui_font()).text_size(theme.body_size()).line_height(theme.multiline_line_height())` (`1.5x`) |
| **Alignment & Placeholder** | Both `Editable` and `ReadOnly`/`Disabled` modes use `flex().items_center()`, locking `abs(text.center().y - shell.center().y) <= 1px`, shared placeholder baseline, and `.overflow_hidden()` clipping inside narrow boxes | Placeholder anchored at exact `(top: 10px, left: 12px)` with identical `body_size()` and `multiline_line_height()`, clipped within the shell |

### Select Control (`SelectField`)

Defined in [`crates/flowy-ui/src/components/form_controls/selection.rs`](crates/flowy-ui/src/components/form_controls/selection.rs) with pixel-isomorphic geometry to `TextField`:

- Surface `card()` (hover `soft()`), height `32px` (`Medium`) or `36px` (`Large`), `radius_control()` (`8px`), `1px control_border()` (`_hover()` on hover/expanded, `focus_ring()` on keyboard focus), horizontal padding `px(12.)`, explicit `theme.body_size()` vertically centered + trailing `14px` chevron (`chevron_down`), wrapped in `A11yElement::disabled(...)`.
- Inside right-aligned setting control slots, default width is **`px(220.)`** so vertical control edges stay aligned down the page.
- Option list opens via `OverlayHost` `popover` + `menu` (`radius_card()` `12px`, `modal_border()`, warm `popover_shadow`) + `menu_item` (`radius_control()` `8px`, `h(px(32.))`) with keyboard Up/Down/Home/End/Escape support. Chain `.anchor(anchor_id, ui)` directly on `SelectField` to bind `anchor_trigger` measurement in a single interactive node without an extra wrapper or double Tab stop.

### Settings Layout (`SettingSection` / `SettingRow`) and `ObjectCard`

- **Settings & Structured Lists**: Compose as `Page Header -> SettingSection -> SettingRow` separated by `h_divider(theme)` and `py(px(16.))`. **Never wrap individual setting rows in gray cards.**
  - `SettingRow`: left column `body Medium` title + `gap(px(2.))` + `helper` single-line or concise description (`muted()`); right column vertically centered fixed-width control slot (`SelectField` `220px`, `Button`, `Switch`).
- **Object Cards (`ObjectCard`)**: Use only for independent multi-attribute items (skills, connectors, library entries, home starter cards).
  - Shell: `radius_card()` (`12px`), `1px hairline()`, `p(px(12.))`, optional left `36x36` `radius_tile()` (`10px`) icon box, body column with title (`body Medium`) + max 2-line clamped description (`helper`), and optional trailing status/action slot, keeping equal row height across peers.
  - Top-flush card artwork/covers must carry `.rounded_t(theme.radius_card())` and `.overflow_hidden()`.
  - **Zero side-stripes**: Callouts, quote banners, and revision notices (`flowy-composer`, feed, cards) use a full `1px hairline()` border plus leading icon, never `.border_l_2()` colored accent stripes.

### Scroll Areas, Page Columns, and Icons

- **Scrollable Viewports**: Wrap every scrollable container in `flowy_ui::scroll_area` or `flowy_ui::scroll_list_host` ([`crates/flowy-ui/src/components/scroll.rs`](crates/flowy-ui/src/components/scroll.rs)) with localized `a11y.scroll_*` labels (distinguished as `"滚动区"` / `"scroll area"`). Raw `.overflow_*_scroll()` or `.scrollbar_width(...)` outside `components/scroll.rs` is forbidden by [`scripts/check-docs-and-scroll.mjs`](scripts/check-docs-and-scroll.mjs).
- **Unified Overlay Hover Scrollbar Contract**:
  - **Default visibility (`ScrollbarMode::Hover`, viewport-level)**: Content that fits within the viewport never paints a scrollbar. When content overflows, the `4px` pill thumb stays hidden at rest, reveals on pointer hover over the viewport or on wheel/programmatic scroll, smoothly expands (`4px -> 6px`) when hovering or dragging the thumb, and smoothly fades out over `motion::FAST` (`150ms`) after pointer leave and scroll idle.
  - **Motion registration**: Application startup and appearance updates call `flowy_ui::install_scrollbar_motion(cx, policy)` to project `motion::FAST` into `gpui_kit::base::Theme::scrollbar` under `MotionPolicy::Full` and `Duration::ZERO` under `MotionPolicy::Reduced`.
  - **Corner clearance & explicit overrides**: Rounded containers (modals, popovers, cards) must pass `.scrollbar_inset(r)` so the thumb track stays clear of curved corners. Special persistent panes may opt into `.scrollbar_mode(ScrollbarMode::Always)` explicitly.
  - **Accessibility decoupling**: `ScrollA11yHost` computes AccessKit / Windows UIA `ScrollView` + `ScrollBar` (`IScrollProvider`) metrics solely from layout overflow (`max > 0.5px`) and keeps `.scrollbar_width(px(6.))` intact; outer viewport hover listeners never attach `.track_focus()` or alter `Role` / `aria_*`, guaranteeing zero UIA regression when the visual thumb is faded out.
- **Page Columns & Drawers**: Main stage uses `flex_1().min_w_0()` alongside fixed rails/drawers (`dock` `248px`, deliverables drawer `320-360px`); inner page content uses `w_full().max_w(PAGE_MAX_WIDTH).min_w_0()` inside horizontal `PAGE_INSET` (`24px`).
- **Icons**: Vendored local Lucide SVGs in [`crates/flowy-ui/src/icons/mod.rs`](crates/flowy-ui/src/icons/mod.rs) on a `12 / 14 / 16 / 20px` grid. Continuous spin and angle transitions use GPU `with_transformation` / `with_timed_transformation` with zero layout jitter.

### GPUI layout traps

Every rule below was discovered and verified on running builds (`gpui-pre =0.3.14` + `gpui-kit =0.11.0`); read [`docs/gpui-pre-and-kit.md`](docs/gpui-pre-and-kit.md) before modifying GPUI views:

1. **Corner clipping (`overflow_hidden` clips to a rectangle only)**: GPUI `overflow_hidden` does **not** clip opaque child backgrounds to the parent corner radius. Any opaque child touching a rounded modal or card edge must carry the matching radius itself (`.rounded_t(r)` header, `.rounded_b(r)` footer, `.rounded_l(r)` left rail, `.rounded_r(r)` right pane, `.rounded_t(theme.radius_card())` card media), and scroll hosts must keep lists out of the corner band via `.scrollbar_inset(r)` / `pb(r)`.
2. **`w_full` vs `flex_1` inside `justify_center` rows**: Inside a centered flex row, `w_full()` collapses to content width, causing the stage to shift whenever label text changes. Use `flex_1().min_w_0()`, or center via an inner `w_full().flex().justify_center()` wrapper instead of `items_center` on the column.
3. **`scrollbar_width(px(0.))` disables scrolling**: GPUI lays out a zero-width scroll container like `Hidden`, pinning `max_offset()` to `0` and clamping away programmatic scrolls. Always use `flowy_ui::scroll_area` / `scroll_list_host` (never drop thumb/track below `1px`).
4. **`window.viewport_size()` and `window.bounds()` go stale**: After window resizing they can report the launch dimensions. Never compute sidebar, drawer, modal, or card-column counts from `viewport_size()`; use `flex_1().min_w_0()`, `max_w`, `flex_wrap`, or `PrepaintBounds` measurement.
5. **Absolute positioning (`absolute().left().bottom()`) is unreliable**: It compiles, yet children land in normal flow order. Compose overlays/hints with `flex_col` + padding, or `OverlayHost` + `anchored()` + `PrepaintBounds` for popovers.
6. **`ScrollHandle` reads `0` on frame 0**: `offset()` and `max_offset()` return `0` until laid out (`on_children_prepainted`). Derive first-frame arrow visibility from geometry, not handle offsets.
7. **`TextAreaField` / `Textarea` requires definite `.h(px(..))`**: The underlying GPUI multiline editor root uses `h_full()`; giving only `min_h` resolves percentage height to auto and collapses the editor to one line.
8. **`justify_center` on a scroll host clips upward overflow**: When content exceeds viewport height, centering pushes the heading above the top scroll edge. Use fixed top padding instead.
9. **Input construction, queued `set_value`, and key context depth**:
   - `InputState::new(window, cx)` and `TextareaState::new(window, cx)` require `&mut Window` (no `Default`).
   - `set_value` emits **no** `InputEvent`; compute the final value, enqueue the UI write for frame-top drain, and submit the final value directly. Never queue updates onto a field the user is actively typing in because frame-top drain unconditionally replaces text and resets selection.
   - `gpui-base` binds `"Input"` directly on the focused editor, which sits deeper in the keymap tree than any ancestor `.key_context("...")`. Override keys (e.g. multiline `Tab` indent) on `Some("Input")` registered after defaults, or handle bubbled actions (`Enter`) via `on_action`.
10. **Windows UIA `InvokePattern` ban (`accesskit_consumer 0.38`)**: `gpui-pre 0.3.14` only wires `Click`/`Focus`/`Blur`. Adding `.aria_expanded(...)`, `.aria_toggled(...)`, `.aria_selected(...)`, `Role::MenuItemRadio`, or `Role::RadioButton` to clickable triggers causes `accesskit_consumer::Node::is_invocable()` to return false and breaks Windows UIA invocation. Keep clickable triggers, disclosure buttons, menu items, and nav rows on `interactive` / `Button` / `menu_item` (`Role::Button` / `Role::MenuItem`) and convey state visually; standard `Switch` / `Tabs` / `RadioGroup` live in `flowy-ui/src/components/form_controls/selection.rs` and `TopBarTabStrip` lives in `flowy-ui/src/window/top_bar.rs`. Keep element IDs stable across frames (never key focus identity on translated strings).
11. **Custom interactive GPUI plots & composited status pills**: Snap pointer coordinates to a discrete item index inside `MouseMoveEvent` using a local `Cell<Option<usize>>` and call `cx.notify()` only when the discrete index changes; always clear hover on `MouseExitEvent`, respect `hitbox.is_hovered(window)` so popovers/scrims are not pierced, filter click triggers to `MouseButton::Left`, and guard all chart geometry against non-finite (`NaN`/`Inf`) inputs and non-positive steps. Give stretched custom columns (such as topology edge layers) `.items_stretch()` on their parent row (never `.items_center()`, which collapses Taffy height to `0px`) and assert non-zero layout bounds in headless `#[gpui::test]`; assert WCAG AA (`>= 4.5:1`) composited luminance for translucent status pills over both `card()` and `canvas()` in Light and Dark themes.

## Do's and Don'ts

**Do**

- Use `ResolvedTheme` tokens via `cx.theme()` (`flowy_ui::prelude::*`), semantic surfaces (`canvas`, `dock`, `card`, `soft`, `ink`, `muted`, `accent`, `focus_ring`, `hairline`, `control_border`, `modal_border`), and `flowy-ui` `RenderOnce` components & shells (`TopBar`, `TopBarTabStrip`, `top_bar_badge`, `shell_nav_controls`, `ModalShell`, `SplitModalShell`, `Button`, `IconButton`, `SegmentedControl`, `PanelCard`, `Notice`, `StatusPill`, `EmptyState`, `ProgressRing`, `TextField`, `TextAreaField`, `RichTextarea`, `SearchField`, `SelectField`, `SettingSection`, `SettingRow`, `ObjectCard`, `h_divider`, `v_divider`, `scroll_area`).
- Keep `ActiveDialog` in the app layer as business owner and `OverlayHost` as presentation/focus owner.
- Use `scripts/dev-hotpatch.ps1` (Windows) or `scripts/dev-hotpatch.sh` (macOS) for live layout iteration, and verify tests with `window.draw(cx).clear(cx)` before reading `debug_bounds()` in `#[gpui::test]`.
- Keep all user-visible labels and `a11y.*` keys localized symmetrically in `crates/flowy-i18n/locales/`.
- Run `bun scripts/check-fast.mjs` (UI contracts, architecture gates, Docs/ScrollArea/living-doc path gates, and `rustfmt`), `cargo test -p flowy-ui` (without `--lib`, covering all integration tests under `tests/`) plus affected feature crates (`flowy-library`, `flowy-composer`, `flowy-board`, `flowy-studio`, `flowy-app`), and dual-theme visual verification (`Light` and `Dark`, `900x640` and `1280x820`) before finalizing UI work.
- Use `ResolvedTheme` botanical visualization tokens and `viz_neutral_ramp` for charts, heatmaps, and multi-Work views, obeying the No Glow rule and the `<= 2px` / `>= 1.5s` ambient loop ceiling.

**Don't**

- Don't reference or copy tokens from root `DESIGN.md` or root `PRODUCT.md`.
- Don't use pure `#000000`, pure `#ffffff`, default saturated cyan/blue accents (`#174bb8` / `#a4c2ff` / `#0f766e` / `#2dd4bf`; `Accent::Blue|Green|Orange|Red|Purple` are explicit user preference swatches only), or `.border_l_2()` colored side-stripes.
- Don't wrap every setting row or list item in equal gray cards, and don't hand-build `modal_layer` + `dialog` or raw `text_input` / `text_area` outside `flowy-ui`.
- Don't add `.aria_expanded(...)` or `Role::MenuItemRadio` to clickable UI controls, and don't call `.unwrap()` or unapproved wildcard `use ...::*;` in production Rust code.
- Don't hardcode `cx.set_reduce_motion(true)`, inline `Duration::from_millis(...)` in UI crates, bounce/overshoot curves (`damped_pop`), or fake `scrim_blur()` comments.
- Don't paint single-metric ranked bars with rainbow colors, add glowing halos around status dots, or call global `Theme::global(cx)`-backed `gpui_kit::component::chart::*` widgets directly.
