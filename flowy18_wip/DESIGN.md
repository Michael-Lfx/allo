---
name: Flowy 1.8
description: Restrained, warm-ink native GPUI desktop workspace with a unified Teal signal accent.
colors:
  canvas-light: "#f8f8f7"
  dock-light: "#f1f1f1"
  card-light: "#fcfcfb"
  soft-light: "#efeee9"
  ink-light: "#1c1c1c"
  muted-light: "#6b6861"
  accent-light: "#0f766e"
  on-accent-light: "#fafaf8"
  canvas-dark: "#1c1c1a"
  dock-dark: "#242422"
  card-dark: "#2c2c2a"
  soft-dark: "#343432"
  ink-dark: "#f4f3ef"
  muted-dark: "#a8a49c"
  accent-dark: "#2dd4bf"
  on-accent-dark: "#122724"
  success-light: "#15803d"
  success-dark: "#34d399"
  warning-light: "#b45309"
  warning-dark: "#fbbf24"
  danger-light: "#9f2d2d"
  danger-dark: "#e07070"
typography:
  hero:
    fontFamily: "Segoe UI, Microsoft YaHei, PingFang SC, Noto Sans CJK SC, sans-serif"
    fontSize: "32px"
    fontWeight: 600
    lineHeight: "40px"
  page-title:
    fontFamily: "Segoe UI, Microsoft YaHei, PingFang SC, Noto Sans CJK SC, sans-serif"
    fontSize: "20px"
    fontWeight: 500
    lineHeight: "28px"
  section-title:
    fontFamily: "Segoe UI, Microsoft YaHei, PingFang SC, Noto Sans CJK SC, sans-serif"
    fontSize: "15px"
    fontWeight: 500
    lineHeight: "22px"
  body:
    fontFamily: "Segoe UI, Microsoft YaHei, PingFang SC, Noto Sans CJK SC, sans-serif"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: "21px"
  control:
    fontFamily: "Segoe UI, Microsoft YaHei, PingFang SC, Noto Sans CJK SC, sans-serif"
    fontSize: "14px"
    fontWeight: 500
    lineHeight: "20px"
  helper:
    fontFamily: "Segoe UI, Microsoft YaHei, PingFang SC, Noto Sans CJK SC, sans-serif"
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
    backgroundColor: "{colors.soft-light}"
    textColor: "{colors.ink-light}"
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

> Self-contained single source of truth for `flowy18_wip/` (`gpui-pre =0.3.14` + `gpui-kit =0.11.0` across `flowy-ui`, `flowy-app`, and `flowy-studio`). This specification is completely detached from the repository root Tauri/React `DESIGN.md`. For `/impeccable`, run with `IMPECCABLE_CONTEXT_DIR=flowy18_wip` so [PRODUCT.md](PRODUCT.md) and this file load together.

## Overview

**Creative North Star: "Quiet Kinetic Workspace"**

Flowy 1.8 is a native local-first desktop workspace where users alternate between scanning dense agent outputs, reviewing delivered artifacts, and issuing focused instructions. At rest, warm-ink neutral surfaces stay calm and effortless to read across both Light and Dark themes. During interaction, controls snap cleanly into focus, modals center reliably with generous breathing room, and short directional motion preserves spatial continuity without delaying work.

**Product Register and Structural Posture**

- **Register**: `product` (task-first desktop utility; earned familiarity and cross-screen consistency over novelty).
- **Color posture**: **Restrained** warm-ink neutral ladder plus a single **Teal** primary signal accent (`<= 10%` surface budget).
- **Geometry discipline**: unified 5-tier radius scale (`8 / 10 / 12 / 16 / 20px` plus `999px` pills), unified 3-tier stroke scale (`hairline` / `control_border` / `modal_border`), and pixel-isomorphic `32px`/`36px` form controls.
- **Explicit rejections**: no pure `#000000` or `#ffffff`, no blue/teal dual-accent clash, no gray cards wrapping every setting row, no `.border_l_2()` colored side-stripes, no fake CSS blur comments, no bounce or overshoot curves, and no browser layout assumptions.

## Colors

