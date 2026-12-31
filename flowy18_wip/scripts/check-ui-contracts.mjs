#!/usr/bin/env bun
/** GPUI UI, module-naming, and workspace source contracts. Run from any directory with Bun or Node. */
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import {
  formatProdFileSizeWarnings,
  inspectCrateLayerDag,
  inspectDesktopHotpatchDirectDeps,
  inspectGodStructSpread,
  inspectLegacyThemeRender,
  inspectProdFileSizeWarnings,
  inspectStaleArchitectureAllowlists,
  inspectTopLevelModPubSuper,
  inspectTypesRsSize,
  selfTestArchitectureGates,
} from "./lib/architecture-gates.mjs";
import {
  inspectModuleNaming,
  selfTestModuleNaming,
} from "./lib/module-naming.mjs";
import {
  closing,
  codeOnly,
  collectCrateProductionSources,
  resolveTestOnlyPaths,
  scanProduction,
  stripTestCode,
} from "./lib/rust-scan.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

// Illustration/media surfaces intentionally retain authored asset colors.
// New ordinary UI colors belong in ResolvedTheme, never in this allowlist.
const authoredColors = new Map([
  ["flowy-app/src/app/settings/invite_view.rs", new Set(["envelope"])],
  // Fixed skill hero artwork; action controls and marks in the same file must
  // still use theme tokens and shared interaction primitives.
  ["flowy-app/src/app/skills/detail_views.rs", new Set(["skill_hero"])],
]);

const rawEditorOwnerPaths = new Set([
  "flowy-ui/src/components/form_controls/editors.rs",
  "flowy-ui/src/components/form_controls/rich_textarea.rs",
  "flowy-ui/src/components/form_controls/text_fields.rs",
]);

// Shrink-only allowlist of legacy raw text_input(...) / text_area(...) calls
// outside flowy-ui/src/components/form_controls/{editors,rich_textarea,text_fields}.rs. Only the invisible OTP overlay in auth/view.rs
// remains; all other call sites must stay at 0.
const rawTextEditorAllowlist = new Map([
  ["flowy-app/src/app/auth/view.rs", 1],
]);

// Shrink-only allowlist of legacy non-test window.viewport_size() calls across
// UI crates. Prefer flex layout or PrepaintBounds; only popover_with_placement
// in flowy-ui/src/components/overlays/popover.rs remains (1 entry).
const viewportSizeAllowlist = new Map([
  ["flowy-ui/src/components/overlays/popover.rs", 1],
]);

// flowy-ui primitives that own non-Button ARIA state (Switch/RadioGroup/Tabs/
// SegmentedControl/TopBarTab). Ordinary clickable triggers must stay Button.
const ariaStateOwnerPaths = new Set([
  "flowy-ui/src/components/form_controls/selection.rs",
  "flowy-ui/src/components/segmented_tabs.rs",
  "flowy-ui/src/window/top_bar.rs",
]);

// Shrink-only allowlist of legacy non-Button Tab/CheckBox ARIA state calls
// outside flowy-ui's selection/tab owners above (0 new sites permitted).
const ariaStateLegacyAllowlist = new Map([
  ["flowy-app/src/app/personalization/page_view.rs", 1],
  ["flowy-studio/src/feed/cards.rs", 1],
]);

// Single verified re-entrant lease fallback in `ensure_shell_main_window`
// (liveness is already checked via `cx.windows()`; `Err` defers activation).
// All other `window.update(...).is_ok()` calls in flowy-app/src/ are forbidden.
const windowUpdateIsOkAllowlist = new Map([
  ["flowy-app/src/app/bootstrap.rs", 1],
]);

function functions(code) {
  const ranges = [];
  for (const match of code.matchAll(/\bfn\s+(\w+)/g)) {
    const openParen = code.indexOf("(", match.index + match[0].length);
    if (openParen < 0) continue;
    const afterParams = closing(code, openParen) + 1;
    let brace = -1;
    let depth = 0;
    for (let i = afterParams; i < code.length; i++) {
      const ch = code[i];
      if (ch === "(" || ch === "[" || ch === "<") depth++;
      else if (ch === ">" && code[i - 1] === "-") continue;
      else if ((ch === ")" || ch === "]" || ch === ">") && depth > 0) depth--;
      else if (depth === 0) {
        if (ch === ";") break;
        if (ch === "{") {
          brace = i;
          break;
        }
      }
    }
    if (brace >= 0) ranges.push({ name: match[1], start: brace, end: closing(code, brace) });
  }
  return ranges;
}

/** Scan only each div's own fluent chain, not nested children or closures. */
function rawClickableDivs(source, code) {
  const results = [];
  for (const match of code.matchAll(/\bdiv\s*\(\s*\)/g)) {
    let cursor = match.index + match[0].length;
    let id; let clicked = false;
    while (cursor < code.length) {
      const method = code.slice(cursor).match(/^\s*\.\s*(\w+)\s*\(/);
      if (!method) break;
      const open = cursor + method[0].lastIndexOf("(");
      const end = closing(code, open);
      if (method[1] === "id") id = source.slice(open + 1, end).trim().match(/^"([^"\n]+)"$/)?.[1];
      if (method[1] === "on_click") clicked = true;
      cursor = end + 1;
    }
    if (clicked) results.push({ offset: match.index, id });
  }
  return results;
}

const wildcardBarrelFiles = new Set([
  "flowy-app/src/lib.rs",
  "flowy-studio/src/motion.rs",
  "flowy-ui/src/lib.rs",
]);

const ARIA_STATE_RE = /\.\s*aria_toggled\s*\(|\.\s*aria_selected\s*\(|\bRole::RadioButton\b/g;

function countWindowUpdateIsOk(code) {
  const offsets = [];
  for (const match of code.matchAll(/\bwindow\s*\.\s*update\s*\(/g)) {
    const open = match.index + match[0].length - 1;
    const close = closing(code, open);
    if (/^\s*\.\s*is_ok\s*\(\s*\)/.test(code.slice(close + 1))) {
      offsets.push(match.index);
    }
  }
  return offsets;
}

function countRawTextEditors(code) {
  let count = 0;
  for (const match of code.matchAll(/\btext_(?:input|area)\s*\(/g)) {
    const before = code.slice(Math.max(0, match.index - 8), match.index);
    if (/(?:\bfn\s+|\.\s*)$/.test(before)) continue;
    count++;
  }
  return count;
}

function inspect(path, source, prepared) {
  // Production code only. Fixtures in #[cfg(test)] items are deliberately
  // isolated from runtime contracts and are checked by Cargo instead.
  return scanProduction(path, source, (production, code, add) => {
    const ui = path.startsWith("flowy-ui/");
    const ranges = functions(code);
    if (ui) {
      for (const match of code.matchAll(/\bstatic\s+(?:mut\s+)?(?:DARK|ACCENT|DENSITY)\b|\bAtomic(?:Bool|U8)\b/g)) add(match.index, "theme state must belong to the window, not a process global");
    }
    if (path.startsWith("flowy-app/src/")) {
      for (const match of code.matchAll(/\b(?:std::)?thread::spawn\s*\(|\buse\s+[^;]*\bstd::thread::(?:spawn\b|\{[^;]*\bspawn\b)/g)) {
        add(match.index, "bare std::thread::spawn in flowy-app is forbidden; use app/runtime/background_worker.rs (spawn_one_shot / spawn_stream)");
      }
      const updateIsOkOffsets = countWindowUpdateIsOk(code);
      const allowedUpdateIsOk = windowUpdateIsOkAllowlist.get(path) ?? 0;
      if (updateIsOkOffsets.length > allowedUpdateIsOk) {
        for (const offset of updateIsOkOffsets.slice(allowedUpdateIsOk)) {
          add(
            offset,
            `window.update(...).is_ok() liveness probing exceeds baseline (${updateIsOkOffsets.length} > ${allowedUpdateIsOk}); check cx.windows() instead`,
          );
        }
      }
    }
    for (const match of code.matchAll(/\b(?:theme|flowy_ui)::(?:install|canvas|dock|card|ink|muted|line|soft|composer|on_composer|composer_muted|danger|on_ink|accent|fill|on_fill|space|swatch|scrim|scrim_blur|modal_radius|modal_size)\s*\(/g)) add(match.index, "read the explicit ResolvedTheme snapshot instead of a legacy global token");
    for (const match of code.matchAll(/\bcredits\s*:\s*2_?500\b|\bDAILY_GRANT\b/g)) add(match.index, "production credits must come from CreditsViewState, never a fabricated default or split");
    for (const match of code.matchAll(/\bRole::MenuItemRadio\b/g)) add(match.index, "Role::MenuItemRadio strips Windows UIA InvokePattern; keep clickable controls as Button");
    for (const match of code.matchAll(/\.\s*set_reduce_motion\s*\(\s*true\s*\)/g)) add(match.index, "hardcoding set_reduce_motion(true) in production is forbidden; drive from MotionPolicy");
    for (const match of code.matchAll(/\bKeyBinding::new\s*\(/g)) {
      const open = match.index + match[0].length - 1;
      const close = closing(code, open);
      const firstStart = skipTrivia(production, open + 1, close);
      const parsed = parseRustStringLiteral(production, firstStart, close);
      if (parsed && /\bsecondary-/.test(parsed.value)) {
        add(match.index, "KeyBinding::new(\"secondary-...\") panics in gpui-pre (os: None); use KeyBinding::load instead");
      }
    }
    for (const match of code.matchAll(/\bgpui_kit::component::(?:chart\b|\{[^;]*\bchart\b)/g)) {
      add(match.index, "gpui_kit::component::chart reads global Theme::global(cx); compose stateless gpui_kit::base::plot primitives with ResolvedTheme");
    }
    for (const match of code.matchAll(/(?<![\w])Theme::global\s*\(/g)) {
      add(match.index, "Theme::global(cx) breaks window-scoped themes and headless #[gpui::test]; read cx.theme() / ResolvedTheme instead");
    }
    if (!ariaStateOwnerPaths.has(path)) {
      const ariaMatches = [...code.matchAll(ARIA_STATE_RE)];
      const allowedAria = ariaStateLegacyAllowlist.get(path) ?? 0;
      if (ariaMatches.length > allowedAria) {
        for (const match of ariaMatches.slice(allowedAria)) {
          add(
            match.index,
            `${match[0].trim()} outside flowy-ui selection/tab owners strips Windows UIA InvokePattern; keep clickable controls as Button or use flowy_ui::{Switch, RadioGroup, Tabs, SegmentedControl, TopBarTab}`,
          );
        }
      }
    }
    for (const range of ranges) {
      if (range.name !== "paint") continue;
      const body = code.slice(range.start, range.end);
      for (const match of body.matchAll(/\bwindow\s*\.\s*refresh\s*\(\s*\)/g)) {
        add(range.start + match.index, "calling window.refresh() inside fn paint() causes infinite redraw loops");
      }
    }

    for (const match of code.matchAll(/\b(?:Animation::new|TimedTransformation::rotation)\s*\(/g)) {
      const open = match.index + match[0].length - 1;
      const close = closing(code, open);
      const args = code.slice(open + 1, close);
      if (/\bDuration::(?:from_(?:millis|secs|secs_f32|secs_f64|micros|nanos)|new)\s*\(/.test(args)) {
        add(
          match.index,
          "inline Duration::from_*/new inside Animation/TimedTransformation is forbidden; use flowy_ui::motion constants",
        );
      }
    }

    if (!rawEditorOwnerPaths.has(path)) {
      const rawEditorMatches = [];
      for (const match of code.matchAll(/\btext_(?:input|area)\s*\(/g)) {
        const before = code.slice(Math.max(0, match.index - 8), match.index);
        if (/(?:\bfn\s+|\.\s*)$/.test(before)) continue;
        rawEditorMatches.push({ offset: match.index, name: match[0].replace(/\s*\($/, "") });
      }
      const allowedRawEditors = rawTextEditorAllowlist.get(path) ?? 0;
      if (rawEditorMatches.length > allowedRawEditors) {
        for (const item of rawEditorMatches.slice(allowedRawEditors)) {
          add(
            item.offset,
            `raw ${item.name}() call exceeds baseline (${rawEditorMatches.length} > ${allowedRawEditors}); use flowy_ui::{TextField, TextAreaField, RichTextarea, SearchField, text_area_with_padding}`,
          );
        }
      }
    }

    for (const match of code.matchAll(/\.\s*(?:token|with_renderer)\s*\(/g)) {
      const open = match.index + match[0].length - 1;
      const close = closing(code, open);
      const body = code.slice(open + 1, close);
      if (/\bRole::Button\b|\.\s*role\s*\(\s*(?:[\w:]+::)?Button\b|\binteractive\s*\(|\bbutton\s*\(|\b(?:Icon)?Button::/.test(body)) {
        add(
          match.index,
          "inline token renderer must stay purely visual; gpui-base already attaches Role::Button + AccessibleAction::Click",
        );
      }
    }

    if (path !== "flowy-ui/src/tokens/typeface.rs") {
      for (const match of code.matchAll(/\b(?:gpui::)?Font\s*::\s*default\s*\(\s*\)|<\s*(?:(?:::)?gpui::)?Font\s+as\s+(?:(?:::)?(?:core|std)::default::)?Default\s*>\s*::\s*default\s*\(\s*\)/g)) {
        add(
          match.index,
          "use flowy_ui::{ui_font, ui_font_for_locale} instead of Font::default()",
        );
      }
      for (const match of code.matchAll(/\.\s*font_family\s*\(/g)) {
        const open = match.index + match[0].length - 1;
        const close = closing(code, open);
        const arg = production
          .slice(open + 1, close)
          .replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*/g, "")
          .replace(/\bcfg!\s*\([^)]*\)/g, "");
        if (/(?:r#*)?"/.test(arg)) {
          add(
            match.index,
            "hardcoded font family literal outside flowy-ui/src/tokens/typeface.rs is forbidden; use flowy_ui::{ui_font, ui_font_for_locale, mono_font}",
          );
        }
      }
    }

    const viewportMatches = [...code.matchAll(/\.\s*viewport_size\s*\(/g)];
    const allowedViewport = viewportSizeAllowlist.get(path) ?? 0;
    if (viewportMatches.length > allowedViewport) {
      for (const match of viewportMatches.slice(allowedViewport)) {
        add(
          match.index,
          `non-test .viewport_size() exceeds baseline (${viewportMatches.length} > ${allowedViewport}); use flex layout or PrepaintBounds`,
        );
      }
    }

    if (!ui) {
      for (const match of code.matchAll(/\b(?:modal_layer|dialog)\s*\(/g)) {
        const before = code.slice(Math.max(0, match.index - 8), match.index);
        if (/(?:\bfn\s+|\.\s*)$/.test(before)) continue;
        const name = match[0].replace(/\s*\($/, "");
        add(
          match.index,
          `direct ${name}() outside flowy-ui is forbidden; use flowy_ui::{ModalShell, SplitModalShell}`,
        );
      }
      for (const match of code.matchAll(/\.\s*(scrim|scrim_over_blur)\s*\(/g)) {
        add(
          match.index,
          `direct .${match[1]}() outside flowy-ui is forbidden; use flowy_ui::{ModalShell, SplitModalShell}`,
        );
      }
      for (const match of code.matchAll(/\b(?:rgb|rgba)\s*\(/g)) {
        const name = ranges.find(range => range.start <= match.index && range.end >= match.index)?.name;
        if (!authoredColors.get(path)?.has(name)) add(match.index, "raw UI color outside an explicitly named illustration/media function");
      }
      for (const item of rawClickableDivs(production, code)) {
        add(item.offset, `operation controls must use flowy_ui primitives (raw div id=${item.id ?? "dynamic/absent"})`);
      }
      for (const range of ranges) {
        const body = code.slice(range.start, range.end);
        if (/menu|flyout|popover|model_info|credit_card/.test(range.name) && /\.absolute\s*\(/.test(body) && /\.(?:top|left|right|bottom)\s*\(\s*px\s*\(/.test(body)) add(range.start, "floating menus must use measured anchors, not fixed page coordinates");
      }
    }
  }, prepared);
}

/** Bidirectional shrink-only enforcement for UI contract allowlists (fails when actual < allowed). */
function inspectStaleUiAllowlists(
  workspaceSources,
  allowlists = {
    rawTextEditors: rawTextEditorAllowlist,
    viewportSize: viewportSizeAllowlist,
    authoredColors,
    ariaStateLegacy: ariaStateLegacyAllowlist,
    windowUpdateIsOk: windowUpdateIsOkAllowlist,
  },
) {
  const byPath = new Map(workspaceSources.map(entry => [entry.relPath.replaceAll("\\", "/"), entry]));
  const codeFor = (entry) => {
    const production = entry.prepared?.production ?? stripTestCode(entry.source);
    return entry.prepared ? (entry.prepared.code ??= codeOnly(production)) : codeOnly(production);
  };
  const issues = [];

  for (const [allowPath, allowed] of allowlists.rawTextEditors ?? []) {
    const entry = byPath.get(allowPath);
    if (!entry) {
      issues.push(`${allowPath}: stale entry in rawTextEditorAllowlist (file no longer exists) — remove it from scripts/check-ui-contracts.mjs`);
      continue;
    }
    const actual = countRawTextEditors(codeFor(entry));
    if (actual < allowed) {
      issues.push(`${allowPath}: stale entry in rawTextEditorAllowlist (actual ${actual} < allowed ${allowed}) — shrink or remove it in scripts/check-ui-contracts.mjs`);
    }
  }

  for (const [allowPath, allowed] of allowlists.viewportSize ?? []) {
    const entry = byPath.get(allowPath);
    if (!entry) {
      issues.push(`${allowPath}: stale entry in viewportSizeAllowlist (file no longer exists) — remove it from scripts/check-ui-contracts.mjs`);
      continue;
    }
    const actual = [...codeFor(entry).matchAll(/\.\s*viewport_size\s*\(/g)].length;
    if (actual < allowed) {
      issues.push(`${allowPath}: stale entry in viewportSizeAllowlist (actual ${actual} < allowed ${allowed}) — shrink or remove it in scripts/check-ui-contracts.mjs`);
    }
  }

  for (const [allowPath, allowed] of allowlists.ariaStateLegacy ?? []) {
    const entry = byPath.get(allowPath);
    if (!entry) {
      issues.push(`${allowPath}: stale entry in ariaStateLegacyAllowlist (file no longer exists) — remove it from scripts/check-ui-contracts.mjs`);
      continue;
    }
    const actual = [...codeFor(entry).matchAll(ARIA_STATE_RE)].length;
    if (actual < allowed) {
      issues.push(`${allowPath}: stale entry in ariaStateLegacyAllowlist (actual ${actual} < allowed ${allowed}) — shrink or remove it in scripts/check-ui-contracts.mjs`);
    }
  }

  for (const [allowPath, allowed] of allowlists.windowUpdateIsOk ?? []) {
    const entry = byPath.get(allowPath);
    if (!entry) {
      issues.push(`${allowPath}: stale entry in windowUpdateIsOkAllowlist (file no longer exists) — remove it from scripts/check-ui-contracts.mjs`);
      continue;
    }
    const actual = countWindowUpdateIsOk(codeFor(entry)).length;
    if (actual < allowed) {
      issues.push(`${allowPath}: stale entry in windowUpdateIsOkAllowlist (actual ${actual} < allowed ${allowed}) — shrink or remove it in scripts/check-ui-contracts.mjs`);
    }
  }

  for (const [allowPath, fnNames] of allowlists.authoredColors ?? []) {
    const entry = byPath.get(allowPath);
    if (!entry) {
      issues.push(`${allowPath}: stale entry in authoredColors (file no longer exists) — remove it from scripts/check-ui-contracts.mjs`);
      continue;
    }
    const code = codeFor(entry);
    const ranges = functions(code);
    for (const fnName of fnNames) {
      const hasColor = ranges.some(
        range => range.name === fnName && /\b(?:rgb|rgba)\s*\(/.test(code.slice(range.start, range.end)),
      );
      if (!hasColor) {
        issues.push(`${allowPath}: stale entry '${fnName}' in authoredColors (0 rgb/rgba calls in production) — remove it from scripts/check-ui-contracts.mjs`);
      }
    }
  }

  return issues;
}

/** Check if a private `use` target only globs an approved prelude (`gpui`, `flowy_ui`, or `flowy-ui`'s `crate::prelude::*`). */
function isAllowedPreludeGlob(normalizedPath, normalizedTarget) {
  const allowedRoots = normalizedPath.startsWith("flowy-ui/")
    ? ["gpui", "flowy_ui", "crate"]
    : ["gpui", "flowy_ui"];
  for (const root of allowedRoots) {
    if (normalizedTarget === `${root}::prelude::*`) return true;
    const prefix = `${root}::{`;
    if (normalizedTarget.startsWith(prefix) && normalizedTarget.endsWith("}")) {
      const inner = normalizedTarget.slice(prefix.length, -1);
      const items = splitTopLevel(inner);
      if (items.every(item => item === "prelude::*" || !item.includes("*"))) {
        return true;
      }
    }
  }
  return false;
}

/** Guard all active crates' production `src/` against unapproved wildcard imports. */
function inspectWildcards(path, source, prepared) {
  const normalizedPath = path.replaceAll("\\", "/");
  return scanProduction(normalizedPath, source, (_production, code, add) => {
    for (const match of code.matchAll(/\b(?:(pub(?:\s*\([^)]*\))?)\s+)?use\s+([^;]+);/g)) {
      const [, pubVis, target] = match;
      if (!/\*/.test(target)) continue;
      const normalized = target.replace(/\s+/g, "");
      if (!pubVis && isAllowedPreludeGlob(normalizedPath, normalized)) continue;
      if (pubVis === "pub" && wildcardBarrelFiles.has(normalizedPath)) continue;
      add(match.index, `avoid wildcard glob imports (${target.trim()}) in production modules`);
    }
  }, prepared);
}

/** Guard all active crates' production `src/` against `.unwrap()` panics. */
function inspectUnwraps(path, source, prepared) {
  return scanProduction(path, source, (_production, code, add) => {
    for (const match of code.matchAll(/\.\s*unwrap\s*\(/g)) {
      add(match.index, "production code must handle errors instead of calling .unwrap()");
    }
  }, prepared);
}

const RAW_STD_FS_FNS = new Set([
  "read",
  "read_to_string",
  "write",
  "metadata",
  "symlink_metadata",
  "read_dir",
  "read_link",
  "canonicalize",
  "exists",
  "create_dir",
  "create_dir_all",
  "remove_file",
  "remove_dir",
  "remove_dir_all",
  "rename",
  "copy",
  "hard_link",
  "set_permissions",
]);
const RAW_STD_FS_FN_PATTERN = [...RAW_STD_FS_FNS].join("|");
const RAW_STD_FS_EXEMPT_PATHS = new Set([
  "flowy-core/src/fs.rs",
  "flowy-core/src/persistence.rs",
]);
const RAW_STD_FS_REMEDIATION =
  "use flowy_core::fs (or flowy_core::persistence::atomic_write_durable for persistent state) so Windows >260-char paths go through windows_extended_path";

function expandStdFsUseTree(prefix, tree, out) {
  const clean = tree.trim();
  if (!clean) return;
  const brace = clean.indexOf("{");
  if (brace >= 0) {
    const close = closing(clean, brace);
    const head = clean.slice(0, brace).replace(/\s+/g, "").replace(/^::/, "").replace(/::$/, "");
    const nextPrefix = head ? (prefix ? `${prefix}::${head}` : head) : prefix;
    for (const part of splitTopLevel(clean.slice(brace + 1, close))) {
      expandStdFsUseTree(nextPrefix, part, out);
    }
    return;
  }
  const asMatch = clean.match(/^(.+?)\s+as\s+(\w+)$/);
  const pathPart = (asMatch ? asMatch[1] : clean).replace(/\s+/g, "").replace(/^::/, "");
  const alias = asMatch ? asMatch[2] : null;
  if (alias === "_") return;
  const full = pathPart === "self"
    ? prefix
    : (prefix ? `${prefix}::${pathPart}` : pathPart);
  if (full) out.push({ full, alias });
}

/** Scan a fluent `.method(...)` chain starting at `startCursor`, returning the offset of `targetMethod` or -1. */
function findFluentMethodCall(code, startCursor, targetMethod) {
  let cursor = startCursor;
  while (cursor < code.length) {
    const method = code.slice(cursor).match(/^\s*\.\s*(\w+)\s*\(/);
    if (!method) return -1;
    if (method[1] === targetMethod) {
      return cursor + method[0].indexOf(targetMethod);
    }
    const openParen = cursor + method[0].lastIndexOf("(");
    const closeParen = closing(code, openParen);
    if (closeParen < openParen) return -1;
    cursor = closeParen + 1;
  }
  return -1;
}

function scanOpenOptionsVarUsage(code, scopeStart, scopeEnd, varName, add, reportedOffsets) {
  const scope = code.slice(scopeStart, scopeEnd);
  const identRe = new RegExp(`\\b${varName}\\b`, "g");
  for (const useMatch of scope.matchAll(identRe)) {
    const absIdx = scopeStart + useMatch.index;
    const before = code.slice(Math.max(0, absIdx - 4), absIdx).trimEnd();
    if (before.endsWith(".") || before.endsWith("::")) continue;
    const openOffset = findFluentMethodCall(code, absIdx + useMatch[0].length, "open");
    if (openOffset >= 0 && !reportedOffsets.has(openOffset)) {
      reportedOffsets.add(openOffset);
      add(
        openOffset,
        `forbidden raw \`${varName}...open(...)\` on OpenOptions — use flowy_core::fs::open_with`,
      );
    }
  }
}

function findFnParamOpenParen(code, start) {
  let i = start;
  while (i < code.length && /\s/.test(code[i])) i++;
  if (code[i] === "<") {
    let depth = 0;
    for (; i < code.length; i++) {
      if (code[i] === "<") depth++;
      else if (code[i] === ">") {
        depth--;
        if (depth === 0) {
          i++;
          break;
        }
      }
    }
    while (i < code.length && /\s/.test(code[i])) i++;
  }
  return code[i] === "(" ? i : -1;
}

function findFnBodyBrace(code, afterParams) {
  let depth = 0;
  for (let i = afterParams; i < code.length; i++) {
    const ch = code[i];
    if (ch === "(" || ch === "[" || ch === "<") depth++;
    else if (ch === ">" && code[i - 1] === "-") continue;
    else if ((ch === ")" || ch === "]" || ch === ">") && depth > 0) depth--;
    else if (depth === 0) {
      if (ch === ";") return -1;
      if (ch === "{") return i;
    }
  }
  return -1;
}

/** Guard all active crates' production `src/` against raw `std::fs` path I/O outside `flowy-core/src/{fs,persistence}.rs`. */
function inspectRawStdFs(path, source, prepared) {
  const normalizedPath = path.replaceAll("\\", "/");
  if (RAW_STD_FS_EXEMPT_PATHS.has(normalizedPath)) return [];
  return scanProduction(normalizedPath, source, (_production, code, add) => {
    const useSpans = [];
    const parsedUses = [];
    const stdAliases = new Set(["std"]);
    const stdFsAliases = new Set();
    const tokioFsAliases = new Set();
    const fileAliases = new Set(["File"]);
    const openOptionsAliases = new Set(["OpenOptions"]);
    let hasStdFileImport = false;
    let hasTokioFileImport = false;
    let hasStdOpenOptionsImport = false;
    let hasTokioOpenOptionsImport = false;

    for (const match of code.matchAll(/\buse\s+([^;]+);/g)) {
      useSpans.push([match.index, match.index + match[0].length]);
      const entries = [];
      expandStdFsUseTree("", match[1], entries);
      parsedUses.push({ index: match.index, entries });
      for (const { full, alias } of entries) {
        if (full === "std" && alias) {
          stdAliases.add(alias);
        }
      }
    }

    const stripStdPrefix = (fullPath) => {
      for (const sa of stdAliases) {
        if (fullPath.startsWith(`${sa}::`)) return fullPath.slice(sa.length + 2);
      }
      return null;
    };

    for (const { index, entries } of parsedUses) {
      for (const { full, alias } of entries) {
        const stdRel = stripStdPrefix(full);
        if (stdRel === "fs" || stdRel === "fs::*") {
          add(index, `forbidden raw \`${full}\` import — ${RAW_STD_FS_REMEDIATION}`);
          stdFsAliases.add(alias ?? "fs");
        } else if (stdRel?.startsWith("fs::")) {
          const item = stdRel.slice("fs::".length);
          if (RAW_STD_FS_FNS.has(item)) {
            add(index, `forbidden raw \`${full}\` import — ${RAW_STD_FS_REMEDIATION}`);
          } else if (item === "File") {
            if (alias) fileAliases.add(alias);
            else hasStdFileImport = true;
          } else if (item === "OpenOptions") {
            if (alias) openOptionsAliases.add(alias);
            else hasStdOpenOptionsImport = true;
          }
        } else if (full === "tokio::fs") {
          tokioFsAliases.add(alias ?? "fs");
        } else if (full === "tokio::fs::*") {
          hasTokioFileImport = true;
          hasTokioOpenOptionsImport = true;
        } else if (full === "tokio::fs::File" && !alias) {
          hasTokioFileImport = true;
        } else if (full === "tokio::fs::OpenOptions" && !alias) {
          hasTokioOpenOptionsImport = true;
        }
      }
    }

    const inUseSpan = (offset) => useSpans.some(([start, end]) => offset >= start && offset < end);
    const stdAliasPattern = [...stdAliases].join("|");
    const pureTokioFsAliases = [...tokioFsAliases].filter(a => !stdFsAliases.has(a));
    const unqualifiedFileIsTokio = hasTokioFileImport && !hasStdFileImport;
    const unqualifiedOoIsTokio = hasTokioOpenOptionsImport && !hasStdOpenOptionsImport;

    const stdFsQualRe = stdFsAliases.size > 0
      ? new RegExp(`(?:^|[^\\w:])(?:(?:::)?(?:${stdAliasPattern})\\s*::\\s*fs|${[...stdFsAliases].join("|")})\\s*::\\s*$`)
      : new RegExp(`(?:^|[^\\w:])(?:::)?(?:${stdAliasPattern})\\s*::\\s*fs\\s*::\\s*$`);
    const tokioFsQualRe = pureTokioFsAliases.length > 0
      ? new RegExp(`(?:^|[^\\w:])(?:(?:::)?tokio\\s*::\\s*fs|${pureTokioFsAliases.join("|")})\\s*::\\s*$`)
      : /(?:^|[^\w:])(?:::)?tokio\s*::\s*fs\s*::\s*$/;

    const isAllowedTokioType = (before, typeName, baseName, unqualifiedIsTokio) => {
      if (tokioFsQualRe.test(before)) return true;
      if (stdFsQualRe.test(before)) return false;
      if (typeName === baseName && unqualifiedIsTokio && !/::\s*$/.test(before)) return true;
      return false;
    };

    const directRe = new RegExp(`(?:::)?\\b(${stdAliasPattern})\\s*::\\s*fs\\s*::\\s*(${RAW_STD_FS_FN_PATTERN})\\b`, "g");
    for (const match of code.matchAll(directRe)) {
      if (inUseSpan(match.index)) continue;
      add(match.index, `forbidden raw \`${match[1]}::fs::${match[2]}\` — ${RAW_STD_FS_REMEDIATION}`);
    }

    for (const alias of stdFsAliases) {
      const aliasRe = new RegExp(`\\b${alias}\\s*::\\s*(${RAW_STD_FS_FN_PATTERN})\\s*\\(`, "g");
      for (const match of code.matchAll(aliasRe)) {
        const before = code.slice(Math.max(0, match.index - 4), match.index);
        if (/::\s*$/.test(before)) continue;
        add(match.index, `forbidden raw \`${alias}::${match[1]}\` (imported from std::fs) — ${RAW_STD_FS_REMEDIATION}`);
      }
    }

    const fileAliasPattern = [...fileAliases].join("|");
    const fileMethodRe = new RegExp(`\\b(${fileAliasPattern})\\s*::\\s*(open|create|create_new|options)\\s*\\(`, "g");
    for (const match of code.matchAll(fileMethodRe)) {
      const before = code.slice(Math.max(0, match.index - 40), match.index);
      if (isAllowedTokioType(before, match[1], "File", unqualifiedFileIsTokio)) continue;
      add(match.index, `forbidden raw \`${match[1]}::${match[2]}\` — ${RAW_STD_FS_REMEDIATION}`);
    }

    const ooAliasPattern = [...openOptionsAliases].join("|");
    const ooUfcsRe = new RegExp(`\\b(${ooAliasPattern})\\s*::\\s*open\\s*\\(`, "g");
    for (const match of code.matchAll(ooUfcsRe)) {
      const before = code.slice(Math.max(0, match.index - 40), match.index);
      if (isAllowedTokioType(before, match[1], "OpenOptions", unqualifiedOoIsTokio)) continue;
      add(match.index, `forbidden raw \`${match[1]}::open\` — use flowy_core::fs::open_with (or flowy_core::persistence::atomic_write_durable)`);
    }

    const reportedOpenOffsets = new Set();
    const ooNewRe = new RegExp(`\\b(${ooAliasPattern})\\s*::\\s*new\\s*\\(\\s*\\)`, "g");
    for (const match of code.matchAll(ooNewRe)) {
      const before = code.slice(Math.max(0, match.index - 40), match.index);
      if (isAllowedTokioType(before, match[1], "OpenOptions", unqualifiedOoIsTokio)) continue;
      const openOffset = findFluentMethodCall(code, match.index + match[0].length, "open");
      if (openOffset >= 0 && !reportedOpenOffsets.has(openOffset)) {
        reportedOpenOffsets.add(openOffset);
        add(
          openOffset,
          `forbidden raw \`${match[1]}::new()...open(...)\` — use flowy_core::fs::open_with (or flowy_core::persistence::atomic_write_durable)`,
        );
      }
    }

    const ooVarRe = new RegExp(
      `\\blet\\s+(?:mut\\s+)?(\\w+)\\s*(?::[^=;]+)?=\\s*(?:&\\s*(?:mut\\s+)?)?((?:::)?(?:\\w+\\s*::\\s*)*)(${ooAliasPattern})\\s*::\\s*new\\s*\\(`,
      "g",
    );
    for (const match of code.matchAll(ooVarRe)) {
      const [, varName, qual, typeName] = match;
      if (qual) {
        if (!stdFsQualRe.test(qual)) continue;
      } else if (isAllowedTokioType("", typeName, "OpenOptions", unqualifiedOoIsTokio)) {
        continue;
      }
      let depth = 0;
      let end = code.length;
      const scopeStart = match.index + match[0].length;
      for (let i = scopeStart; i < code.length; i++) {
        if (code[i] === "{") depth++;
        else if (code[i] === "}") {
          if (depth === 0) {
            end = i;
            break;
          }
          depth--;
        }
      }
      scanOpenOptionsVarUsage(code, scopeStart, end, varName, add, reportedOpenOffsets);
    }

    const ooParamTypeRe = new RegExp(
      `^(?:&\\s*(?:'\\w+\\s+)?(?:mut\\s+)?)?((?:::)?(?:\\w+\\s*::\\s*)*)(${ooAliasPattern})$`,
    );
    for (const fnMatch of code.matchAll(/\bfn\s+\w+/g)) {
      const openParen = findFnParamOpenParen(code, fnMatch.index + fnMatch[0].length);
      if (openParen < 0) continue;
      const closeParen = closing(code, openParen);
      if (closeParen < openParen) continue;
      const bodyBrace = findFnBodyBrace(code, closeParen + 1);
      if (bodyBrace < 0) continue;
      const bodyEnd = closing(code, bodyBrace);
      if (bodyEnd < bodyBrace) continue;
      const paramsText = code.slice(openParen + 1, closeParen);
      for (const rawParam of splitTopLevel(paramsText)) {
        const colon = rawParam.indexOf(":");
        if (colon < 0) continue;
        const paramName = rawParam.slice(0, colon).trim().match(/^(?:mut\s+)?(\w+)$/)?.[1];
        if (!paramName || paramName === "self") continue;
        const typeMatch = rawParam.slice(colon + 1).trim().match(ooParamTypeRe);
        if (!typeMatch) continue;
        const [, qual, typeName] = typeMatch;
        if (qual) {
          if (!stdFsQualRe.test(qual)) continue;
        } else if (isAllowedTokioType("", typeName, "OpenOptions", unqualifiedOoIsTokio)) {
          continue;
        }
        scanOpenOptionsVarUsage(code, bodyBrace + 1, bodyEnd, paramName, add, reportedOpenOffsets);
      }
    }
  }, prepared);
}

const RAW_REQWEST_EXEMPT_PREFIX = "flowy-net/src/";
const RAW_REQWEST_REMEDIATION =
  "configure outbound HTTP clients via flowy_net::configure / configure_async (or flowy_net::blocking_client / async_client) so OS proxy settings apply uniformly";
const FLOWY_NET_CONFIG_FNS = new Set([
  "configure",
  "configure_async",
  "apply_proxy",
  "apply_proxy_async",
]);

/** Guard all non-`flowy-net` production `src/` against bypassing `flowy_net` when constructing `reqwest` clients. */
function inspectRawReqwestClient(path, source, prepared) {
  const normalizedPath = path.replaceAll("\\", "/");
  if (normalizedPath.startsWith(RAW_REQWEST_EXEMPT_PREFIX)) return [];
  return scanProduction(normalizedPath, source, (_production, code, add) => {
    const useSpans = [];
    const reqwestAliases = new Set(["reqwest"]);
    const blockingAliases = new Set();
    const clientAliases = new Set();
    const builderAliases = new Set();
    const flowyNetAliases = new Set(["flowy_net"]);
    const configureFnAliases = new Set();

    for (const match of code.matchAll(/\buse\s+([^;]+);/g)) {
      useSpans.push([match.index, match.index + match[0].length]);
      const entries = [];
      expandStdFsUseTree("", match[1], entries);
      for (const { full, alias } of entries) {
        if (full === "reqwest") {
          if (alias) reqwestAliases.add(alias);
          continue;
        }
        if (full === "flowy_net") {
          if (alias) flowyNetAliases.add(alias);
          continue;
        }
        const flowyNetRel = [...flowyNetAliases]
          .map(prefix => (full.startsWith(`${prefix}::`) ? full.slice(prefix.length + 2) : null))
          .find(Boolean);
        if (flowyNetRel) {
          if (flowyNetRel === "*") {
            for (const fn of FLOWY_NET_CONFIG_FNS) configureFnAliases.add(fn);
          } else if (FLOWY_NET_CONFIG_FNS.has(flowyNetRel)) {
            configureFnAliases.add(alias ?? flowyNetRel);
          }
          continue;
        }
        const reqwestRel = [...reqwestAliases]
          .map(prefix => (full.startsWith(`${prefix}::`) ? full.slice(prefix.length + 2) : null))
          .find(Boolean);
        if (!reqwestRel) continue;
        if (reqwestRel === "blocking") {
          blockingAliases.add(alias ?? "blocking");
        } else if (reqwestRel === "*" || reqwestRel === "blocking::*") {
          clientAliases.add("Client");
          builderAliases.add("ClientBuilder");
        } else if (reqwestRel === "Client" || reqwestRel === "blocking::Client") {
          clientAliases.add(alias ?? "Client");
        } else if (reqwestRel === "ClientBuilder" || reqwestRel === "blocking::ClientBuilder") {
          builderAliases.add(alias ?? "ClientBuilder");
        } else if (reqwestRel === "get" || reqwestRel === "blocking::get") {
          add(match.index, `forbidden raw \`${full}\` import — ${RAW_REQWEST_REMEDIATION}`);
        }
      }
    }

    const inUseSpan = (offset) => useSpans.some(([start, end]) => offset >= start && offset < end);
    const reqwestAliasPattern = [...reqwestAliases].join("|");
    const blockingPrefixParts = [`(?:::)?(?:${reqwestAliasPattern})\\s*::\\s*blocking`];
    if (blockingAliases.size > 0) {
      blockingPrefixParts.push(`(?:${[...blockingAliases].join("|")})`);
    }
    const qualPrefixPattern = `(?:(?:::)?(?:${reqwestAliasPattern})|(?:${blockingPrefixParts.join("|")}))`;

    // 1. Collect all `flowy_net::configure*(...)` call argument spans & variable names passed to them.
    const flowyNetFnParts = [
      `(?:::)?(?:${[...flowyNetAliases].join("|")})\\s*::\\s*(?:${[...FLOWY_NET_CONFIG_FNS].join("|")})`,
    ];
    if (configureFnAliases.size > 0) {
      flowyNetFnParts.push(`\\b(?:${[...configureFnAliases].join("|")})`);
    }
    const configureCallRe = new RegExp(`(?:${flowyNetFnParts.join("|")})\\s*\\(`, "g");
    const configureArgSpans = [];
    for (const match of code.matchAll(configureCallRe)) {
      if (inUseSpan(match.index)) continue;
      const openParen = match.index + match[0].length - 1;
      const closeParen = closing(code, openParen);
      if (closeParen > openParen) {
        configureArgSpans.push([openParen + 1, closeParen]);
      }
    }
    const insideConfigureArg = (offset) =>
      configureArgSpans.some(([start, end]) => offset >= start && offset < end);

    const varPassedToConfigure = (varName, scopeStart, scopeEnd) => {
      const varRe = new RegExp(
        `(?:${flowyNetFnParts.join("|")})\\s*\\(\\s*${varName}\\b`,
      );
      return varRe.test(code.slice(scopeStart, scopeEnd));
    };

    const enclosingScopeEnd = (fromOffset) => {
      let depth = 0;
      for (let i = fromOffset; i < code.length; i++) {
        if (code[i] === "{") depth++;
        else if (code[i] === "}") {
          if (depth === 0) return i;
          depth--;
        }
      }
      return code.length;
    };

    const checkBuilderCall = (offset, label) => {
      if (inUseSpan(offset) || insideConfigureArg(offset)) return;
      const before = code.slice(Math.max(0, offset - 120), offset);
      const letMatch = before.match(/\blet\s+(?:mut\s+)?(\w+)\s*(?::[^=;]+)?=\s*$/);
      if (letMatch) {
        const varName = letMatch[1];
        const scopeEnd = enclosingScopeEnd(offset);
        if (varPassedToConfigure(varName, offset, scopeEnd)) return;
      }
      add(offset, `forbidden raw \`${label}\` without flowy_net::configure* — ${RAW_REQWEST_REMEDIATION}`);
    };

    // 2. Forbid `reqwest::get(...)` / `reqwest::blocking::get(...)`.
    const rawGetRe = new RegExp(`(?<!\\w)${qualPrefixPattern}\\s*::\\s*get\\s*\\(`, "g");
    for (const match of code.matchAll(rawGetRe)) {
      if (inUseSpan(match.index)) continue;
      add(match.index, `forbidden raw \`${match[0].replace(/\s+/g, "").slice(0, -1)}\` — ${RAW_REQWEST_REMEDIATION}`);
    }

    // 3. Qualified `reqwest::[blocking::]Client::{new,default,builder}` and `ClientBuilder::{new,default}`.
    const qualClientRe = new RegExp(
      `(?<!\\w)(${qualPrefixPattern}\\s*::\\s*Client)\\s*::\\s*(new|default|builder)\\s*\\(`,
      "g",
    );
    for (const match of code.matchAll(qualClientRe)) {
      if (inUseSpan(match.index)) continue;
      const label = `${match[1].replace(/\s+/g, "")}::${match[2]}`;
      if (match[2] === "builder") {
        checkBuilderCall(match.index, label);
      } else {
        add(match.index, `forbidden raw \`${label}\` — ${RAW_REQWEST_REMEDIATION}`);
      }
    }

    const qualBuilderRe = new RegExp(
      `(?<!\\w)(${qualPrefixPattern}\\s*::\\s*ClientBuilder)\\s*::\\s*(new|default)\\s*\\(`,
      "g",
    );
    for (const match of code.matchAll(qualBuilderRe)) {
      if (inUseSpan(match.index)) continue;
      checkBuilderCall(match.index, `${match[1].replace(/\s+/g, "")}::${match[2]}`);
    }

    // 4. Unqualified imported `Client` / `ClientBuilder` aliases from `reqwest`.
    if (clientAliases.size > 0) {
      const aliasClientRe = new RegExp(
        `\\b(${[...clientAliases].join("|")})\\s*::\\s*(new|default|builder)\\s*\\(`,
        "g",
      );
      for (const match of code.matchAll(aliasClientRe)) {
        if (inUseSpan(match.index)) continue;
        const before = code.slice(Math.max(0, match.index - 4), match.index);
        if (/::\s*$/.test(before)) continue;
        const label = `${match[1]}::${match[2]}`;
        if (match[2] === "builder") {
          checkBuilderCall(match.index, label);
        } else {
          add(match.index, `forbidden raw \`${label}\` — ${RAW_REQWEST_REMEDIATION}`);
        }
      }
    }

    if (builderAliases.size > 0) {
      const aliasBuilderRe = new RegExp(
        `\\b(${[...builderAliases].join("|")})\\s*::\\s*(new|default)\\s*\\(`,
        "g",
      );
      for (const match of code.matchAll(aliasBuilderRe)) {
        if (inUseSpan(match.index)) continue;
        const before = code.slice(Math.max(0, match.index - 4), match.index);
        if (/::\s*$/.test(before)) continue;
        checkBuilderCall(match.index, `${match[1]}::${match[2]}`);
      }
    }
  }, prepared);
}

/** Guard `flowy-studio-ports/src/` (and legacy `flowy-studio/src/ports/`) read models against GPUI, UI, or i18n imports. */
function inspectPortsPurity(path, source, prepared) {
  const normalizedPath = path.replaceAll("\\", "/");
  if (
    !normalizedPath.startsWith("flowy-studio-ports/src/") &&
    !normalizedPath.startsWith("flowy-studio/src/ports/")
  ) {
    return [];
  }
  return scanProduction(normalizedPath, source, (_production, code, add) => {
    for (const match of code.matchAll(
      /\b(?:gpui|gpui_kit|flowy_ui|flowy_i18n)\b/g,
    )) {
      add(
        match.index,
        "flowy-studio-ports/src/ must stay zero-GPUI pure read models (forbidden gpui/gpui_kit/flowy_ui/flowy_i18n reference)",
      );
    }
  }, prepared);
}

/** Extract sorted unique `{var}` placeholders excluding built-in `{product}`. */
function requiredPlaceholders(value) {
  const names = new Set();
  for (const match of value.matchAll(/\{([^{}\n]+)\}/g)) {
    if (match[1] !== "product") names.add(match[1]);
  }
  return [...names].sort();
}

/** Detect unbalanced, empty, nested (`{{var}}`), or multiline placeholder braces. */
function hasMalformedBraces(value) {
  return /[{}]/.test(value.replace(/\{[^{}\n]+\}/g, ""));
}

/** Advance past whitespace and Rust line or nested block comments. */
function skipTrivia(production, cursor, end) {
  while (cursor < end) {
    if (/\s/.test(production[cursor])) {
      cursor++;
    } else if (production.startsWith("//", cursor)) {
      const nl = production.indexOf("\n", cursor);
      cursor = nl < 0 || nl >= end ? end : nl + 1;
    } else if (production.startsWith("/*", cursor)) {
      let depth = 1;
      cursor += 2;
      while (cursor < end && depth) {
        if (production.startsWith("/*", cursor)) {
          depth++;
          cursor += 2;
        } else if (production.startsWith("*/", cursor)) {
          depth--;
          cursor += 2;
        } else cursor++;
      }
    } else {
      break;
    }
  }
  return cursor;
}

/** Parse a Rust plain or raw string literal at `start`, returning `{ value, end }` or `null`. */
function parseRustStringLiteral(production, start, end) {
  const raw = production.slice(start, end).match(/^r(#*)"/);
  if (raw) {
    const contentStart = start + raw[0].length;
    const endMark = `"${raw[1]}`;
    const closeAt = production.indexOf(endMark, contentStart);
    if (closeAt < 0 || closeAt + endMark.length > end) return null;
    return { value: production.slice(contentStart, closeAt), end: closeAt + endMark.length };
  }
  if (production[start] !== '"') return null;
  let i = start + 1;
  let value = "";
  while (i < end) {
    if (production[i] === "\\") {
      if (i + 1 >= end) return null;
      value += production[i + 1];
      i += 2;
    } else if (production[i] === '"') {
      return { value, end: i + 1 };
    } else {
      value += production[i++];
    }
  }
  return null;
}

/** Verify `start..end` holds exactly one non-empty top-level argument (optional trailing comma). */
function hasSingleTopLevelArg(production, code, start, end) {
  const first = skipTrivia(production, start, end);
  if (first >= end || code[first] === ",") return false;
  let depth = 0;
  for (let i = first; i < end; i++) {
    const ch = code[i];
    if (ch === "(" || ch === "[" || ch === "{") depth++;
    else if ((ch === ")" || ch === "]" || ch === "}") && depth > 0) depth--;
    else if (depth === 0 && ch === ",") {
      return skipTrivia(production, i + 1, end) >= end;
    }
  }
  return true;
}

/** Extract literal variable names from an inline `&[("k", v), ...]` slice. */
function parseInlineTfVarNames(production, code, start, end) {
  let cursor = skipTrivia(production, start, end);
  if (code[cursor] !== "&") return null;
  cursor = skipTrivia(production, cursor + 1, end);
  if (code[cursor] !== "[") return null;
  const bracketEnd = closing(code, cursor);
  if (bracketEnd >= end) return null;
  let tail = skipTrivia(production, bracketEnd + 1, end);
  if (tail < end && code[tail] === ",") {
    tail = skipTrivia(production, tail + 1, end);
  }
  if (tail < end) return null;
  const names = new Set();
  for (let i = cursor + 1; i < bracketEnd;) {
    i = skipTrivia(production, i, bracketEnd);
    while (i < bracketEnd && code[i] === ",") {
      i = skipTrivia(production, i + 1, bracketEnd);
    }
    if (i >= bracketEnd) break;
    if (code[i] !== "(") return null;
    const tupleEnd = closing(code, i);
    if (tupleEnd > bracketEnd) return null;
    const nameStart = skipTrivia(production, i + 1, tupleEnd);
    const parsedName = parseRustStringLiteral(production, nameStart, tupleEnd);
    if (!parsedName) return null;
    const commaAt = skipTrivia(production, parsedName.end, tupleEnd);
    if (commaAt >= tupleEnd || code[commaAt] !== ",") return null;
    names.add(parsedName.value);
    i = tupleEnd + 1;
  }
  return names;
}

/** Guard literal `.t("key")` / `.tf("key", ...)` calls against missing keys and placeholder drift. */
function inspectI18nCalls(path, source, localeMap, prepared) {
  if (!localeMap) return [];
  return scanProduction(path, source, (production, code, add) => {
    for (const match of code.matchAll(/(?<!\.)\.\s*(t|tf)\s*\(/g)) {
      const kind = match[1];
      const open = match.index + match[0].length - 1;
      const close = closing(code, open);
      const keyStart = skipTrivia(production, open + 1, close);
      const parsedKey = parseRustStringLiteral(production, keyStart, close);
      if (!parsedKey) continue;
      const key = parsedKey.value;
      let cursor = skipTrivia(production, parsedKey.end, close);
      if (kind === "t") {
        if (cursor < close && code[cursor] === ",") {
          cursor = skipTrivia(production, cursor + 1, close);
        }
        if (cursor < close) continue;
      } else {
        if (cursor >= close || code[cursor] !== ",") continue;
        cursor++;
        if (!hasSingleTopLevelArg(production, code, cursor, close)) continue;
      }
      if (!Object.hasOwn(localeMap, key)) {
        add(match.index, `unknown i18n key "${key}" in .${kind}()`);
        continue;
      }
      if (typeof localeMap[key] !== "string") continue;
      const required = requiredPlaceholders(localeMap[key]);
      if (kind === "t") {
        if (required.length) {
          add(match.index, `i18n key "${key}" requires .tf() for placeholders [${required.join(", ")}]`);
        }
        continue;
      }
      const supplied = parseInlineTfVarNames(production, code, cursor, close);
      if (!supplied) continue;
      const missing = required.filter(name => !supplied.has(name));
      if (missing.length) {
        add(match.index, `i18n .tf("${key}", ...) is missing placeholders [${missing.join(", ")}]`);
      }
      const requiredSet = new Set(required);
      const extra = [...supplied].filter(name => !requiredSet.has(name)).sort();
      if (extra.length) {
        add(match.index, `i18n .tf("${key}", ...) supplies unused placeholders [${extra.join(", ")}]`);
      }
    }
  }, prepared);
}

/** Flat locale contracts run without compiling the native workspace. */
function compareLocale(path, messages, base) {
  const issues = [];
  if (messages === null || Array.isArray(messages) || typeof messages !== "object") {
    return [`${path}: locale dictionary must be an object`];
  }
  const expected = new Set(Object.keys(base));
  for (const [key, value] of Object.entries(messages)) {
    if (!expected.has(key)) issues.push(`${path}: unexpected locale key ${key}`);
    if (typeof value !== "string" || !value.trim()) {
      issues.push(`${path}: locale key ${key} must contain a non-empty string`);
    } else {
      if (hasMalformedBraces(value)) {
        issues.push(`${path}: locale key ${key} contains malformed placeholder braces`);
      }
      if (expected.has(key) && typeof base[key] === "string") {
        const baseVars = requiredPlaceholders(base[key]);
        const localeVars = requiredPlaceholders(value);
        const sameVars = baseVars.length === localeVars.length && baseVars.every((name, idx) => name === localeVars[idx]);
        if (!sameVars) {
          issues.push(`${path}: locale key ${key} placeholders [${localeVars.join(", ")}] do not match base [${baseVars.join(", ")}]`);
        }
      }
    }
  }
  for (const key of expected) {
    if (!Object.hasOwn(messages, key)) issues.push(`${path}: missing locale key ${key}`);
  }
  return issues;
}

function loadBaseLocale() {
  const directory = join(root, "crates", "flowy-i18n", "locales");
  try {
    const base = JSON.parse(readFileSync(join(directory, "zh-CN.json"), "utf8"));
    if (base === null || Array.isArray(base) || typeof base !== "object") {
      return { base: null, error: "flowy-i18n/locales/zh-CN.json: locale dictionary must be an object" };
    }
    return { base, error: null };
  } catch (error) {
    return { base: null, error: `flowy-i18n/locales/zh-CN.json: invalid locale JSON: ${error.message}` };
  }
}

function inspectLocaleBuffer(path, rawBuffer) {
  const issues = [];
  if (rawBuffer[0] === 0xef && rawBuffer[1] === 0xbb && rawBuffer[2] === 0xbf) {
    issues.push(`${path}: UTF-8 BOM is forbidden in locale JSON`);
  }
  if (rawBuffer.includes(0x0d)) {
    issues.push(`${path}: CRLF (\\r) line endings are forbidden in locale JSON`);
  }
  return issues;
}

// File-set drift check only; raw JSON duplicate keys (including escapes) are guarded in flowy-i18n Rust tests.
function inspectLocaleFiles(source, files) {
  const production = stripTestCode(source);
  const code = codeOnly(production);
  const body = functions(code).find(fn => fn.name === "embedded_json");
  const issues = [];
  const embedded = new Set();
  const owner = "flowy-i18n/src/lib.rs: embedded_json";
  if (body) {
    for (const match of code.slice(body.start, body.end).matchAll(/\binclude_str\s*!\s*[(\[{]/g)) {
      const open = body.start + match.index + match[0].length - 1;
      const close = closing(code, open);
      const literal = parseRustStringLiteral(production, skipTrivia(production, open + 1, close), close);
      const name = literal?.value.match(/^\.\.\/locales\/([^/]+\.json)$/)?.[1];
      if (!name) {
        issues.push(owner + ': expected include_str!("../locales/<code>.json")');
        continue;
      }
      if (embedded.has(name)) issues.push(owner + ": " + name + " embedded more than once");
      embedded.add(name);
    }
  }
  if (!embedded.size) {
    return issues.length ? issues : [owner + ": no locale files found, check the include_str! declarations"];
  }
  const disk = new Set(files);
  for (const name of embedded) {
    if (!disk.has(name)) issues.push("flowy-i18n/locales/" + name + ": missing file required by embedded_json");
  }
  for (const name of disk) {
    if (!embedded.has(name)) issues.push("flowy-i18n/locales/" + name + ": not embedded by embedded_json");
  }
  return issues;
}

function localeIssues(baseState = loadBaseLocale()) {
  const directory = join(root, "crates", "flowy-i18n", "locales");
  if (baseState.error) return [baseState.error];
  const files = readdirSync(directory).filter(name => name.endsWith(".json")).sort();
  const source = readFileSync(join(root, "crates", "flowy-i18n", "src", "lib.rs"), "utf8");
  const issues = inspectLocaleFiles(source, files);
  for (const name of files) {
    const path = `flowy-i18n/locales/${name}`;
    try {
      const rawBuffer = readFileSync(join(directory, name));
      issues.push(...inspectLocaleBuffer(path, rawBuffer));
      const text = rawBuffer.toString("utf8").replace(/^\uFEFF/, "");
      issues.push(...compareLocale(path, JSON.parse(text), baseState.base));
    } catch (error) {
      issues.push(`${path}: invalid locale JSON: ${error.message}`);
    }
  }
  return issues;
}

function parseIconMacro(production, code, macroName) {
  const entries = [];
  let found = false;
  const invokeRe = new RegExp(`\\b${macroName}\\s*!\\s*\\{`, "g");
  for (const match of code.matchAll(invokeRe)) {
    found = true;
    const open = match.index + match[0].length - 1;
    const close = closing(code, open);
    const bodyCode = code.slice(open + 1, close);
    const bodyProd = production.slice(open + 1, close);
    for (const item of bodyCode.matchAll(/\b(\w+)\s*=>/g)) {
      const afterOffset = item.index + item[0].length;
      const literal = bodyProd
        .slice(afterOffset)
        .match(/^\s*(?:(?:\/\/[^\n]*\n|\/\*[\s\S]*?\*\/)\s*)*"([^"\n]+)"/);
      if (literal) entries.push({ name: item[1], file: literal[1] });
    }
  }
  return { found, entries };
}

function splitTopLevel(text) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    if (text[i] === "{") depth++;
    else if (text[i] === "}") depth--;
    else if (text[i] === "," && depth === 0) {
      parts.push(text.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(text.slice(start));
  return parts.map(part => part.trim()).filter(Boolean);
}

function parseIconUseTree(tree, underIcons, moduleAliases, symbolBindings) {
  for (const item of splitTopLevel(tree)) {
    const brace = item.indexOf("{");
    if (brace >= 0) {
      const close = closing(item, brace);
      const prefix = item.slice(0, brace).replace(/::\s*$/, "").trim();
      const inner = item.slice(brace + 1, close);
      const segments = prefix ? prefix.split("::").map(s => s.trim()).filter(Boolean) : [];
      const nextUnderIcons = segments.length ? (!underIcons && segments.at(-1) === "icons") : underIcons;
      parseIconUseTree(inner, nextUnderIcons, moduleAliases, symbolBindings);
      continue;
    }
    const asMatch = item.match(/^(.*?)\s+as\s+(\w+)$/);
    const pathPart = (asMatch ? asMatch[1] : item).trim();
    const alias = asMatch ? asMatch[2] : null;
    if (alias === "_") continue;
    const segments = pathPart.split("::").map(s => s.trim()).filter(Boolean);
    if (!segments.length) continue;
    const last = segments.at(-1);
    if (last === "*") continue;
    if (underIcons) {
      if (last === "self") moduleAliases.add(alias ?? "icons");
      else if (segments.length === 1) symbolBindings.set(alias ?? last, last);
    } else if (last === "icons") {
      moduleAliases.add(alias ?? "icons");
    } else if (segments.length >= 2 && segments.at(-2) === "icons") {
      symbolBindings.set(alias ?? last, last);
    }
  }
}

function collectIconReferences(productionSources) {
  const referenced = new Set();
  for (const entry of productionSources) {
    if (entry.relPath === "flowy-ui/src/icons/mod.rs") continue;
    const production = entry.prepared?.production ?? stripTestCode(entry.source);
    const code = entry.prepared ? (entry.prepared.code ??= codeOnly(production)) : codeOnly(production);
    const moduleAliases = new Set(["icons"]);
    const symbolBindings = new Map();
    const bodyChars = code.split("");

    for (const match of code.matchAll(/\b(?:pub(?:\s*\([^)]*\))?\s+)?use\s+([^;<][^;]*);/g)) {
      const before = code.slice(Math.max(0, match.index - 8), match.index).trimEnd();
      if (before.endsWith("r#") || before.endsWith("+")) continue;
      parseIconUseTree(match[1], false, moduleAliases, symbolBindings);
      for (let i = match.index; i < match.index + match[0].length; i++) {
        if (bodyChars[i] !== "\n") bodyChars[i] = " ";
      }
    }

    const bodyCode = bodyChars.join("");
    for (const alias of moduleAliases) {
      const qualifiedRe = new RegExp(`\\b${alias}\\s*::\\s*([A-Za-z_]\\w*)\\b`, "g");
      for (const match of bodyCode.matchAll(qualifiedRe)) {
        referenced.add(match[1]);
      }
    }
    for (const [localName, iconName] of symbolBindings) {
      const localRe = new RegExp(`\\b${localName}\\b`, "g");
      for (const match of bodyCode.matchAll(localRe)) {
        const before = bodyCode.slice(Math.max(0, match.index - 32), match.index).trimEnd();
        if (before.endsWith(".")) continue;
        if (before.endsWith("::") && !/\bself\s*::$/.test(before)) continue;
        if (/(?:^|[^\w])(?:fn|struct|enum|trait|type|mod|const|static|let|mut)$/.test(before)) continue;
        const after = bodyCode.slice(match.index + match[0].length, match.index + match[0].length + 16).trimStart();
        if (/^:(?!:)/.test(after)) continue;
        referenced.add(iconName);
        break;
      }
    }
  }
  return referenced;
}

/**
 * Inspect `flowy-ui/src/icons/mod.rs` macro declarations (`lucide_icons!` and
 * `file_type_icons!`), disk SVG symmetry (`assets/icons` and `assets/file-types`),
 * and non-test production references across workspace crates.
 */
function inspectIcons({ iconsSource, lucideSvgs, fileTypeSvgs, productionSources }) {
  const issues = [];
  const production = stripTestCode(iconsSource);
  const code = codeOnly(production);
  const referenced = collectIconReferences(productionSources);
  const seenNames = new Set();

  const groups = [
    { macroName: "lucide_icons", assetDir: "assets/icons", diskSvgs: lucideSvgs },
    { macroName: "file_type_icons", assetDir: "assets/file-types", diskSvgs: fileTypeSvgs },
  ];

  for (const { macroName, assetDir, diskSvgs } of groups) {
    const { found, entries } = parseIconMacro(production, code, macroName);
    if (!found) {
      issues.push(`flowy-ui/src/icons/mod.rs: missing ${macroName}! macro invocation`);
      continue;
    }
    const diskSet = new Set(diskSvgs);
    const declaredFiles = new Set();
    for (const { name, file } of entries) {
      if (seenNames.has(name)) {
        issues.push(`flowy-ui/src/icons/mod.rs: duplicate icon declaration ${name}`);
      }
      seenNames.add(name);
      declaredFiles.add(file);
      if (!diskSet.has(file)) {
        issues.push(`flowy-ui/src/icons/mod.rs: ${macroName}! entry ${name} references missing SVG ${assetDir}/${file}`);
      }
      if (!referenced.has(name)) {
        issues.push(`flowy-ui/src/icons/mod.rs: ${macroName}! icon ${name} (${file}) has 0 production references`);
      }
    }
    for (const file of [...diskSet].sort()) {
      if (!declaredFiles.has(file)) {
        issues.push(`flowy-ui/${assetDir}/${file}: orphan SVG is not declared in ${macroName}! (flowy-ui/src/icons/mod.rs)`);
      }
    }
  }
  return issues;
}

function svgFilesIn(directory) {
  return readdirSync(directory).filter(name => name.endsWith(".svg")).sort();
}

function iconIssues(workspaceSources) {
  const iconsEntry = workspaceSources.find(entry => entry.relPath === "flowy-ui/src/icons/mod.rs");
  const iconsSource = iconsEntry?.source ?? readFileSync(join(root, "crates", "flowy-ui", "src", "icons", "mod.rs"), "utf8");
  const lucideSvgs = svgFilesIn(join(root, "crates", "flowy-ui", "assets", "icons"));
  const fileTypeSvgs = svgFilesIn(join(root, "crates", "flowy-ui", "assets", "file-types"));
  return inspectIcons({
    iconsSource,
    lucideSvgs,
    fileTypeSvgs,
    productionSources: workspaceSources,
  });
}

function selfTest() {
  let count = 0;
  const check = (fn) => { fn(); count++; };

  const source = `fn example() { div().id("outer").child(interactive("inner", label, theme).on_click(callback)); }`;
  check(() => assert.equal(inspect("flowy-app/src/example.rs", source).length, 0));
  check(() => assert.equal(inspect("flowy-app/src/example.rs", `fn example() { div().id("bad").child(div()).on_click(callback); }`).length, 1));
  check(() => assert.equal(inspect("flowy-app/src/example.rs", `fn example() { div().id("outer").child(div().id("inner").on_click(callback)); }`).length, 1));
  check(() => assert.equal(inspect("flowy-app/src/app/settings/mod.rs", `fn layer() { div().id("settings-layer").on_click(callback); }`).length, 1));
  check(() => assert.equal(inspect("flowy-app/src/example.rs", `// theme::install(false)\nfn a() { let x = r#"rgb(0); div().on_click(c)"#; }`).length, 0));
  check(() => assert.equal(inspect("flowy-app/src/example.rs", `fn a() { rgb(0xffffff); }`).length, 1));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/auth/login_view.rs", `fn wire_card() { rgb(0xffffff); }`), ["flowy-app/src/app/auth/login_view.rs:1: raw UI color outside an explicitly named illustration/media function"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/skills/detail_views.rs", `fn skill_hero() { rgb(tint); rgba(tint); }`), [], "skill_hero retains authored artwork colors"));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/skills/detail_views.rs", `fn skill_mark() { rgb(0xffffff); }`), ["flowy-app/src/app/skills/detail_views.rs:1: raw UI color outside an explicitly named illustration/media function"], "retired skill_mark color exception stays closed"));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/skills/detail_views.rs", `fn skill_cover() { rgb(tint); }`), ["flowy-app/src/app/skills/detail_views.rs:1: raw UI color outside an explicitly named illustration/media function"], "retired skill_cover artwork exception stays closed"));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/settings/invite_view.rs", `fn social_row() { rgb(tint); }`), ["flowy-app/src/app/settings/invite_view.rs:1: raw UI color outside an explicitly named illustration/media function"], "retired invite social_row color exception stays closed"));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/skills/detail_views.rs", `fn skill_hero() { rgb(tint); } fn skills_create_button() { rgb(0xffffff); }`), ["flowy-app/src/app/skills/detail_views.rs:1: raw UI color outside an explicitly named illustration/media function"], "ordinary Skills controls still require theme tokens"));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", `fn skill_hero() { rgb(tint); }`), ["flowy-app/src/example.rs:1: raw UI color outside an explicitly named illustration/media function"], "artwork color exceptions are scoped to the exact source file"));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/skills/detail_views.rs", `fn skill_hero() { div().bg(rgb(tint)).on_click(callback); }`), ["flowy-app/src/app/skills/detail_views.rs:1: operation controls must use flowy_ui primitives (raw div id=dynamic/absent)"], "artwork color exceptions do not exempt raw operation controls"));
  check(() => assert.equal(inspect("flowy-app/src/example.rs", `fn a() { theme::canvas(); }`).length, 1));
  check(() => assert.equal(inspect("flowy-studio/src/panel.rs", `fn a() { State { credits: 2500 } }`).length, 1));
  check(() => assert.equal(inspect("flowy-ui/src/tokens/theme.rs", `static DARK: AtomicBool = AtomicBool::new(false);`).length, 3));
  check(() => assert.equal(inspect("flowy-ui/src/tokens/theme.rs", `struct ThemeState { dark: bool }`).length, 0));
  check(() => assert.equal(inspect("flowy-app/src/example.rs", `fn theme_menu() { div().absolute().top(px(188.)); }`).length, 1));
  check(() => assert.equal(inspect("flowy-app/src/example.rs", `fn decoration() { div().absolute().top(px(8.)); }`).length, 0));
  const embedded = body => "fn embedded_json() {" + body + "}";
  const en = 'include_str!("../locales/en.json")';
  check(() => assert.match(inspectLocaleFiles(embedded(en), [])[0], /en\.json.*missing/));
  check(() => assert.match(inspectLocaleFiles(embedded(en), ["en.json", "fr.json"])[0], /fr\.json.*not embedded/));
  check(() => assert.match(inspectLocaleFiles(embedded(en + ", " + en), ["en.json"])[0], /en\.json.*embedded more than once/));
  check(() => assert.match(inspectLocaleFiles(embedded("// " + en + "\n"), [])[0], /no locale files/));
  check(() => assert.match(inspectLocaleFiles("fn other() {" + en + "}", [])[0], /no locale files/));
  check(() => assert.match(inspectLocaleFiles("#[cfg(test)]\n" + embedded(en), ["en.json"])[0], /no locale files/));
  check(() => assert.match(inspectLocaleFiles(embedded('include_str!("../other/en.json")'), ["en.json"])[0], /expected include_str!/));
  check(() => assert.match(inspectLocaleFiles(embedded('include_str!(concat!("../locales/", "en.json"))'), ["en.json"])[0], /expected include_str!/));
  check(() => assert.deepEqual(inspectLocaleFiles(
    embedded('/* ' + en + ' */ include_str!( /* file */ r#"../locales/zh-CN.json"#), ' + en), ["en.json", "zh-CN.json"],
  ), []));
  check(() => assert.deepEqual(compareLocale("en.json", { save: "Save" }, { save: "保存" }), []));
  check(() => assert.match(compareLocale("en.json", {}, { save: "保存" })[0], /missing locale key save/));
  check(() => assert.match(compareLocale("en.json", { save: "Save", other: "Other" }, { save: "保存" })[0], /unexpected locale key other/));
  check(() => assert.match(compareLocale("en.json", { save: " " }, { save: "保存" })[0], /non-empty string/));
  check(() => assert.match(compareLocale("en.json", [], { save: "保存" })[0], /must be an object/));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "#[cfg(test)]\nmod tests;\nfn bad() {\n    rgb(0xffffff);\n}"), ["flowy-app/src/example.rs:4: raw UI color outside an explicitly named illustration/media function"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "#[cfg(test)]\nuse foo::{rgb, Bar};\nfn bad() { rgb(0xffffff); }"), ["flowy-app/src/example.rs:3: raw UI color outside an explicitly named illustration/media function"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "#[cfg(test)]\n#[must_use]\npub(super) fn helper() { rgb(0); }\nfn bad() { rgb(0xffffff); }"), ["flowy-app/src/example.rs:4: raw UI color outside an explicitly named illustration/media function"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "struct S {\n    #[cfg(test)]\n    rendered: usize,\n}\nfn bad() { rgb(0xffffff); }"), ["flowy-app/src/example.rs:5: raw UI color outside an explicitly named illustration/media function"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "fn render() {\n    #[cfg(test)]\n    { rgb(0); }\n    #[cfg(test)]\n    let link = link.debug_selector(move || { rgb(0) });\n    div().on_click(cb);\n}"), ["flowy-app/src/example.rs:6: operation controls must use flowy_ui primitives (raw div id=dynamic/absent)"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "// #[cfg(test)]\nlet s = \"#[cfg(test)]\";\nfn bad() { rgb(0xffffff); }"), ["flowy-app/src/example.rs:3: raw UI color outside an explicitly named illustration/media function"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "#[cfg(test)]\nmod tests {\n    #[cfg(test)]\n    fn nested() { rgb(0); }\n}\nfn bad() { theme::canvas(); }"), ["flowy-app/src/example.rs:6: read the explicit ResolvedTheme snapshot instead of a legacy global token"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "struct Tail {\n    #[cfg(test)]\n    only: usize\n}\nfn bad() { rgb(0xffffff); }"), ["flowy-app/src/example.rs:5: raw UI color outside an explicitly named illustration/media function"]));
  check(() => assert.deepEqual(inspectUnwraps("flowy-agent/src/lib.rs", "fn prod() {\n    let _ = x.unwrap();\n}"), ["flowy-agent/src/lib.rs:2: production code must handle errors instead of calling .unwrap()"]));
  check(() => assert.deepEqual(inspectUnwraps("flowy-agent/src/lib.rs", "fn prod() {\n    let _ = x\n        .unwrap();\n}"), ["flowy-agent/src/lib.rs:3: production code must handle errors instead of calling .unwrap()"]));
  check(() => assert.deepEqual(inspectUnwraps("flowy-agent/src/lib.rs", "fn prod() { let _ = x.unwrap_or(0); let _ = y.unwrap_or_else(|| 1); let _ = z.unwrap_or_default(); let _ = w.expect(\"ok\"); }"), []));
  check(() => assert.deepEqual(inspectUnwraps("flowy-agent/src/lib.rs", "#[cfg(test)]\nfn helper() { x.unwrap(); }\nfn prod() {\n    y.unwrap();\n}"), ["flowy-agent/src/lib.rs:4: production code must handle errors instead of calling .unwrap()"]));
  check(() => assert.deepEqual(inspectUnwraps("flowy-net/src/proxy.rs", "#[cfg(any(test, target_os = \"linux\"))]\nfn prod_on_linux() { x.unwrap(); }"), ["flowy-net/src/proxy.rs:2: production code must handle errors instead of calling .unwrap()"]));
  check(() => assert.deepEqual(inspectUnwraps("flowy-core/src/lib.rs", "// #[cfg(test)]\nlet s = \"#[cfg(test)]\";\nfn prod() { x.unwrap(); }"), ["flowy-core/src/lib.rs:3: production code must handle errors instead of calling .unwrap()"]));

  const testOnlyTree = resolveTestOnlyPaths("demo", [
    { relPath: "demo/src/lib.rs", source: "#[cfg(test)]\nmod tests;\n#[cfg(test)]\n#[path = \"delivery_tests.rs\"]\nmod delivery;\n#[cfg(test)]\nmod brand_manifest;\n#[cfg(any(test, target_os = \"linux\"))]\nmod platform_helper;\nmod prod;" },
    { relPath: "demo/build.rs", source: "#[path = \"src/brand_manifest.rs\"]\nmod brand_manifest;" },
    { relPath: "demo/src/prod.rs", source: "fn ok() {}" },
    { relPath: "demo/src/platform_helper.rs", source: "fn p() {}" },
    { relPath: "demo/src/brand_manifest.rs", source: "fn b() {}" },
    { relPath: "demo/src/delivery_tests.rs", source: "fn dt() { x.unwrap(); }" },
    { relPath: "demo/src/tests/mod.rs", source: "mod helpers;" },
    { relPath: "demo/src/tests/helpers.rs", source: "fn h() { x.unwrap(); }" },
  ]);
  check(() => assert.equal(testOnlyTree.has("demo/src/tests/mod.rs") && testOnlyTree.has("demo/src/tests/helpers.rs"), true));
  check(() => assert.equal(testOnlyTree.has("demo/src/delivery_tests.rs"), true));
  check(() => assert.equal(testOnlyTree.has("demo/src/brand_manifest.rs"), false));
  check(() => assert.equal(testOnlyTree.has("demo/src/platform_helper.rs") || testOnlyTree.has("demo/src/prod.rs"), false));

  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "fn item() { interactive(\"id\", \"l\", &t).role(Role::MenuItemRadio); }"), ["flowy-app/src/example.rs:1: Role::MenuItemRadio strips Windows UIA InvokePattern; keep clickable controls as Button"]));
  // 5 new production checks: bare thread::spawn, set_reduce_motion(true), KeyBinding::new("secondary-..."), chart/Theme::global, aria_toggled/selected/RadioButton, paint window.refresh(), window.update().is_ok()
  check(() => assert.match(inspect("flowy-app/src/app/foo.rs", "fn bg() { std::thread::spawn(|| {}); }")[0] ?? "", /bare std::thread::spawn/));
  check(() => assert.match(inspect("flowy-app/src/app/foo.rs", "fn bg() { thread::spawn(|| {}); }")[0] ?? "", /bare std::thread::spawn/));
  check(() => assert.match(inspect("flowy-app/src/app/foo.rs", "use std::thread::spawn;\nfn bg() { spawn(|| {}); }")[0] ?? "", /bare std::thread::spawn/));
  check(() => assert.match(inspect("flowy-app/src/app/foo.rs", "use ::std::thread::{self, spawn as s};")[0] ?? "", /bare std::thread::spawn/));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/foo.rs", "fn bg() { std::thread::Builder::new().name(\"x\".into()).spawn(|| {}); }\n#[cfg(test)]\nfn t() { std::thread::spawn(|| {}); }"), []));
  check(() => assert.match(inspect("flowy-app/src/app/bootstrap.rs", "fn init(cx: &mut App) { cx.set_reduce_motion(true); }")[0] ?? "", /set_reduce_motion\(true\)/));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/bootstrap.rs", "fn init(cx: &mut App, p: MotionPolicy) { cx.set_reduce_motion(p == MotionPolicy::Reduced); }"), []));
  check(() => assert.match(inspect("flowy-app/src/app/bootstrap.rs", "fn keys() { KeyBinding::new(\"secondary-q\", Quit, None); }")[0] ?? "", /KeyBinding::new\("secondary-/));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/bootstrap.rs", "fn keys() { KeyBinding::load(\"secondary-q\", Quit, None, cx); KeyBinding::new(\"escape\", Close, None); }"), []));
  check(() => assert.match(inspect("flowy-board/src/charts/bar.rs", "use gpui_kit::component::chart::BarChart;")[0] ?? "", /gpui_kit::component::chart/));
  check(() => assert.match(inspect("flowy-board/src/charts/bar.rs", "use gpui_kit::component::{self, chart::BarChart};")[0] ?? "", /gpui_kit::component::chart/));
  check(() => assert.match(inspect("flowy-board/src/charts/bar.rs", "fn c(cx: &App) { let _ = Theme::global(cx); }")[0] ?? "", /Theme::global\(cx\)/));
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/scroll.rs", "fn c(cx: &mut App) { let _ = BaseTheme::global_mut(cx); }"), []));
  check(() => assert.match(inspect("flowy-studio/src/chat.rs", "fn b() { div().aria_toggled(Toggled::True); }")[0] ?? "", /aria_toggled/));
  check(() => assert.match(inspect("flowy-app/src/app/settings/mod.rs", "fn b() { div().aria_selected(true); }")[0] ?? "", /aria_selected/));
  check(() => assert.match(inspect("flowy-app/src/app/settings/mod.rs", "fn b() { div().role(Role::RadioButton); }")[0] ?? "", /Role::RadioButton/));
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/form_controls/selection.rs", "fn b() { div().role(Role::RadioButton).aria_selected(true).aria_toggled(Toggled::True); }"), []));
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/segmented_tabs.rs", "fn b() { div().aria_selected(true); }"), []));
  check(() => assert.deepEqual(inspect("flowy-ui/src/window/top_bar.rs", "fn b() { div().aria_selected(true); }"), []));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/personalization/page_view.rs", "fn b() { div().aria_selected(true); }"), []));
  check(() => assert.equal(inspect("flowy-app/src/app/personalization/page_view.rs", "fn b() { div().aria_selected(true).aria_selected(false); }").length, 1));
  check(() => assert.match(inspect("flowy-board/src/charts/bar.rs", "impl Element for X { fn paint(&mut self, window: &mut Window) { window.refresh(); } }")[0] ?? "", /window\.refresh\(\) inside fn paint/));
  check(() => assert.deepEqual(inspect("flowy-board/src/charts/bar.rs", "trait CustomPaint { fn paint(&mut self); }\nfn on_hover(window: &mut Window) { window.refresh(); }"), [], "body-less trait fn paint(); does not absorb following fn body"));
  check(() => assert.equal(inspect("flowy-app/src/app/settings/invite_view.rs", "trait Art { fn envelope(&self); }\nfn ordinary() { rgb(0xffffff); }").length, 1, "body-less trait fn envelope(); cannot whitelist following function for authoredColors"));
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/tooltip.rs", "fn on_hover(window: &mut Window) { window.refresh(); }"), []));
  check(() => assert.match(inspect("flowy-app/src/app/foo.rs", "fn alive(window: WindowHandle<FlowyApp>, cx: &mut App) -> bool { window.update(cx, |_, _, _| {}).is_ok() }")[0] ?? "", /window\.update\(\.\.\.\)\.is_ok\(\)/));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/bootstrap.rs", "fn alive(window: WindowHandle<FlowyApp>, cx: &mut App) -> bool { window.update(cx, |_, _, _| {}).is_ok() }"), []));
  check(() => assert.equal(inspect("flowy-app/src/app/bootstrap.rs", "fn alive(window: WindowHandle<FlowyApp>, cx: &mut App) { let _ = window.update(cx, |_, _, _| {}).is_ok(); let _ = window.update(cx, |_, _, _| {}).is_ok(); }").length, 1));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/foo.rs", "fn alive(window: WindowHandle<FlowyApp>, cx: &mut App) { let _ = window.update(cx, |_, _, _| {}); }"), []));

  // Bidirectional stale UI allowlists & locale BOM/CRLF
  const staleUi = inspectStaleUiAllowlists(
    [
      { relPath: "flowy-app/src/app/auth/view.rs", source: "fn otp() {}" },
      { relPath: "flowy-ui/src/components/overlays/popover.rs", source: "fn p() {}" },
      { relPath: "flowy-app/src/app/personalization/page_view.rs", source: "fn p() {}" },
      { relPath: "flowy-app/src/app/bootstrap.rs", source: "fn alive() {}" },
      { relPath: "flowy-app/src/app/settings/invite_view.rs", source: "fn envelope() {}" },
    ],
    {
      rawTextEditors: new Map([["flowy-app/src/app/auth/view.rs", 1]]),
      viewportSize: new Map([["flowy-ui/src/components/overlays/popover.rs", 1]]),
      ariaStateLegacy: new Map([["flowy-app/src/app/personalization/page_view.rs", 1]]),
      windowUpdateIsOk: new Map([["flowy-app/src/app/bootstrap.rs", 1]]),
      authoredColors: new Map([["flowy-app/src/app/settings/invite_view.rs", new Set(["envelope"])]]),
    },
  );
  check(() => assert.equal(staleUi.length, 5, "detects stale entries across all 5 UI allowlists"));
  check(() => assert.deepEqual(inspectLocaleBuffer("zh-CN.json", Buffer.from("{\"a\":\"b\"}\n", "utf8")), []));
  check(() => assert.equal(inspectLocaleBuffer("zh-CN.json", Buffer.from([0xef, 0xbb, 0xbf, 0x7b, 0x7d])).length, 1));
  check(() => assert.equal(inspectLocaleBuffer("zh-CN.json", Buffer.from("{\"a\":\"b\"}\r\n", "utf8")).length, 1));
  check(() => assert.deepEqual(inspectWildcards("flowy-studio/src/panel/body.rs", "use super::*;"), ["flowy-studio/src/panel/body.rs:1: avoid wildcard glob imports (super::*) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-agent/src/handle/mod.rs", "use gpui::{div, *};"), ["flowy-agent/src/handle/mod.rs:1: avoid wildcard glob imports (gpui::{div, *}) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-app/src/lib.rs", "pub(crate) use crate::brand::*;"), ["flowy-app/src/lib.rs:1: avoid wildcard glob imports (crate::brand::*) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-studio/src/automation_page.rs", "use gpui::prelude::*;"), []));
  check(() => assert.deepEqual(inspectWildcards("flowy-studio/src/automation_page.rs", "use flowy_ui::prelude::*;"), []));
  check(() => assert.deepEqual(inspectWildcards("flowy-ui/src/components/button.rs", "use crate::prelude::*;"), []));
  check(() => assert.deepEqual(inspectWildcards("flowy-app/src/app/mod.rs", "use flowy_ui::{Button, prelude::*};"), []));
  check(() => assert.deepEqual(inspectWildcards("flowy-app/src/app/mod.rs", "use gpui::{Context, div, prelude::*, px};"), []));
  check(() => assert.deepEqual(inspectWildcards("flowy-app/src/foo.rs", "use flowy_ui::{Button, *};"), ["flowy-app/src/foo.rs:1: avoid wildcard glob imports (flowy_ui::{Button, *}) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-app/src/foo.rs", "use crate::foo::*;"), ["flowy-app/src/foo.rs:1: avoid wildcard glob imports (crate::foo::*) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-app/src/foo.rs", "use crate::prelude::*;"), ["flowy-app/src/foo.rs:1: avoid wildcard glob imports (crate::prelude::*) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-app/src/foo.rs", "use flowy_ui::{components::{prelude::*}};"), ["flowy-app/src/foo.rs:1: avoid wildcard glob imports (flowy_ui::{components::{prelude::*}}) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-app/src/foo.rs", "pub use flowy_ui::prelude::*;"), ["flowy-app/src/foo.rs:1: avoid wildcard glob imports (flowy_ui::prelude::*) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-ui/src/lib.rs", "pub use tokens::context::*;"), []));
  check(() => assert.deepEqual(inspectWildcards("flowy-agent/src/foo.rs", "#[cfg(test)]\nmod tests;\nuse super::*;"), ["flowy-agent/src/foo.rs:3: avoid wildcard glob imports (super::*) in production modules"]));
  check(() => assert.deepEqual(inspectWildcards("flowy-agent/src/foo.rs", "#[cfg(test)]\nmod tests {\n    use super::*;\n}"), []));

  // Motion duration rules (including from_secs_f32 / from_secs_f64 / Duration::new)
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn anim() { Animation::new(Duration::from_millis(90)); }"), ["flowy-studio/src/example.rs:1: inline Duration::from_*/new inside Animation/TimedTransformation is forbidden; use flowy_ui::motion constants"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn anim() { Animation::new(Duration::from_secs_f32(0.15)); }"), ["flowy-studio/src/example.rs:1: inline Duration::from_*/new inside Animation/TimedTransformation is forbidden; use flowy_ui::motion constants"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn anim() { Animation::new(Duration::from_secs_f64(0.2)); }"), ["flowy-studio/src/example.rs:1: inline Duration::from_*/new inside Animation/TimedTransformation is forbidden; use flowy_ui::motion constants"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn anim() { Animation::new(Duration::new(0, 150_000_000)); }"), ["flowy-studio/src/example.rs:1: inline Duration::from_*/new inside Animation/TimedTransformation is forbidden; use flowy_ui::motion constants"]));
  check(() => assert.deepEqual(inspect("flowy-ui/src/icons/mod.rs", "fn spin() { TimedTransformation::rotation(std::time::Duration::from_millis(900), t); }"), ["flowy-ui/src/icons/mod.rs:1: inline Duration::from_*/new inside Animation/TimedTransformation is forbidden; use flowy_ui::motion constants"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn anim() { Animation::new(crate::motion::FAST); }"), []));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/shell/dock.rs", "fn anim() { Animation::new(std::time::Duration::from_millis(1600)); }"), ["flowy-app/src/app/shell/dock.rs:1: inline Duration::from_*/new inside Animation/TimedTransformation is forbidden; use flowy_ui::motion constants"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "#[cfg(test)]\nfn test_anim() { Animation::new(Duration::new(0, 90)); }"), []));

  // Raw text editor rules (text_input/text_area; Input::new & Textarea::new enforced by clippy.toml)
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "fn form() { text_input(\"a\", &s, &t); }"), ["flowy-app/src/example.rs:1: raw text_input() call exceeds baseline (1 > 0); use flowy_ui::{TextField, TextAreaField, RichTextarea, SearchField, text_area_with_padding}"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn form() { ui::text_area(\"a\", &s, &t); }"), ["flowy-studio/src/example.rs:1: raw text_area() call exceeds baseline (1 > 0); use flowy_ui::{TextField, TextAreaField, RichTextarea, SearchField, text_area_with_padding}"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn form() { ui::text_area_with_padding(\"a\", &s, &t, ui::editor_paddings()); }"), []));
  check(() => assert.deepEqual(inspect("flowy-studio/src/composer.rs", "fn prompt() { ui::RichTextarea::new(\"p\", &s, &t).token(|ctx, a, _, _| a.render_default_pill(ctx)); }"), []));
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/form_controls/editors.rs", "fn field() { text_input(\"a\", &s, &t); }"), []));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/auth/view.rs", "fn otp() { text_input(\"otp\", &s, &t); }"), []));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/auth/view.rs", "fn otp() { text_input(\"otp\", &s, &t); text_input(\"email\", &e, &t); }"), ["flowy-app/src/app/auth/view.rs:1: raw text_input() call exceeds baseline (2 > 1); use flowy_ui::{TextField, TextAreaField, RichTextarea, SearchField, text_area_with_padding}"]));
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/segmented_tabs.rs", "fn search() { text_input(\"q\", &s, &t); }"), ["flowy-ui/src/components/segmented_tabs.rs:1: raw text_input() call exceeds baseline (1 > 0); use flowy_ui::{TextField, TextAreaField, RichTextarea, SearchField, text_area_with_padding}"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/composer.rs", "fn prompt() { ui::RichTextarea::new(\"p\", &s, &t).token(|ctx, _, _, _| div().role(Role::Button)); }"), ["flowy-studio/src/composer.rs:1: inline token renderer must stay purely visual; gpui-base already attaches Role::Button + AccessibleAction::Click"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/composer.rs", "fn prompt() { ui::RichTextarea::new(\"p\", &s, &t).token(|ctx, _, _, _| div().role(Button)); }"), ["flowy-studio/src/composer.rs:1: inline token renderer must stay purely visual; gpui-base already attaches Role::Button + AccessibleAction::Click"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/composer.rs", "fn prompt() { ui::RichTextarea::new(\"p\", &s, &t).token(|ctx, _, _, _| Button::new(\"id\", \"lbl\", &t)); }"), ["flowy-studio/src/composer.rs:1: inline token renderer must stay purely visual; gpui-base already attaches Role::Button + AccessibleAction::Click"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/composer.rs", "fn prompt() { ui::InlineTokenHandlers::new().with_renderer(|ctx, _, _, _| interactive(\"id\", \"lbl\", &t)); }"), ["flowy-studio/src/composer.rs:1: inline token renderer must stay purely visual; gpui-base already attaches Role::Button + AccessibleAction::Click"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "#[cfg(test)]\nfn test_form() { text_input(\"a\", &s, &t); }"), []));

  // Direct modal_layer() / dialog() / .scrim() / .scrim_over_blur() forbidden outside flowy-ui
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "fn m() { theme::modal_layer(\"id\", content, &t); }"), ["flowy-app/src/example.rs:1: direct modal_layer() outside flowy-ui is forbidden; use flowy_ui::{ModalShell, SplitModalShell}"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn m() { dialog(\"id\", \"title\", &t); }"), ["flowy-studio/src/example.rs:1: direct dialog() outside flowy-ui is forbidden; use flowy_ui::{ModalShell, SplitModalShell}"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "fn dialog() {} fn m(s: &S) { s.dialog(); }"), []));
  check(() => assert.deepEqual(inspect("flowy-app/src/example.rs", "fn m(t: &ResolvedTheme) { div().bg(t.scrim()); }"), ["flowy-app/src/example.rs:1: direct .scrim() outside flowy-ui is forbidden; use flowy_ui::{ModalShell, SplitModalShell}"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/example.rs", "fn m(t: &ResolvedTheme) { div().bg(t.scrim_over_blur()); }"), ["flowy-studio/src/example.rs:1: direct .scrim_over_blur() outside flowy-ui is forbidden; use flowy_ui::{ModalShell, SplitModalShell}"]));
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/overlays/modal_shell.rs", "fn m() { modal_layer(\"id\", content, &t); dialog(\"id\", \"l\", &t); div().bg(t.scrim()).bg(t.scrim_over_blur()); }"), []));

  // Non-test window.viewport_size() shrink-only allowlist (flowy-ui/src/components/overlays/popover.rs: 1)
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/overlays/popover.rs", "fn p(w: &Window) { let _ = w.viewport_size(); }"), []));
  check(() => assert.deepEqual(inspect("flowy-ui/src/components/overlays/popover.rs", "fn p(w: &Window) { let _ = w.viewport_size(); let _ = w.viewport_size(); }"), ["flowy-ui/src/components/overlays/popover.rs:1: non-test .viewport_size() exceeds baseline (2 > 1); use flex layout or PrepaintBounds"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/skills/mine.rs", "fn p(w: &Window) { let _ = w.viewport_size(); }"), ["flowy-app/src/app/skills/mine.rs:1: non-test .viewport_size() exceeds baseline (1 > 0); use flex layout or PrepaintBounds"]));
  check(() => assert.deepEqual(inspect("flowy-ui/src/tokens/typeface.rs", "fn p(w: &Window) { let _ = w.viewport_size(); }"), ["flowy-ui/src/tokens/typeface.rs:1: non-test .viewport_size() exceeds baseline (1 > 0); use flex layout or PrepaintBounds"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/settings/mod.rs", "#[cfg(test)]\nfn t(w: &Window) { let _ = w.viewport_size(); }"), []));

  // Cross-platform font rules (Font::default(), UFCS Default::default(), and .font_family literals; gpui::font enforced by clippy.toml)
  check(() => assert.deepEqual(inspect("flowy-studio/src/markdown.rs", "fn p() { let _ = Font::default(); }"), ["flowy-studio/src/markdown.rs:1: use flowy_ui::{ui_font, ui_font_for_locale} instead of Font::default()"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/markdown.rs", "fn p() { let _ = gpui::Font::default(); }"), ["flowy-studio/src/markdown.rs:1: use flowy_ui::{ui_font, ui_font_for_locale} instead of Font::default()"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/markdown.rs", "fn p() { let _ = <gpui::Font as core::default::Default>::default(); }"), ["flowy-studio/src/markdown.rs:1: use flowy_ui::{ui_font, ui_font_for_locale} instead of Font::default()"]));
  check(() => assert.deepEqual(inspect("flowy-studio/src/markdown.rs", "fn p() { let _ = <Font as Default>::default(); }"), ["flowy-studio/src/markdown.rs:1: use flowy_ui::{ui_font, ui_font_for_locale} instead of Font::default()"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/auth/login_view.rs", "fn p() { div().font_family(\"Menlo\"); }"), ["flowy-app/src/app/auth/login_view.rs:1: hardcoded font family literal outside flowy-ui/src/tokens/typeface.rs is forbidden; use flowy_ui::{ui_font, ui_font_for_locale, mono_font}"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/auth/login_view.rs", "fn p() { div().font_family(/* macOS */ \"Menlo\"); }"), ["flowy-app/src/app/auth/login_view.rs:1: hardcoded font family literal outside flowy-ui/src/tokens/typeface.rs is forbidden; use flowy_ui::{ui_font, ui_font_for_locale, mono_font}"]));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/auth/login_view.rs", "fn p() { div().font_family(theme::mono_font().family).font(theme::ui_font_for_locale(\"zh-CN\")); }"), []));
  check(() => assert.deepEqual(inspect("flowy-ui/src/tokens/typeface.rs", "fn p() { div().font_family(\"Segoe UI\"); let _ = Font::default(); }"), []));
  check(() => assert.deepEqual(inspect("flowy-app/src/app/auth/login_view.rs", "#[cfg(test)]\nfn t() { div().font_family(\"Menlo\"); let _ = Font::default(); }"), []));

  // Locale placeholder parity and production .t() / .tf() call contracts
  const sampleLocale = {
    plain: "保存",
    brand: "欢迎使用 {product}",
    count: "需关注 ({count})",
    pair: "{a} / {b}",
  };
  check(() => assert.deepEqual(compareLocale("en.json", { plain: "Save", brand: "Welcome", count: "Attention ({count})", pair: "{b} - {a}" }, sampleLocale), []));
  check(() => assert.match(compareLocale("en.json", { plain: "Save", brand: "Welcome", count: "Attention", pair: "{a} / {b}" }, sampleLocale)[0], /placeholders \[\] do not match base \[count\]/));
  check(() => assert.match(compareLocale("en.json", { plain: "Save", brand: "Welcome", count: "Attention ({{count}})", pair: "{a} / {b}" }, sampleLocale)[0], /malformed placeholder braces/));
  check(() => assert.match(compareLocale("en.json", { plain: "Save", brand: "Welcome {{product}}", count: "Attention ({count})", pair: "{a} / {b}" }, sampleLocale)[0], /malformed placeholder braces/));
  check(() => assert.match(compareLocale("en.json", { plain: "Save {unclosed", brand: "Welcome", count: "Attention ({count})", pair: "{a} / {b}" }, sampleLocale)[0], /malformed placeholder braces/));
  check(() => assert.match(compareLocale("en.json", { plain: "Save }", brand: "Welcome", count: "Attention ({count})", pair: "{a} / {b}" }, sampleLocale)[0], /malformed placeholder braces/));
  check(() => assert.match(compareLocale("en.json", { plain: "Save {}", brand: "Welcome", count: "Attention ({count})", pair: "{a} / {b}" }, sampleLocale)[0], /malformed placeholder braces/));
  check(() => assert.match(compareLocale("en.json", { comma: "{a,b}" }, { comma: "{a} {b}" })[0], /placeholders \[a,b\] do not match base \[a, b\]/));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `fn f(&self, n: usize) { let _ = self.t("plain"); let _ = self.t("brand"); let _ = self.tf("count", &[("count", &n.to_string())]); }`, sampleLocale), []));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `fn f(&self) { let _ = self.t("missing.key"); }`, sampleLocale), [`flowy-studio/src/board/global_view.rs:1: unknown i18n key "missing.key" in .t()`]));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `fn f(&self) { let _ = self.t("count"); }`, sampleLocale), [`flowy-studio/src/board/global_view.rs:1: i18n key "count" requires .tf() for placeholders [count]`]));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `fn f(&self, x: &str) { let _ = self.tf("count", &[("wrong", x)]); }`, sampleLocale), [
    `flowy-studio/src/board/global_view.rs:1: i18n .tf("count", ...) is missing placeholders [count]`,
    `flowy-studio/src/board/global_view.rs:1: i18n .tf("count", ...) supplies unused placeholders [wrong]`,
  ]));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `fn f(&self, x: &str) { let _ = self.tf("pair", &[("a", x)]); }`, sampleLocale), [`flowy-studio/src/board/global_view.rs:1: i18n .tf("pair", ...) is missing placeholders [b]`]));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `fn f(&self, k: &str, vars: &[(&str, &str)]) { let _ = self.t(k); let _ = self.tf("count", vars); let _ = other.t("plain", 2); let _ = other.tf("not_a_key",); let _ = other.tf("not_a_key", 1, 2); let _ = other.tf("pair", &[("a", "x")], 1); let _ = self.tf("pair", &[("a", "x"), ("b", "y")][..1]); let _ = ..t("not_a_key"); }`, sampleLocale), []));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `fn f(&self) { let _ = self.t(/* comment */"count"); let _ = self.t(r"count"); let _ = self.t(r#"missing"#); let _ = self.t("bad\\"key"); let _ = self.tf("count", &[(r#"wrong"#, "1")]); }`, sampleLocale), [
    `flowy-studio/src/board/global_view.rs:1: i18n key "count" requires .tf() for placeholders [count]`,
    `flowy-studio/src/board/global_view.rs:1: i18n key "count" requires .tf() for placeholders [count]`,
    `flowy-studio/src/board/global_view.rs:1: unknown i18n key "missing" in .t()`,
    `flowy-studio/src/board/global_view.rs:1: unknown i18n key "bad"key" in .t()`,
    `flowy-studio/src/board/global_view.rs:1: i18n .tf("count", ...) is missing placeholders [count]`,
    `flowy-studio/src/board/global_view.rs:1: i18n .tf("count", ...) supplies unused placeholders [wrong]`,
  ]));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `fn f(&self) { let _ = self.t("plain"); }`, { plain: 123 }), []));
  check(() => assert.deepEqual(inspectI18nCalls("flowy-studio/src/board/global_view.rs", `#[cfg(test)]\nfn test_f(&self) { let _ = self.t("count"); }`, sampleLocale), []));

  // Icon & SVG symmetry + production-usage contracts (lucide_icons! + file_type_icons!)
  const sampleIconsRs = [
    "macro_rules! lucide_icons { ($($n:ident => $f:literal),+) => {} }",
    "lucide_icons! {",
    "    check => \"check.svg\",",
    "    bell => \"bell.svg\",",
    "}",
    "macro_rules! file_type_icons { ($($n:ident => $f:literal),+) => {} }",
    "file_type_icons! {",
    "    pdf_file => \"PDF.svg\",",
    "}",
  ].join("\n");
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["bell.svg", "check.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        { relPath: "flowy-ui/src/icons/mod.rs", source: sampleIconsRs },
        { relPath: "flowy-app/src/a.rs", source: "fn a() { theme::icons::check(); icons::bell(); flowy_ui::icons::pdf_file(); }" },
      ],
    }),
    [],
    "symmetric icons with production callers pass",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["bell.svg", "check.svg", "orphan.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        { relPath: "flowy-app/src/a.rs", source: "fn a() { icons::check(); icons::bell(); icons::pdf_file(); }" },
      ],
    }),
    ["flowy-ui/assets/icons/orphan.svg: orphan SVG is not declared in lucide_icons! (flowy-ui/src/icons/mod.rs)"],
    "orphan Lucide SVG fails",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["check.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        { relPath: "flowy-app/src/a.rs", source: "fn a() { icons::check(); icons::bell(); icons::pdf_file(); }" },
      ],
    }),
    ["flowy-ui/src/icons/mod.rs: lucide_icons! entry bell references missing SVG assets/icons/bell.svg"],
    "missing Lucide SVG fails",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["bell.svg", "check.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        { relPath: "flowy-ui/src/icons/mod.rs", source: sampleIconsRs },
        { relPath: "flowy-app/src/a.rs", source: "fn a() { icons::check(); icons::pdf_file(); }" },
      ],
    }),
    ["flowy-ui/src/icons/mod.rs: lucide_icons! icon bell (bell.svg) has 0 production references"],
    "zero-caller icon fails even when icons/mod.rs itself is in productionSources",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["bell.svg", "check.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        {
          relPath: "flowy-app/src/a.rs",
          source: "use flowy_ui::icons::bell;\nfn a() { icons::check(); icons::pdf_file(); }\n#[cfg(test)]\nmod tests { fn t() { icons::bell(); bell(); } }",
        },
      ],
    }),
    ["flowy-ui/src/icons/mod.rs: lucide_icons! icon bell (bell.svg) has 0 production references"],
    "test-only caller and unused use import cannot satisfy production usage",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["bell.svg", "check.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        {
          relPath: "flowy-app/src/a.rs",
          source: "// flowy_ui::icons::bell()\nfn a() { let _ = \"icons::bell()\"; icons::check(); icons::pdf_file(); }",
        },
      ],
    }),
    ["flowy-ui/src/icons/mod.rs: lucide_icons! icon bell (bell.svg) has 0 production references"],
    "comment and string mentions cannot satisfy production usage",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["bell.svg", "check.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        {
          relPath: "flowy-app/src/a.rs",
          source: "use flowy_ui::icons::{bell};\nuse flowy_ui::icons::check as tick;\nuse flowy_ui::{icons as ic};\nfn a() { bell(); tick(); ic::pdf_file(); }",
        },
      ],
    }),
    [],
    "valid imported use flowy_ui::icons::{...}, alias, and module alias pass",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["bell.svg", "check.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        {
          relPath: "flowy-app/src/a.rs",
          source: "use flowy_ui::icons::bell;\nfn bell() {}\nfn a(x: S, bell: i32) { x.bell(); other::bell(); icons::check(); icons::pdf_file(); }",
        },
      ],
    }),
    ["flowy-ui/src/icons/mod.rs: lucide_icons! icon bell (bell.svg) has 0 production references"],
    "method calls, other module paths, declarations, and param names do not falsely satisfy imported icon usage",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs,
      lucideSvgs: ["bell.svg", "check.svg"],
      fileTypeSvgs: ["EXTRA.svg"],
      productionSources: [
        { relPath: "flowy-app/src/a.rs", source: "fn a() { icons::check(); icons::bell(); }" },
      ],
    }),
    [
      "flowy-ui/src/icons/mod.rs: file_type_icons! entry pdf_file references missing SVG assets/file-types/PDF.svg",
      "flowy-ui/src/icons/mod.rs: file_type_icons! icon pdf_file (PDF.svg) has 0 production references",
      "flowy-ui/assets/file-types/EXTRA.svg: orphan SVG is not declared in file_type_icons! (flowy-ui/src/icons/mod.rs)",
    ],
    "file_type_icons! missing SVG, zero-caller, and orphan SVG all fail",
  ));
  check(() => assert.deepEqual(
    inspectIcons({
      iconsSource: sampleIconsRs.replace("bell => \"bell.svg\",", "// bell => \"bell.svg\","),
      lucideSvgs: ["bell.svg", "check.svg"],
      fileTypeSvgs: ["PDF.svg"],
      productionSources: [
        { relPath: "flowy-app/src/a.rs", source: "fn a() { icons::check(); icons::pdf_file(); }" },
      ],
    }),
    ["flowy-ui/assets/icons/bell.svg: orphan SVG is not declared in lucide_icons! (flowy-ui/src/icons/mod.rs)"],
    "commented-out macro entry does not hide an orphan SVG",
  ));

  // Zero-GPUI purity gate for flowy-studio-ports/src/ (and legacy flowy-studio/src/ports/)
  const portsPurityMsg = "flowy-studio-ports/src/ must stay zero-GPUI pure read models (forbidden gpui/gpui_kit/flowy_ui/flowy_i18n reference)";
  check(() => assert.deepEqual(
    inspectPortsPurity(
      "flowy-studio-ports/src/context_report.rs",
      "// Never import gpui::Rgba, gpui_kit, flowy_ui, or flowy_i18n here.\npub fn pure_label() -> &'static str { \"gpui::div gpui_kit flowy_ui flowy_i18n\" }\n#[cfg(test)]\nmod tests { use gpui::px; fn t() { let _ = px(4.); } }",
    ),
    [],
    "clean ports file with comments, strings, and #[cfg(test)] passes",
  ));
  check(() => assert.deepEqual(
    inspectPortsPurity(
      "flowy-studio/src/board/context_report.rs",
      "use gpui::Rgba; use gpui_kit::div; use flowy_ui as theme; use flowy_i18n::I18n;",
    ),
    [],
    "non-ports file may use gpui, gpui_kit, flowy_ui, and flowy_i18n",
  ));
  check(() => assert.deepEqual(
    inspectPortsPurity(
      "flowy-studio-ports/src/bad.rs",
      [
        "use gpui;",
        "extern crate gpui;",
        "use {gpui as g};",
        "use ::{gpui as g2};",
        "fn a() { let _ = gpui::px(4.); }",
        "use gpui_kit::div;",
        "use flowy_ui as theme;",
        "use flowy_i18n::I18n;",
      ].join("\n"),
    ),
    [
      `flowy-studio-ports/src/bad.rs:1: ${portsPurityMsg}`,
      `flowy-studio-ports/src/bad.rs:2: ${portsPurityMsg}`,
      `flowy-studio-ports/src/bad.rs:3: ${portsPurityMsg}`,
      `flowy-studio-ports/src/bad.rs:4: ${portsPurityMsg}`,
      `flowy-studio-ports/src/bad.rs:5: ${portsPurityMsg}`,
      `flowy-studio-ports/src/bad.rs:6: ${portsPurityMsg}`,
      `flowy-studio-ports/src/bad.rs:7: ${portsPurityMsg}`,
      `flowy-studio-ports/src/bad.rs:8: ${portsPurityMsg}`,
    ],
    "ports violations for bare use/extern/braced gpui, gpui::, gpui_kit, flowy_ui, and flowy_i18n are rejected",
  ));
  check(() => assert.deepEqual(
    inspectPortsPurity(
      "flowy-studio-ports\\src\\nested\\win_bad.rs",
      "use gpui_kit::div;",
    ),
    [`flowy-studio-ports/src/nested/win_bad.rs:1: ${portsPurityMsg}`],
    "Windows backslash ports crate path cannot bypass purity check",
  ));
  check(() => assert.deepEqual(
    inspectPortsPurity(
      "flowy-studio\\src\\ports\\nested\\win_bad.rs",
      "use gpui_kit::div;",
    ),
    [`flowy-studio/src/ports/nested/win_bad.rs:1: ${portsPurityMsg}`],
    "legacy flowy-studio/src/ports/ path stays guarded against regression",
  ));

  // Raw std::fs production gate (only flowy-core/src/{fs,persistence}.rs exempt)
  check(() => assert.deepEqual(
    inspectRawStdFs(
      "flowy-core/src/fs.rs",
      "use std::fs::{self, File, OpenOptions};\npub fn read(p: &Path) { let _ = std::fs::read(p); let _ = File::open(p); let _ = OpenOptions::new().open(p); }",
    ),
    [],
    "flowy-core/src/fs.rs is exempt as the unified gateway",
  ));
  check(() => assert.deepEqual(
    inspectRawStdFs(
      "flowy-core\\src\\persistence.rs",
      "use std::fs::{self, OpenOptions};\npub fn w(p: &Path) { let _ = fs::rename(p, p); let _ = OpenOptions::new().write(true).open(p); }",
    ),
    [],
    "flowy-core/src/persistence.rs is exempt on Windows backslash paths too",
  ));
  check(() => assert.deepEqual(
    inspectRawStdFs(
      "flowy-agent/src/good.rs",
      [
        "use flowy_core::fs;",
        "use std::fs::{DirEntry, File, Metadata, OpenOptions, Permissions, ReadDir, TryLockError};",
        "// std::fs::read(p) File::open(p) OpenOptions::new().open(p)",
        "pub fn ok(p: &Path, opts: &OpenOptions) {",
        "  let _ = \"std::fs::write File::create\";",
        "  let _ = fs::read(p);",
        "  let _ = fs::write(p, b\"ok\");",
        "  let mut local = OpenOptions::new();",
        "  local.read(true);",
        "  let _ = fs::open_with(p, &local);",
        "  let _ = fs::open_with(p, opts);",
        "  let _ = tokio::fs::File::open(p);",
        "  let _ = tokio::fs::OpenOptions::new().read(true).open(p);",
        "  let mut t_opts = tokio::fs::OpenOptions::new();",
        "  let _ = t_opts.read(true).open(p);",
        "}",
        "pub async fn ok_tokio_param(opts: &tokio::fs::OpenOptions, p: &Path) {",
        "  let _ = opts.open(p).await;",
        "}",
        "#[cfg(test)]",
        "mod tests {",
        "  use std::fs;",
        "  fn t(p: &Path) { let _ = fs::read(p); let _ = File::open(p); let _ = OpenOptions::new().open(p); }",
        "}",
      ].join("\n"),
    ),
    [],
    "flowy_core::fs, std::fs type imports, comments, strings, qualified tokio::fs::{File,OpenOptions}, and #[cfg(test)] pass",
  ));
  check(() => assert.deepEqual(
    inspectRawStdFs(
      "flowy-agent/src/good_tokio_imports.rs",
      [
        "use tokio::fs::{File, OpenOptions};",
        "pub async fn ok(p: &Path, opts: &OpenOptions) {",
        "  let _ = File::open(p).await;",
        "  let _ = OpenOptions::new().read(true).open(p).await;",
        "  let mut local = OpenOptions::new();",
        "  let _ = local.read(true).open(p).await;",
        "  let _ = OpenOptions::open(&local, p).await;",
        "  let _ = opts.open(p).await;",
        "}",
      ].join("\n"),
    ),
    [],
    "unqualified File/OpenOptions imported from tokio::fs do not false-positive",
  ));
  check(() => {
    const issues = inspectRawStdFs(
      "flowy-agent/src/mixed_tokio_and_std.rs",
      [
        "use tokio::fs::{File, OpenOptions};",
        "pub async fn mixed(p: &Path) {",
        "  let _ = File::open(p).await;",
        "  let _ = std::fs::File::open(p);",
        "  let _ = std::fs::OpenOptions::new().read(true).open(p);",
        "}",
      ].join("\n"),
    );
    assert.equal(issues.length, 2, `expected 2 qualified std::fs violations alongside tokio::fs imports, got ${issues.length}:\n${issues.join("\n")}`);
  });
  check(() => {
    const issues = inspectRawStdFs(
      "flowy-agent/src/std_alias_only.rs",
      "use std as s;\nfn f(p: &Path) { let _ = s::fs::read(p); }",
    );
    assert.equal(issues.length, 1, `expected 1 violation for \`use std as s; s::fs::read\`, got ${issues.length}:\n${issues.join("\n")}`);
    assert.ok(issues[0].includes("s::fs::read") && issues[0].includes("flowy_core::fs"));
  });
  check(() => {
    const issues = inspectRawStdFs(
      "flowy-agent/src/bad.rs",
      [
        "use std as s;",
        "use std::fs;",
        "use std::fs::read_to_string;",
        "use std::{fs::write, io};",
        "use std::fs as raw_fs;",
        "use std::fs::File as StdFile;",
        "use std::fs::OpenOptions as StdOpts;",
        "fn via_param(opts: &OpenOptions, p: &Path) {",
        "  let _ = opts.open(p);",
        "}",
        "fn via_std_param<'a>(opts: &'a mut std::fs::OpenOptions, p: &Path) {",
        "  let _ = opts.write(true).open(p);",
        "}",
        "fn bad(p: &Path) {",
        "  let _ = std::fs::read(p);",
        "  let _ = ::std::fs::remove_file(p);",
        "  let _ = s::fs::read(p);",
        "  let _ = fs::metadata(p);",
        "  let _ = raw_fs::rename(p, p);",
        "  let _ = File::open(p);",
        "  let _ = File::create(p);",
        "  let _ = File::create_new(p);",
        "  let _ = StdFile::open(p);",
        "  let _ = OpenOptions::new().read(true).open(p);",
        "  let mut o = StdOpts::new();",
        "  o.write(true);",
        "  let _ = o.open(p);",
        "  let mut chained = OpenOptions::new();",
        "  let _ = chained.read(true).open(p);",
        "  let mut multi = OpenOptions::new();",
        "  let _ = multi",
        "    .write(true)",
        "    .create(true)",
        "    .open(p);",
        "  let borrowed = &mut OpenOptions::new();",
        "  let _ = borrowed.read(true).open(p);",
        "  let _ = OpenOptions::open(&o, p);",
        "}",
      ].join("\n"),
    );
    assert.equal(issues.length, 21, `expected 21 raw std::fs violations, got ${issues.length}:\n${issues.join("\n")}`);
    assert.ok(issues.every(line => line.includes("flowy_core::fs")), "every violation points to flowy_core::fs");
  });

  // Raw reqwest client production gate (only flowy-net/src/* exempt)
  check(() => assert.deepEqual(
    inspectRawReqwestClient(
      "flowy-net/src/safe_http/mod.rs",
      "pub fn build() { let _ = reqwest::Client::builder().no_proxy().build(); let _ = reqwest::Client::new(); }",
    ),
    [],
    "flowy-net/src/* is exempt as the unified HTTP gateway",
  ));
  check(() => assert.deepEqual(
    inspectRawReqwestClient(
      "flowy-agent-core/src/good.rs",
      [
        "use reqwest::Client;",
        "use flowy_net::configure_async;",
        "// reqwest::Client::new() Client::builder().build()",
        "pub fn ok() {",
        "  let _ = \"reqwest::Client::new()\";",
        "  let _ = flowy_net::blocking_client();",
        "  let _ = flowy_net::async_client();",
        "  let _ = flowy_net::configure(reqwest::blocking::Client::builder().timeout(t)).build();",
        "  let _ = flowy_net::configure_async(Client::builder().connect_timeout(t)).build();",
        "  let _ = configure_async(Client::builder()).build();",
        "  let builder = Client::builder().connect_timeout(t);",
        "  let _ = flowy_net::configure_async(builder).build();",
        "  let _ = AuthClient::new(cfg);",
        "}",
        "#[cfg(test)]",
        "mod tests {",
        "  use reqwest::Client;",
        "  fn t() { let _ = Client::new(); let _ = Client::builder().no_proxy().build(); }",
        "}",
      ].join("\n"),
    ),
    [],
    "flowy_net::configure*, blocking/async_client, comments, strings, non-reqwest clients, and #[cfg(test)] pass",
  ));
  check(() => {
    const issues = inspectRawReqwestClient(
      "flowy-agent-core/src/bad.rs",
      [
        "use reqwest::{Client, ClientBuilder, get};",
        "use reqwest::blocking::Client as BlockingClient;",
        "pub fn bad() {",
        "  let _ = reqwest::Client::new();",
        "  let _ = reqwest::blocking::Client::default();",
        "  let _ = reqwest::get(\"https://example.com\");",
        "  let _ = reqwest::blocking::get(\"https://example.com\");",
        "  let _ = Client::new();",
        "  let _ = BlockingClient::new();",
        "  let _ = reqwest::Client::builder().build();",
        "  let _ = ClientBuilder::new().build();",
        "  let b = Client::builder();",
        "  let _ = b.build();",
        "}",
      ].join("\n"),
    );
    assert.equal(issues.length, 10, `expected 10 raw reqwest violations, got ${issues.length}:\n${issues.join("\n")}`);
    assert.ok(issues.every(line => line.includes("flowy_net::configure")), "every violation points to flowy_net::configure");
  });

  selfTestModuleNaming(check);
  selfTestArchitectureGates(check);

  console.log(`UI contract scanner: ${count} fixture assertions passed`);
}