All UI colors live in [`ResolvedTheme`](crates/flowy-ui/src/theme.rs) and are read from the window-scoped theme snapshot passed into each render. Calling `rgb()` / `rgba()` directly in `flowy-app` or `flowy-studio` (outside the explicitly named `authoredColors` artwork allowlist in [`scripts/check-ui-contracts.mjs`](scripts/check-ui-contracts.mjs)) or calling legacy global `theme::*()` helpers is forbidden.

### Primary Signal Accent and Selection Discipline

- **Single Primary Accent (Teal)**:
  - **Light primary**: `#0f766e` (`on_accent`: `#fafaf8`, contrast `5.24:1`).
  - **Dark primary**: `#2dd4bf` (`on_accent`: `#122724`, contrast `8.41:1`).
  - `ControlVariant::Primary` resolves directly to `accent()` + `on_accent()` (with `accent().opacity(0.9)` hover), rendering Teal under `Accent::Default` and following the active preference swatch when the user picks another `Accent`.
- **Zero Blue/Teal Clash**: Legacy blue defaults (`#174bb8`, `#a4c2ff`) are retired from default UI. `Accent::Default` and `focus_ring()` both resolve to the unified Teal signal token (`#0f766e` Light / `#2dd4bf` Dark). User-selectable theme `Accent` overrides (including unified `Accent::Blue` `#2e68f5`, `4.55:1` with `#fafaf8`) remain preference swatches only and must preserve `>= 4.5:1` contrast.
- **Manus-Style Calm Neutral Selection**: Routine sidebar navigation (`dock_selected`, `dock_hover`), list selection (`library_selected`), and filter tabs (`tab_selected_bg`) use subtle neutral luminance elevation steps rather than saturated fills. Teal is strictly reserved for `Primary` actions, keyboard `focus_ring()`, subtle active-tint pills (`8%-12%` opacity), live status dots, links, and the active send button.
- **Zero Pure `#000` or `#fff`**: Surfaces, foregrounds, icons, and scrim bases always carry a warm-ink or deep-teal tint so high contrast never flashes harsh pure black or stark pure white.

### Surface, Ink, Status, and Identity Tokens

| Role | Light | Dark | Semantic Usage |
| --- | --- | --- | --- |
| `canvas()` | `#f8f8f7` | `#1c1c1a` | Primary application stage backdrop |
| `dock()` | `#f1f1f1` | `#242422` | Persistent left sidebar and modal left rail |
| `dock_hover()` | `#e9e9e9` | `#30302e` | Neutral hover elevation in sidebar / rail rows |
| `dock_selected()` | `#e3e3e3` | `#363632` | Calm neutral active row in sidebar / rail |
| `card()` | `#fcfcfb` | `#2c2c2a` | Modal shells, popovers, selects, object cards (never `#ffffff`) |
| `soft()` | `#efeee9` | `#343432` | Default input wells, secondary button fills, notices |
| `pill_surface()` | `#fcfcfb` | `#282826` | Floating status capsules above composer |
| `ink()` | `#1c1c1c` | `#f4f3ef` | Primary readable text and primary icons |
| `on_ink()` | `#fafaf8` | `#1c1c1a` | Foreground when placed on `ink()` fill |
| `muted()` | `#6b6861` | `#a8a49c` | Secondary descriptions, helper text, metadata, and input placeholder copy (`>= 4.5:1`) |
| `toolbar_icon()` | `#5c5c5c` | `#b0b0ac` | Unselected toolbar icons and search magnifier |
| `tab_idle()` / `tab_selected()` | `#8e8e8e` / `#363636` | `#a6a6a2` / `#d6d6d2` | Filter tab text steps |
| `tab_selected_bg()` | `#ececea` | `#343432` | Neutral selected filter chip surface |
| `accent()` / `focus_ring()` / `starter_ink()` | `#0f766e` | `#2dd4bf` | Primary CTA, keyboard focus border, active links, starter chip ink |
| `on_accent()` | `#fafaf8` | `#122724` | Text/icon on `accent()` fill (never `#ffffff` or `#000000`) |
| `status_active()` / `_bg()` | `#0f766e` (`11%`) | `#2dd4bf` (`16%`) | Running task indicator, active pulse dot |
| `status_verified()` / `_bg()` | `#15803d` (`11%`) | `#34d399` (`16%`) | Verified receipt / completed check |
| `status_attention()` / `_bg()` | `#b45309` (`12%`) | `#fbbf24` (`18%`) | Pending approval, warning, override notice |
| `danger()` / `_bg()` | `#9f2d2d` (`11%`, fg `#fafaf8`) | `#e07070` (`18%`, fg `#0a0a09`) | Destructive button, error border, alert copy |
| `scrim()` | `#0a0a09` at `0.24` | `#0a0a09` at `0.58` | Modal overlay backdrop (warm near-black alpha, never `rgb(0)`) |