const uiCrates = new Set(["flowy-ui", "flowy-library", "flowy-composer", "flowy-board", "flowy-app", "flowy-studio", "flowy-desktop", "flowy-create"]);

function loadWorkspaceProductionSources() {
  const cratesRoot = join(root, "crates");
  const crates = readdirSync(cratesRoot, { withFileTypes: true })
    .filter(entry => entry.isDirectory())
    .map(entry => entry.name)
    .sort();
  return crates.flatMap(crateName =>
    collectCrateProductionSources(cratesRoot, crateName).map(({ relPath, source }) => ({
      crateName,
      relPath,
      source,
      prepared: { production: stripTestCode(source) },
    })),
  );
}

function sourceEntryIssues({ crateName, relPath, source, prepared }, baseLocale) {
  const checkUi = uiCrates.has(crateName);
  return [
    ...(checkUi ? inspect(relPath, source, prepared) : []),
    ...inspectModuleNaming(relPath),
    ...inspectGodStructSpread(relPath, prepared),
    ...inspectTopLevelModPubSuper(relPath, prepared),
    ...inspectTypesRsSize(relPath, source, prepared),
    ...inspectLegacyThemeRender(crateName, relPath, prepared),
    ...inspectI18nCalls(relPath, source, baseLocale, prepared),
    ...inspectWildcards(relPath, source, prepared),
    ...inspectUnwraps(relPath, source, prepared),
    ...inspectRawStdFs(relPath, source, prepared),
    ...inspectRawReqwestClient(relPath, source, prepared),
    ...inspectPortsPurity(relPath, source, prepared),
  ];
}