- **File-Type Identity Marks**: `file_kind_sheet` (`#15803d` / `#34d399`), `file_kind_slides` (`#b45309` / `#fbbf24`), `file_kind_doc` (`#2563eb` / `#60a5fa`), `file_kind_pdf` (`#b91c1c` / `#f87171`), `file_kind_markdown` (`#0e7490` / `#22d3ee`), `file_kind_code` (`#6d28d9` / `#a78bfa`), `file_kind_other` (`muted()`), plus Library badge fills `library_image` (`#ffab0f`), `library_document` (`#2563eb`), `library_website` (`#0e7490`), `library_app` (`#333333` / `#656561`), and `library_on_file` (`#fafaf8`, `>= 4.5:1` on `library_document` and `library_website`). These identify file kinds only and never signify interactive state.
- **Accessibility Contrast Floor**: All body text, captions, and button foreground pairs must satisfy `>= 4.5:1` contrast; focus rings and control outlines must satisfy `>= 3.0:1`. Status must always pair color with text, icon, or badge shape.

## Typography

### Font Stack and Rendering Constraints

- **System Sans Stack** ([`ui_font()`](crates/flowy-ui/src/typeface.rs)): `Segoe UI` primary on Windows with ordered fallbacks `Microsoft YaHei`, `PingFang SC`, and `Noto Sans CJK SC`. Never bundle external webfonts.
- **No `letter_spacing`**: `gpui-pre =0.3.14` does not implement `.letter_spacing(...)`. Hierarchy relies solely on size, line-height, weight, and ink contrast.
- **Numeric & Prose Discipline**: Use tabular figures where metrics or counters update inline. Cap prose width near `65-75ch` (`PAGE_MAX_WIDTH = 980px` max primary column with pure-flex `PAGE_INSET = 24px` horizontal inset in `PageHeader` / `PageColumn`, avoiding stale `window.viewport_size()`).

### Explicit `TypeScale` (Derived from User Base `theme.body_size()`)

User-adjustable base font size `base = theme.body_size()` defaults to `14px` (configurable `12-16px`). Every role derives linearly via `type_delta()` while clamping `helper` / `caption` at a minimum of `12px` for legibility.

| Role | Default (`base=14`) | Line Height | Weight | Mandatory Usage |
| --- | --- | --- | --- | --- |
| `Hero` (`TitleLevel::Hero`) | `32px` | `40px` (`1.25x`) | `Semibold (600)` | Home hero headline only; never inside modals or cards |
| `page_title` (`page_title_size()` / `TitleLevel::Page`) | `20px` (`base + 6`) | `28px` (`1.40x`) | `Medium (500)` | All modal `Header` slots and settings H1 headings (eliminates cross-tab drift) |
| `section_title` (`section_title_size()` / `TitleLevel::Section`) | `15px` (`base + 1`) | `22px` (`1.45x`) | `Medium (500)` | `SettingSection` titles and panel subheadings |
| `body` / `control` (`body_size()`) | `14px` (`base`) | `20px` single-line / `21px` multiline (`1.5x`) | `Normal (400)` prose & values / `Medium (500)` titles, buttons, active nav | Inputs, selects, buttons, setting row titles, navigation rows, chat prose |
| `helper` / `caption` (`helper_size()` / `caption_size()`) | `12px` (`max(base - 2, 12)`) | `18px` (`1.50x`) | `Normal (400)` | Setting descriptions, group labels, shortcut hints, secondary metadata |

- **Explicit Lock Rule**: Every reusable control (`Button`, `TextField`, `TextAreaField`, `SearchField`, `SelectField`, `SettingRow`) must explicitly attach `.font(ui_font())`, `.text_size(...)`, and `.line_height(...)` inside the control itself. Never depend on parent containers for inherited font sizes or line heights.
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

Business code in `flowy-app` and `flowy-studio` must use named tokens on `ResolvedTheme` instead of arbitrary pixel radii:

| Token (`ResolvedTheme`) | Value | Sole Applicable Surfaces |
| --- | --- | --- |
| `radius_control()` | `8px` | Single-line `TextField`, `SearchField`, `SelectField`, `Button`, navigation selected rows, `menu_item` |
| `radius_tile()` | `10px` | Compact selection tiles (Light/Dark/Auto theme cards), `36x36` icon tiles inside `ObjectCard`, `icon_segment_group` track |
| `radius_card()` | `12px` | `ObjectCard` (skills, connectors, library items, home starter cards), embedded form sections, `TextAreaField` |
| `modal_radius()` | `16px` | Every modal shell (`ModalShell`, `SplitModalShell`, `dialog`) and large floating panel (replaces legacy `20px`) |
| `radius_composer()` / `radius_pill()` | `20px` / `999px` | Main chat Composer outer container (`20px`); `status_pill`, circular send button, `Switch` track/thumb (`999px`) |

### 3-Tier Stroke Tokens and Divider Builders

All borders and separators converge to three semantic tokens in [`crates/flowy-ui/src/theme.rs`](crates/flowy-ui/src/theme.rs) plus two shared divider helpers, retiring scattered `line()`, `chrome_line()`, and `quiet_field_border()` ad-hoc splits:

| Token / Helper | Visual Strength | Sole Applicable Surfaces |
| --- | --- | --- |
| `theme.hairline()` | Light `7%` warm ink (`#1c1c1a` alpha) / Dark `6%` warm ivory (`#f4f3ef` alpha) | Horizontal section/row dividers, split-modal left-rail vertical divider, light `ObjectCard` outline |
| `theme.control_border()` / `control_border_hover()` | Light `14%` (hover `24%`) / Dark `12%` (hover `22%`) | `TextField`, `TextAreaField`, `SearchField`, `SelectField`, `Secondary` buttons |
| `theme.modal_border()` | Light `10%` warm ink (`#1c1c1a`) / Dark `14%` warm ivory (`#f4f3ef`) | Crisp `1px` outer outline separating modals, menus, tooltips, and popovers from `scrim()` |
| `flowy_ui::h_divider(theme)` / `v_divider(theme)` | `w_full().h(px(1.))` / `h_full().w(px(1.))` + `bg(theme.hairline())` | Unique horizontal and vertical separator builders; never hand-code `.border_t_1()` dividers |

### Modal Scrim and Honest Blur Engineering Boundary

- **Active Presentation**: `modal_layer` paints `theme.scrim()` (`#0a0a09` at `0.58` Dark / `0.24` Light), paired with `.border_1().border_color(theme.modal_border())` and layered warm `#0a0a09` elevation shadows (`modal_shadow` / `popover_shadow`). This guarantees crisp separation between dark `#2c2c2a` modals and `#1c1c1a` background content.
- **Honest `gpui-pre` Capability Boundary**: `gpui-pre =0.3.14` does **not** support native element-level `backdrop-filter: blur`. Do not re-introduce dead `scrim_blur()` tokens or comments claiming frosted glass blur. True backdrop blur is tracked separately as an isolated renderer feasibility investigation (Slice 7); if supported in a future GPUI upgrade or patch, it mounts in one single site inside `modal_layer`.

### Motion Rules (`flowy-ui/src/motion.rs`)

[`crates/flowy-ui/src/motion.rs`](crates/flowy-ui/src/motion.rs) is the single code owner for all durations, easing curves, spring configs, and motion wrappers ([`crates/flowy-studio/src/motion.rs`](crates/flowy-studio/src/motion.rs) only re-exports `flowy_ui::motion::*`).

- **Zero Inline `Duration::from_millis`**: Writing `Duration::from_millis(...)` inline inside UI crates (`flowy-ui`, `flowy-app`, `flowy-studio`) is forbidden and blocked by static contract checks. Move every UI timing constant (including popover fade and toast auto-dismiss timeouts) into `flowy-ui/src/motion.rs`.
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