if (process.argv.includes("--self-test")) {
  selfTest();
} else {
  const dagIssues = inspectCrateLayerDag(join(root, "crates"));
  if (!dagIssues.length) process.send?.("ui-dag-ok");
  const baseState = loadBaseLocale();
  const workspaceSources = loadWorkspaceProductionSources();
  const issues = [
    ...workspaceSources.flatMap(entry => sourceEntryIssues(entry, baseState.base)),
    ...inspectStaleArchitectureAllowlists(workspaceSources),
    ...inspectStaleUiAllowlists(workspaceSources),
    ...dagIssues,
    ...inspectDesktopHotpatchDirectDeps(join(root, "crates")),
    ...localeIssues(baseState),
    ...iconIssues(workspaceSources),
  ];
  const warnings = workspaceSources.flatMap(entry =>
    inspectProdFileSizeWarnings(entry.crateName, entry.relPath, entry.source, entry.prepared),
  );
  const warningLines = formatProdFileSizeWarnings(warnings, {
    verbose: process.argv.includes("--verbose-warnings"),
  });
  if (warningLines.length) {
    console.warn(warningLines.join("\n"));
  }
  if (issues.length) {
    console.error(issues.join("\n"));
    process.exitCode = 1;
  } else console.log("Flowy 1.8 UI contracts passed");
}