- **Curves and Springs (Zero Bounce / Zero Overshoot)**:
  - Allowed curves: `standard()` `(0.2, 0.0, 0.38, 0.9)`, `entrance()` `(0.0, 0.0, 0.38, 0.9)`, `exit()` `(0.2, 0.0, 1.0, 0.9)`, `out_quint()`, `flip_glide()` `(0.22, 1.0, 0.36, 1.0)`, `pulsing_sine()`.
  - Allowed springs: `spring_snappy()` (`420.0, 34.0, 1.0`, critical damping) for compact popovers/menus, `spring_sheet()` (`320.0, 30.0, 1.0`) for modals/drawers.
  - **Removed overshoot**: `damped_pop` (`1.08` overshoot) has been removed from `motion.rs` and replaced by monotonic `out_quint()` / `entrance()`.
- **Visibility and Accessibility Rules**:
  - **Dark-canvas visibility**: Opacity fade alone disappears on `#1c1c1a`; pair reveal animations with `ENTER_OFFSET` (`8px`) positional travel.
  - **Reduced motion**: Drive animations via `theme.motion_policy()` and `travel_scale(policy)` (returns `0.0` under `MotionPolicy::Reduced`, controlled by OS or `FLOWY_REDUCED_MOTION`). **Never** hardcode `cx.set_reduce_motion(true)` anywhere.
  - **Leaf-level attachment**: Attach `.with_spring(...)` / `.with_animation(...)` only on leaf content nodes, never wrapping outer layout frames or rounded-clipping containers. Never animate unmeasured layout bounds (`auto_height_reveal` pre-measures height with `PrepaintBounds`).

## Components

Business code in `flowy-app` and `flowy-studio` must compose UI exclusively from `flowy-ui` primitives rather than assembling raw `div().on_click()`, raw `text_input` / `text_area`, or ad-hoc modal shells.

### Modal Shells (`ModalShell` and `SplitModalShell`)

All modals must use [`ModalShell` / `SplitModalShell`](crates/flowy-ui/src/overlays.rs); hand-assembling `modal_layer` + `dialog` in application crates is forbidden. Business open state remains in `ActiveDialog`; `OverlayHost` is the sole owner of focus capture, Escape / outside-click `CloseReason`, and focus restoration (supporting explicit targets via `set_modal_with_restore` / `set_modal_restore_focus` so host views never race with `restore_after_paint`).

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

### Buttons (`Button` and `IconButton`)

Built in [`crates/flowy-ui/src/button.rs`](crates/flowy-ui/src/button.rs):

- **Geometry**: `radius_control()` (`8px`), height locked to `theme.control_height(size)` (`Small = 28px`, `Medium = 32px`, `Large = 36px`), horizontal padding via `theme.control_padding(size)` (`Small = 10px`, `Medium = 12px`, `Large = 16px` at `Compact`, scaling `+2px` / `+4px` with `Density`), explicit `theme.body_size()` + `FontWeight::MEDIUM`, leading/trailing icon `gap(px(6.))`, single-line centered non-wrapping label.
- **Variants (`ControlVariant`)**:
  - `Primary`: at most one per visible toolbar, card, or footer (`accent()` fill + `on_accent()` foreground; Teal `#0f766e` / `#fafaf8` in Light and `#2dd4bf` / `#122724` in Dark under `Accent::Default`).
  - `Secondary`: default safe action (`soft()` fill + `control_border()`). When multiple action buttons share a horizontal settings/action row, apply a consistent minimum width (e.g. `px(72.)`) so right edges align cleanly.
  - `Ghost`: supporting toolbar tools, close triggers, copy/expand actions (`IconButton` always carries a localized `a11y_label`).
  - `Danger`: irreversible deletion only (stopping a task or closing a modal is `Secondary` or `Ghost`, not `Danger`).
- **State Continuity**: Keep `Primary` variant visible while disabled or loading. Disabled controls leave the Tab path; loading controls preserve Tab focus, spin `loader_circle` via `MotionPolicy`, and ignore repeat clicks. Place alternative actions before `Primary` in reading order. Use `interactive()` (never bare `div().on_click()`) for navigation rows, chips, and custom cards.

### Text Inputs (`TextField`, `TextAreaField`, `SearchField`)

Defined in [`crates/flowy-ui/src/controls.rs`](crates/flowy-ui/src/controls.rs) and [`crates/flowy-ui/src/chrome.rs`](crates/flowy-ui/src/chrome.rs). Direct raw `text_input()` calls outside `flowy-ui` are forbidden by static gate (except registered allowlist exceptions such as transparent 6-cell OTP input overlays); shared multiline surfaces use `TextAreaField` or `text_area_with_padding()`.

| Property | `TextField` / `SearchField` (Single-Line) | `TextAreaField` (Multi-Line / Composer / Automation) |
| --- | --- | --- |
| **Radius & Border** | `radius_control()` (`8px`) + `1px control_border()` (`_hover()` / automatic `focus_ring()` via `InputFieldElement` / `danger()`) + `.overflow_hidden()` | `radius_card()` (`12px`; main Composer shell `20px`) + `1px control_border()` (automatic `focus_ring()` / `danger()`) + `.overflow_hidden()` |
| **Height** | `theme.control_height(size)` (`Small 28` / `Medium 32` / `Large 36`) | Explicit `.h(px(..))` on shell (never `min_h` alone) |
| **Padding** | Uniform `px(12.)` horizontal (`SearchField`: `14px` leading search icon + `gap(px(8.))`, clicking outer icon/padding focuses input, clear control when non-empty) | Native `gpui_kit::base::input` `set_editor_paddings(Edges { top: 10, right: 12, bottom: 10, left: 12 })` |
| **Typography** | Explicit `.font(ui_font()).text_size(theme.body_size()).line_height(theme.control_line_height())` inside control | Explicit `.font(ui_font()).text_size(theme.body_size()).line_height(theme.multiline_line_height())` (`1.5x`) |
| **Alignment & Placeholder** | Both `Editable` and `ReadOnly`/`Disabled` modes use `flex().items_center()`, locking `abs(text.center().y - shell.center().y) <= 1px`, shared placeholder baseline, and `.overflow_hidden()` clipping inside narrow boxes | Placeholder anchored at exact `(top: 10px, left: 12px)` with identical `body_size()` and `multiline_line_height()`, clipped within the shell |

### Select Control (`SelectField`)

Defined in [`crates/flowy-ui/src/controls.rs`](crates/flowy-ui/src/controls.rs) with pixel-isomorphic geometry to `TextField`:

- Surface `card()` (hover `soft()`), height `32px` (`Medium`) or `36px` (`Large`), `radius_control()` (`8px`), `1px control_border()` (`_hover()` on hover/expanded, `focus_ring()` on keyboard focus), horizontal padding `px(12.)`, explicit `theme.body_size()` vertically centered + trailing `14px` chevron (`chevron_down`), wrapped in `A11yElement::disabled(...)`.
- Inside right-aligned setting control slots, default width is **`px(220.)`** so vertical control edges stay aligned down the page.
- Option list opens via `OverlayHost` `popover` + `menu` (`radius_card()` `12px`, `modal_border()`, warm `popover_shadow`) + `menu_item` (`radius_control()` `8px`, `h(px(32.))`) with keyboard Up/Down/Home/End/Escape support.

### Settings Layout (`SettingSection` / `SettingRow`) and `ObjectCard`

- **Settings & Structured Lists**: Compose as `Page Header -> SettingSection -> SettingRow` separated by `h_divider(theme)` and `py(px(16.))`. **Never wrap individual setting rows in gray cards.**
  - `SettingRow`: left column `body Medium` title + `gap(px(2.))` + `helper` single-line or concise description (`muted()`); right column vertically centered fixed-width control slot (`SelectField` `220px`, `Button`, `Switch`).
- **Object Cards (`ObjectCard`)**: Use only for independent multi-attribute items (skills, connectors, library entries, home starter cards).
  - Shell: `radius_card()` (`12px`), `1px hairline()`, `p(px(12.))`, optional left `36x36` `radius_tile()` (`10px`) icon box, body column with title (`body Medium`) + max 2-line clamped description (`helper`), and optional trailing status/action slot, keeping equal row height across peers.
  - Top-flush card artwork/covers must carry `.rounded_t(theme.radius_card())` and `.overflow_hidden()`.
  - **Zero side-stripes**: Callouts, quote banners, and revision notices (`composer.rs`, feed, cards) use a full `1px hairline()` border plus leading icon, never `.border_l_2()` colored accent stripes.

### Scroll Areas, Page Columns, and Icons

- **Scrollable Viewports**: Wrap every scrollable container in `flowy_ui::scroll_area` or `flowy_ui::scroll_list_host` ([`crates/flowy-ui/src/scroll.rs`](crates/flowy-ui/src/scroll.rs)) with localized `a11y.scroll_*` labels (distinguished as `"滚动区"` / `"scroll area"`). Raw `.overflow_*_scroll()` or `.scrollbar_width(...)` outside `scroll.rs` is forbidden by [`scripts/check-docs-and-scroll.mjs`](scripts/check-docs-and-scroll.mjs).
- **Page Columns & Drawers**: Main stage uses `flex_1().min_w_0()` alongside fixed rails/drawers (`dock` `248px`, deliverables drawer `320-360px`); inner page content uses `w_full().max_w(PAGE_MAX_WIDTH).min_w_0()` inside horizontal `PAGE_INSET` (`24px`).
- **Icons**: Vendored local Lucide SVGs in [`crates/flowy-ui/src/icons.rs`](crates/flowy-ui/src/icons.rs) on a `12 / 14 / 16 / 20px` grid. Continuous spin and angle transitions use GPU `with_transformation` / `with_timed_transformation` with zero layout jitter.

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
10. **Windows UIA `InvokePattern` ban (`accesskit_consumer 0.38`)**: `gpui-pre 0.3.14` only wires `Click`/`Focus`/`Blur`. Adding `.aria_expanded(...)`, `.aria_toggled(...)`, `.aria_selected(...)`, `Role::MenuItemRadio`, or `Role::RadioButton` to clickable triggers causes `accesskit_consumer::Node::is_invocable()` to return false and breaks Windows UIA invocation. Keep clickable triggers, disclosure buttons, menu items, and nav rows on `interactive` / `Button` / `menu_item` (`Role::Button` / `Role::MenuItem`) and convey state visually; standard `Switch` / `Tabs` / `RadioGroup` live solely in `flowy-ui/src/controls.rs`. Keep element IDs stable across frames (never key focus identity on translated strings).

## Do's and Don'ts

**Do**

- Use `ResolvedTheme` tokens (`canvas`, `dock`, `card`, `soft`, `ink`, `muted`, `accent`, `focus_ring`, `hairline`, `control_border`, `modal_border`) and `flowy-ui` builders (`ModalShell`, `SplitModalShell`, `Button`, `TextField`, `TextAreaField`, `SearchField`, `SelectField`, `SettingSection`, `SettingRow`, `ObjectCard`, `h_divider`, `v_divider`, `scroll_area`).
- Keep `ActiveDialog` in the app layer as business owner and `OverlayHost` as presentation/focus owner.
- Use `scripts/dev-hotpatch.ps1` (Windows) or `scripts/dev-hotpatch.sh` (macOS) for live layout iteration, and verify tests with `window.draw(cx).clear(cx)` before reading `debug_bounds()` in `#[gpui::test]`.
- Keep all user-visible labels and `a11y.*` keys localized symmetrically in `crates/flowy-i18n/locales/`.
- Run `bun scripts/check-ui-contracts.mjs --self-test && bun scripts/check-ui-contracts.mjs`, `bun scripts/check-docs-and-scroll.mjs`, `cargo test -p flowy-ui` (without `--lib`), and dual-theme visual verification (`Light` and `Dark`, `900x640` and `1280x820`) before finalizing UI work.

**Don't**

- Don't reference or copy tokens from root `DESIGN.md` or root `PRODUCT.md`.
- Don't use pure `#000000`, pure `#ffffff`, legacy default blue `#174bb8` / `#a4c2ff` (blue `#2e68f5` is an explicit `Accent::Blue` user preference swatch only), or `.border_l_2()` colored side-stripes.
- Don't wrap every setting row or list item in equal gray cards, and don't hand-build `modal_layer` + `dialog` or raw `text_input` / `text_area` outside `flowy-ui`.
- Don't add `.aria_expanded(...)` or `Role::MenuItemRadio` to clickable UI controls, and don't call `.unwrap()` or unapproved wildcard `use ...::*;` in production Rust code.
- Don't hardcode `cx.set_reduce_motion(true)`, inline `Duration::from_millis(...)` in UI crates, bounce/overshoot curves (`damped_pop`), or fake `scrim_blur()` comments.
