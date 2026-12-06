/**
 * Flowy 1.8 anti-bloat architecture CI gates:
 * 1. God Struct spread cap (forbids new inherent `impl StudioPanel` / `impl FlowyApp`
 *    outside core files and shrink-only legacy ledgers).
 * 2. Production file size cap (800 non-test lines across UI architecture crates,
 *    with a shrink-only legacy ledger).
 * 3. Shrink-only stale allowlist detection (forces contributors to delete retired
 *    ledger entries as soon as files are decomposed or deleted).
 * 4. Crate layer DAG enforcement (prevents reverse runtime dependencies in Cargo.toml).
 * 5. Legacy theme-render anti-regression guard (forbids new `pub fn render(...)`
 *    or `pub fn render_interactive(...)` in `flowy-ui/src/`).
 *
 * Safe to import from Bun or Node.
 */
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { codeOnly, stripTestCode, testItemEnd } from "./rust-scan.mjs";

export const UI_ARCH_CRATES = new Set([
  "flowy-ui",
  "flowy-studio",
  "flowy-app",
  "flowy-desktop",
  "flowy-shell",
  "flowy-i18n",
  "flowy-studio-ports",
  "flowy-library",
  "flowy-composer",
  "flowy-board",
]);

export const PROD_FILE_MAX_LINES = 800;

export const STUDIO_PANEL_CORE_FILES = new Set([
  "flowy-studio/src/panel/board_bridge.rs",
  "flowy-studio/src/panel/coordination.rs",
  "flowy-studio/src/panel/init.rs",
  "flowy-studio/src/panel/mod.rs",
  "flowy-studio/src/panel/nav.rs",
  "flowy-studio/src/panel/pump.rs",
  "flowy-studio/src/panel/render.rs",
  "flowy-studio/src/panel/submit.rs",
]);

export const FLOWY_APP_CORE_FILES = new Set([
  "flowy-app/src/app/bootstrap.rs",
  "flowy-app/src/app/init.rs",
  "flowy-app/src/app/mod.rs",
  "flowy-app/src/app/overlays.rs",
  "flowy-app/src/app/render.rs",
  "flowy-app/src/app/studio_bridge.rs",
]);

// Shrink-only legacy ledger of files outside STUDIO_PANEL_CORE_FILES that still
// carry inherent `impl StudioPanel` blocks. Never add new entries; remove each
// entry in the same PR that finishes extracting it.
export const STUDIO_PANEL_LEGACY_ALLOWLIST = new Set([
  "flowy-studio/src/automation_page.rs",
  "flowy-studio/src/drawer/diagnostics/context_pane.rs",
  "flowy-studio/src/drawer/diagnostics/context_summary.rs",
  "flowy-studio/src/drawer/diagnostics/mod.rs",
  "flowy-studio/src/drawer/execution_steps.rs",
  "flowy-studio/src/drawer/file_preview/office.rs",
  "flowy-studio/src/drawer/file_preview/render.rs",
  "flowy-studio/src/drawer/hub_view.rs",
  "flowy-studio/src/drawer/shell.rs",
  "flowy-studio/src/drawer/tab_bar.rs",
  "flowy-studio/src/drawer/work_inspector.rs",
  "flowy-studio/src/panel/drawer.rs",
  "flowy-studio/src/panel/drawer/diagnostics.rs",
  "flowy-studio/src/panel/drawer/preview.rs",
  "flowy-studio/src/panel/drawer/steps.rs",
  "flowy-studio/src/panel/drawer/workspace_sync.rs",
  "flowy-studio/src/studio.rs",
  "flowy-studio/src/work_actions.rs",
]);

// Shrink-only legacy ledger of files outside FLOWY_APP_CORE_FILES that still
// carry inherent `impl FlowyApp` blocks. Never add new entries; remove each
// entry in the same PR that finishes extracting it.
export const FLOWY_APP_LEGACY_ALLOWLIST = new Set([
  "flowy-app/src/app/auth/login_controller.rs",
  "flowy-app/src/app/auth/login_view.rs",
  "flowy-app/src/app/notifications/popover.rs",
  "flowy-app/src/app/notifications/sync.rs",
  "flowy-app/src/app/personalization/canvas.rs",
  "flowy-app/src/app/personalization/memory.rs",
  "flowy-app/src/app/personalization/mod.rs",
  "flowy-app/src/app/personalization/profile.rs",
  "flowy-app/src/app/personalization/tabs.rs",
  "flowy-app/src/app/runtime/automation.rs",
  "flowy-app/src/app/runtime/cloud_sync.rs",
  "flowy-app/src/app/runtime/ota.rs",
  "flowy-app/src/app/settings/appearance.rs",
  "flowy-app/src/app/settings/invite.rs",
  "flowy-app/src/app/settings/mod.rs",
  "flowy-app/src/app/shell/account_menu.rs",
  "flowy-app/src/app/shell/artifact_preview.rs",
  "flowy-app/src/app/shell/conversation_actions.rs",
  "flowy-app/src/app/shell/dock.rs",
  "flowy-app/src/app/shell/library_actions.rs",
  "flowy-app/src/app/shell/quick_search.rs",
  "flowy-app/src/app/shell/top_bar.rs",
  "flowy-app/src/app/skills/catalog.rs",
  "flowy-app/src/app/skills/detail_dialogs.rs",
  "flowy-app/src/app/skills/jobs.rs",
  "flowy-app/src/app/skills/mine.rs",
  "flowy-app/src/app/skills/shelf_dialog.rs",
  "flowy-app/src/app/skills/shelf_loader.rs",
  "flowy-app/src/app/skills/shelf_view.rs",
]);

// Shrink-only legacy ledger of UI architecture production files exceeding
// PROD_FILE_MAX_LINES (800 non-test lines). Values are exact baseline caps;
// never raise a cap or add new files, and remove entries once <= 800 lines.
export const PROD_FILE_LINE_ALLOWLIST = new Map([
  ["flowy-app/src/app/runtime/cloud_sync.rs", 1298],
  ["flowy-app/src/app/runtime/ota.rs", 910],
  ["flowy-app/src/app/settings/mod.rs", 936],
  ["flowy-app/src/app/shell/conversation_actions.rs", 952],
  ["flowy-app/src/app/shell/dock.rs", 1298],
  ["flowy-app/src/app/shell/quick_search.rs", 933],
  ["flowy-desktop/src/migration.rs", 1306],
  ["flowy-studio/src/drawer/execution_steps.rs", 1348],
  ["flowy-studio/src/drawer/hub_view.rs", 1388],
  ["flowy-studio/src/drawer/work_inspector.rs", 895],
  ["flowy-studio/src/feed/cards.rs", 946],
  ["flowy-studio/src/feed/mod.rs", 1336],
  ["flowy-studio/src/feed/process_blocks.rs", 807],
  ["flowy-studio/src/panel/nav.rs", 880],
  ["flowy-studio/src/panel/submit.rs", 1061],
  ["flowy-studio/src/work_actions.rs", 1485],
  ["flowy-ui/src/components/scroll.rs", 1122],
  ["flowy-ui/src/tokens/motion.rs", 839],
  ["flowy-ui/src/window/backdrop_blur.rs", 955],
  ["flowy-ui/src/window/top_bar.rs", 870],
]);

const ALLOWED_HOST_TRAITS = new Set(["Debug", "Render", "EventEmitter", "Focusable"]);
const HOST_WRAPPER_TYPES = new Set([
  "Context",
  "WeakEntity",
  "Entity",
  "Box",
  "Arc",
  "Rc",
  "Ref",
  "RefMut",
]);

function extractTraitName(rawTraitSpec) {
  const cleaned = rawTraitSpec.trim().replace(/^[?!]\s*/, "");
  const withoutGenerics = cleaned.split("<")[0].trim();
  const segments = withoutGenerics
    .split("::")
    .map((s) => s.trim())
    .filter(Boolean);
  return segments.at(-1) ?? "";
}

/** Advance past a balanced `<...>` generic list starting at `openIdx` (`code[openIdx] === '<'`). */
function skipBalancedAngles(code, openIdx) {
  let angle = 0;
  let paren = 0;
  let brace = 0;
  for (let i = openIdx; i < code.length; i++) {
    const ch = code[i];
    if (ch === "(") paren++;
    else if (ch === ")" && paren > 0) paren--;
    else if (ch === "{") brace++;
    else if (ch === "}" && brace > 0) brace--;
    else if (paren === 0 && brace === 0) {
      if (ch === "<") angle++;
      else if (ch === ">") {
        // Ignore `->` and `=>` inside type signatures.
        const prev = i > 0 ? code[i - 1] : "";
        if (prev === "-" || prev === "=") continue;
        angle--;
        if (angle === 0) return i + 1;
      }
    }
  }
  return code.length;
}

/** Match `typeName` as a standalone Rust type identifier (not `Sub${typeName}`). */
function containsStandaloneType(fragment, typeName) {
  const re = new RegExp(`(?<![\\w])${typeName}\\b`);
  return re.test(fragment);
}

/** True when `impl` at `idx` starts an item block (not type-position `impl Trait`). */
function isImplItemPosition(code, idx) {
  let i = idx - 1;
  while (i >= 0 && /\s/.test(code[i])) i--;
  if (i < 0) return true;
  // Allow `unsafe impl` / `default impl` modifiers at item start.
  if (/\w/.test(code[i])) {
    const end = i + 1;
    while (i >= 0 && /\w/.test(code[i])) i--;
    const word = code.slice(i + 1, end);
    if (word !== "unsafe" && word !== "default") return false;
    while (i >= 0 && /\s/.test(code[i])) i--;
    if (i < 0) return true;
  }
  return code[i] === "{" || code[i] === "}" || code[i] === ";" || code[i] === "]";
}

/** Scan `impl` headers in `code` with balanced `<...>` tracking for inherent & trait impls on `typeName`. */
function scanHostImplViolations(rule, normalized, production, code) {
  const issues = [];
  const checkExtTraits = normalized.startsWith(rule.ownerPrefix);
  const implRe = /\bimpl\b/g;
  for (const match of code.matchAll(implRe)) {
    if (!isImplItemPosition(code, match.index)) continue;
    let cursor = match.index + match[0].length;
    while (cursor < code.length && /\s/.test(code[cursor])) cursor++;
    if (code[cursor] === "<") {
      cursor = skipBalancedAngles(code, cursor);
    }
    const headerStart = cursor;
    let angle = 0;
    let paren = 0;
    let brace = 0;
    let forIndex = -1;
    let headerEnd = -1;
    for (let i = headerStart; i < code.length; i++) {
      const ch = code[i];
      if (ch === "(") paren++;
      else if (ch === ")") {
        if (paren === 0 && angle === 0 && brace === 0) break;
        if (paren > 0) paren--;
      } else if (ch === "{") {
        if (angle === 0 && paren === 0 && brace === 0) {
          headerEnd = i;
          break;
        }
        brace++;
      } else if (ch === "}") {
        if (brace > 0) brace--;
      } else if (ch === ";" && angle === 0 && paren === 0 && brace === 0) {
        break;
      } else if (paren === 0 && brace === 0) {
        if (ch === "<") angle++;
        else if (ch === ">") {
          const prev = i > 0 ? code[i - 1] : "";
          if (prev !== "-" && prev !== "=" && angle > 0) angle--;
        } else if (
          angle === 0 &&
          forIndex < 0 &&
          code.slice(i, i + 3) === "for" &&
          (i === headerStart || !/\w/.test(code[i - 1])) &&
          (i + 3 >= code.length || !/\w/.test(code[i + 3]))
        ) {
          forIndex = i;
        }
      }
    }
    if (headerEnd < 0) continue;
    const line = production.slice(0, match.index).split("\n").length;
    if (forIndex < 0) {
      const target = code.slice(headerStart, headerEnd).split(/\bwhere\b/)[0];
      if (containsStandaloneType(target, rule.typeName)) {
        issues.push(
          `${normalized}:${line}: new inherent 'impl ${rule.typeName}' outside ${rule.coreLabel} is forbidden — ${rule.guidance}; see flowy18_wip/docs/conventions.md`,
        );
      }
    } else if (checkExtTraits) {
      const traitPart = code.slice(headerStart, forIndex).trim();
      const targetPart = code.slice(forIndex + 3, headerEnd).split(/\bwhere\b/)[0];
      if (!containsStandaloneType(targetPart, rule.typeName)) continue;
      const traitName = extractTraitName(traitPart);
      if (ALLOWED_HOST_TRAITS.has(traitName)) continue;
      issues.push(
        `${normalized}:${line}: extension trait 'impl ${traitName} for ${rule.typeName}' outside ${rule.coreLabel} is forbidden — ${rule.guidance}; see flowy18_wip/docs/conventions.md`,
      );
    }
  }
  return issues;
}

/** Scan same-crate `&[mut] Host`, `*[const|mut] Host`, and wrapper generics (`Context`/`WeakEntity`/`Entity`/`Box`/`Arc`/`Rc`/`Ref`/`RefMut`) referencing `typeName`. */
function scanHostRefViolations(rule, normalized, production, code) {
  if (!normalized.startsWith(rule.ownerPrefix)) return [];
  const issues = [];
  const seenLines = new Set();
  const pushAt = (offset) => {
    const line = production.slice(0, offset).split("\n").length;
    if (seenLines.has(line)) return;
    seenLines.add(line);
    issues.push(
      `${normalized}:${line}: free-function/helper reference to '${rule.typeName}' outside ${rule.coreLabel} is forbidden — ${rule.guidance}; see flowy18_wip/docs/conventions.md`,
    );
  };

  rule.directPtrRegex.lastIndex = 0;
  for (const match of code.matchAll(rule.directPtrRegex)) {
    pushAt(match.index);
  }

  const wrapperRe = /\b([A-Z]\w*)\s*</g;
  for (const match of code.matchAll(wrapperRe)) {
    if (!HOST_WRAPPER_TYPES.has(match[1])) continue;
    const openIdx = match.index + match[0].length - 1;
    const closeEnd = skipBalancedAngles(code, openIdx);
    const inner = code.slice(openIdx + 1, Math.max(openIdx + 1, closeEnd - 1));
    if (containsStandaloneType(inner, rule.typeName)) {
      pushAt(match.index);
    }
  }
  return issues;
}

const directHostPtrRegex = (typeName) =>
  new RegExp(
    `(?:&\\s*(?:(?:'\\w+\\s+)?(?:mut\\s+)?)?|\\*\\s*(?:const|mut)\\s+)(?:\\(\\s*)*(?:::\\s*)?(?:\\w+\\s*::\\s*)*${typeName}\\b`,
    "g",
  );

const GOD_STRUCT_RULES = [
  {
    key: "studioPanel",
    typeName: "StudioPanel",
    ownerPrefix: "flowy-studio/src/",
    allowlistName: "STUDIO_PANEL_LEGACY_ALLOWLIST",
    coreFiles: STUDIO_PANEL_CORE_FILES,
    legacyAllowlist: STUDIO_PANEL_LEGACY_ALLOWLIST,
    directPtrRegex: directHostPtrRegex("StudioPanel"),
    coreLabel: "core panel files",
    guidance: "extract a RenderOnce/Entity component or pure state module instead",
  },
  {
    key: "flowyApp",
    typeName: "FlowyApp",
    ownerPrefix: "flowy-app/src/",
    allowlistName: "FLOWY_APP_LEGACY_ALLOWLIST",
    coreFiles: FLOWY_APP_CORE_FILES,
    legacyAllowlist: FLOWY_APP_LEGACY_ALLOWLIST,
    directPtrRegex: directHostPtrRegex("FlowyApp"),
    coreLabel: "core app files",
    guidance: "extract a RenderOnce/Entity component or focused controller instead",
  },
];

const STUDIO_PORTS_FORBIDDEN_DEPS = new Set([
  "flowy-ui",
  "flowy-i18n",
  "flowy-shell",
  "flowy-library",
  "flowy-composer",
  "flowy-board",
  "flowy-studio",
  "flowy-app",
  "flowy-desktop",
]);

const FEATURE_CRATE_FORBIDDEN_DEPS = new Set([
  "flowy-studio",
  "flowy-app",
  "flowy-shell",
  "flowy-desktop",
]);

const STUDIO_FORBIDDEN_DEPS = new Set(["flowy-app", "flowy-shell", "flowy-desktop"]);
const FEATURE_CRATES = new Set(["flowy-library", "flowy-composer", "flowy-board"]);

const SUBTABLE_PKG_RE = /^(?:package|"package"|'package')\s*=\s*(?:"([^"]+)"|'([^']+)')/;
const INLINE_PKG_RE = /(?:^|[\s{,])(?:package|"package"|'package')\s*=\s*(?:"([^"]+)"|'([^']+)')/g;
const QUOTED_VALUE_RE = /^(?:"([^"]+)"|'([^']+)')/;

// Shrink-only legacy ledger of overlay shell adapters in `flowy-ui/src/` that
// still take `(&ResolvedTheme, &UiContext, &App)` on `pub fn render(...)`.
// All standard UI components must implement `RenderOnce` and read `cx.theme()`.
export const LEGACY_THEME_RENDER_ALLOWLIST = new Set([
  "flowy-ui/src/components/overlays/modal_shell.rs",
  "flowy-ui/src/components/overlays/split_modal_shell.rs",
]);

const normalizePath = (relPath) => relPath.replaceAll("\\", "/");

function resolvePreparedCode(sourceOrPrepared) {
  if (typeof sourceOrPrepared === "string") {
    const production = stripTestCode(sourceOrPrepared);
    return { production, code: codeOnly(production) };
  }
  const production = sourceOrPrepared.production;
  return { production, code: (sourceOrPrepared.code ??= codeOnly(production)) };
}

function hasMatch(regex, text) {
  regex.lastIndex = 0;
  return regex.test(text);
}

/**
 * Count physical lines of production code, excluding `#[cfg(test)]` items/blocks.
 * Uses `rust-scan.mjs`'s `codeOnly` + `testItemEnd` so comment/string mentions of
 * `#[cfg(test)]` are ignored and inline unit tests never trigger the 800-line cap.
 */
export function countProductionLines(source) {
  const masked = codeOnly(source);
  const ranges = [];
  let coveredUntil = 0;
  for (const match of masked.matchAll(/#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]/g)) {
    if (match.index < coveredUntil) continue;
    const end = testItemEnd(masked, match.index + match[0].length);
    ranges.push([match.index, end]);
    coveredUntil = end;
  }
  let out = "";
  let cursor = 0;
  for (const [start, end] of ranges) {
    let cutStart = start;
    let cutEnd = end;
    const prevNl = start > 0 ? source.lastIndexOf("\n", start - 1) : -1;
    const lineStart = prevNl + 1;
    const nextNl = source.indexOf("\n", end);
    const lineEnd = nextNl < 0 ? source.length : nextNl;
    if (
      /^[ \t]*$/.test(source.slice(lineStart, start)) &&
      /^[ \t\r]*$/.test(source.slice(end, lineEnd))
    ) {
      cutStart = Math.max(cursor, lineStart);
      cutEnd = nextNl < 0 ? source.length : nextNl + 1;
    }
    out += source.slice(cursor, cutStart);
    cursor = cutEnd;
  }
  out += source.slice(cursor);
  const normalized = out.replace(/\r\n/g, "\n").trimEnd();
  return normalized.length === 0 ? 0 : normalized.split("\n").length;
}

function collectGodStructViolations(rule, normalized, production, code) {
  return [
    ...scanHostImplViolations(rule, normalized, production, code),
    ...scanHostRefViolations(rule, normalized, production, code),
  ];
}

/**
 * Guard against spreading new inherent `impl StudioPanel` / `impl FlowyApp` blocks,
 * same-crate free-function host references, or extension traits outside core files
 * and shrink-only legacy ledgers.
 */
export function inspectGodStructSpread(relPath, prepared) {
  const normalized = normalizePath(relPath);
  const { production, code } = resolvePreparedCode(prepared);
  const issues = [];
  for (const rule of GOD_STRUCT_RULES) {
    if (rule.coreFiles.has(normalized) || rule.legacyAllowlist.has(normalized)) continue;
    issues.push(...collectGodStructViolations(rule, normalized, production, code));
  }
  return issues;
}

/**
 * Guard UI architecture crates against production source files exceeding
 * PROD_FILE_MAX_LINES (800 non-test lines) or their shrink-only legacy baseline.
 */
export function inspectProdFileSizeCap(crateName, relPath, source, prepared) {
  if (!UI_ARCH_CRATES.has(crateName)) return [];
  const normalized = normalizePath(relPath);
  const lineCount = prepared
    ? (prepared.prodLineCount ??= countProductionLines(source))
    : countProductionLines(source);
  const maxAllowed = PROD_FILE_LINE_ALLOWLIST.get(normalized) ?? PROD_FILE_MAX_LINES;
  if (lineCount > maxAllowed) {
    const budgetLabel = PROD_FILE_LINE_ALLOWLIST.has(normalized)
      ? `shrink-only legacy baseline (${maxAllowed} lines)`
      : `CI ceiling (${PROD_FILE_MAX_LINES} lines)`;
    return [
      `${normalized}: production line count ${lineCount} exceeds ${budgetLabel} (excluding #[cfg(test)]) — decompose by responsibility into focused components/modules instead of growing this file; see flowy18_wip/docs/conventions.md`,
    ];
  }
  return [];
}

const PUB_LEGACY_RENDER_RE =
  /\bpub(?:\s*\([^)]*\))?\s+(?:(?:const|async|unsafe|extern)\s+)*fn\s+(?:r#)?render\b/g;
const PUB_RENDER_INTERACTIVE_RE =
  /\bpub(?:\s*\([^)]*\))?\s+(?:(?:const|async|unsafe|extern)\s+)*fn\s+(?:r#)?render_interactive\b/g;

/**
 * Guard `flowy-ui/src/` against re-introducing legacy `pub fn render(...)` or
 * `pub fn render_interactive(...)` component methods instead of `RenderOnce`.
 */
export function inspectLegacyThemeRender(crateName, relPath, prepared) {
  if (crateName !== "flowy-ui") return [];
  const normalized = normalizePath(relPath);
  const { production, code } = resolvePreparedCode(prepared);
  const issues = [];

  PUB_RENDER_INTERACTIVE_RE.lastIndex = 0;
  for (const match of code.matchAll(PUB_RENDER_INTERACTIVE_RE)) {
    const line = production.slice(0, match.index).split("\n").length;
    issues.push(
      `${normalized}:${line}: legacy 'pub fn render_interactive' in flowy-ui is forbidden — implement RenderOnce + Clickable/Styled instead; see flowy18_wip/docs/conventions.md`,
    );
  }

  if (!LEGACY_THEME_RENDER_ALLOWLIST.has(normalized)) {
    PUB_LEGACY_RENDER_RE.lastIndex = 0;
    for (const match of code.matchAll(PUB_LEGACY_RENDER_RE)) {
      const line = production.slice(0, match.index).split("\n").length;
      issues.push(
        `${normalized}:${line}: legacy 'pub fn render' in flowy-ui is forbidden — implement RenderOnce and read cx.theme() via GlobalTheme/ActiveTheme instead; see flowy18_wip/docs/conventions.md`,
      );
    }
  }
  return issues;
}

/**
 * Ensure all shrink-only architecture allowlists stay strictly accurate: every entry
 * must still exist in workspace production sources and still violate the underlying
 * rule; otherwise CI fails and instructs the contributor to remove the retired entry.
 */
export function inspectStaleArchitectureAllowlists(
  workspaceSources,
  allowlists = {
    studioPanel: STUDIO_PANEL_LEGACY_ALLOWLIST,
    flowyApp: FLOWY_APP_LEGACY_ALLOWLIST,
    prodFileLines: PROD_FILE_LINE_ALLOWLIST,
    legacyThemeRender: LEGACY_THEME_RENDER_ALLOWLIST,
  },
) {
  const byPath = new Map(workspaceSources.map((entry) => [normalizePath(entry.relPath), entry]));
  const issues = [];

  for (const rule of GOD_STRUCT_RULES) {
    for (const allowPath of allowlists[rule.key]) {
      const entry = byPath.get(allowPath);
      if (!entry) {
        issues.push(
          `${allowPath}: stale entry in ${rule.allowlistName} (file no longer exists in production sources) — remove it from scripts/lib/architecture-gates.mjs`,
        );
        continue;
      }
      const { production, code } = resolvePreparedCode(entry.prepared ?? entry.source);
      if (collectGodStructViolations(rule, allowPath, production, code).length === 0) {
        issues.push(
          `${allowPath}: stale entry in ${rule.allowlistName} (no longer contains '${rule.typeName}' impl/host-ref/extension-trait) — remove it from scripts/lib/architecture-gates.mjs`,
        );
      }
    }
  }

  for (const [allowPath] of allowlists.prodFileLines) {
    const entry = byPath.get(allowPath);
    if (!entry) {
      issues.push(
        `${allowPath}: stale entry in PROD_FILE_LINE_ALLOWLIST (file no longer exists in production sources) — remove it from scripts/lib/architecture-gates.mjs`,
      );
      continue;
    }
    const lineCount = entry.prepared
      ? (entry.prepared.prodLineCount ??= countProductionLines(entry.source))
      : countProductionLines(entry.source);
    if (lineCount <= PROD_FILE_MAX_LINES) {
      issues.push(
        `${allowPath}: stale entry in PROD_FILE_LINE_ALLOWLIST (production lines ${lineCount} <= ${PROD_FILE_MAX_LINES}) — remove it from scripts/lib/architecture-gates.mjs`,
      );
    }
  }

  for (const allowPath of allowlists.legacyThemeRender ?? []) {
    const entry = byPath.get(allowPath);
    if (!entry) {
      issues.push(
        `${allowPath}: stale entry in LEGACY_THEME_RENDER_ALLOWLIST (file no longer exists in production sources) — remove it from scripts/lib/architecture-gates.mjs`,
      );
      continue;
    }
    const { code } = resolvePreparedCode(entry.prepared ?? entry.source);
    if (!hasMatch(PUB_LEGACY_RENDER_RE, code)) {
      issues.push(
        `${allowPath}: stale entry in LEGACY_THEME_RENDER_ALLOWLIST (no longer contains legacy 'pub fn render') — remove it from scripts/lib/architecture-gates.mjs`,
      );
    }
  }

  return issues;
}

/** Walk unquoted characters in a TOML fragment, stopping early if `onChar` returns false. */
function scanTomlUnquoted(text, onChar) {
  let quote = null;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quote === '"') {
      if (ch === "\\") i++;
      else if (ch === '"') quote = null;
      continue;
    }
    if (quote === "'") {
      if (ch === "'") quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      continue;
    }
    if (onChar(ch, i) === false) return i;
  }
  return text.length;
}

function unquoteTomlSegment(segment) {
  const trimmed = segment.trim();
  if (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2) {
    return trimmed.slice(1, -1).replace(/\\(.)/g, "$1");
  }
  if (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2) {
    return trimmed.slice(1, -1);
  }
  return trimmed;
}

function splitTomlKeySegments(rawKey) {
  const segments = [];
  let start = 0;
  scanTomlUnquoted(rawKey, (ch, i) => {
    if (ch === ".") {
      segments.push(unquoteTomlSegment(rawKey.slice(start, i)));
      start = i + 1;
    }
  });
  if (rawKey.slice(start).trim()) segments.push(unquoteTomlSegment(rawKey.slice(start)));
  return segments;
}

function stripTomlComment(line) {
  return line.slice(0, scanTomlUnquoted(line, (ch) => ch !== "#"));
}

function findTomlEquals(line) {
  const idx = scanTomlUnquoted(line, (ch) => ch !== "=");
  return idx < line.length ? idx : -1;
}

function updateTomlNesting(text, depth) {
  scanTomlUnquoted(text, (ch) => {
    if (ch === "{" || ch === "[") depth++;
    else if ((ch === "}" || ch === "]") && depth > 0) depth--;
  });
  return depth;
}

function classifyManifestHeader(header) {
  const segs = splitTomlKeySegments(header);
  if (segs.length === 1 && segs[0] === "dependencies") return { kind: "deps", depName: null };
  if (segs.length === 2 && segs[0] === "dependencies") return { kind: "dep-subtable", depName: segs[1] };
  if (segs.length === 3 && segs[0] === "target" && segs[2] === "dependencies") {
    return { kind: "deps", depName: null };
  }
  if (segs.length === 4 && segs[0] === "target" && segs[2] === "dependencies") {
    return { kind: "dep-subtable", depName: segs[3] };
  }
  return { kind: "none", depName: null };
}

function pushInlinePackages(text, line, deps) {
  INLINE_PKG_RE.lastIndex = 0;
  for (const match of text.matchAll(INLINE_PKG_RE)) {
    deps.push({ name: match[1] ?? match[2], line });
  }
}

/**
 * Extract runtime dependency names from root dotted keys, `[dependencies]`, and
 * `[target.*.dependencies]` tables (including `.dep` sub-tables and renamed
 * `package = "..."` / `"package" = "..."` entries), ignoring dev/build deps & comments.
 */
function parseRuntimeDependencies(cargoTomlText) {
  const deps = [];
  const lines = cargoTomlText.split(/\r?\n/);
  let sectionKind = "root";
  let nestingDepth = 0;
  let trackNestedPackages = false;

  for (let i = 0; i < lines.length; i++) {
    const lineNo = i + 1;
    const stripped = stripTomlComment(lines[i]).trim();
    if (!stripped) continue;

    if (nestingDepth === 0 && stripped.startsWith("[") && stripped.endsWith("]")) {
      if (stripped.startsWith("[[")) {
        sectionKind = "none";
        continue;
      }
      const classified = classifyManifestHeader(stripped.slice(1, -1).trim());
      sectionKind = classified.kind;
      if (classified.depName) deps.push({ name: classified.depName, line: lineNo });
      continue;
    }

    if (sectionKind === "dep-subtable") {
      const pkgMatch = stripped.match(SUBTABLE_PKG_RE);
      if (pkgMatch) deps.push({ name: pkgMatch[1] ?? pkgMatch[2], line: lineNo });
      continue;
    }

    if (sectionKind !== "deps" && sectionKind !== "root") continue;

    if (nestingDepth === 0) {
      const eqIndex = findTomlEquals(stripped);
      if (eqIndex <= 0) continue;
      const segments = splitTomlKeySegments(stripped.slice(0, eqIndex));
      const rhs = stripped.slice(eqIndex + 1).trim();
      let depSegs = null;
      if (sectionKind === "deps") {
        depSegs = segments;
      } else if (segments[0] === "dependencies" && segments.length >= 2) {
        depSegs = segments.slice(1);
      } else if (segments[0] === "target" && segments.length >= 4 && segments[2] === "dependencies") {
        depSegs = segments.slice(3);
      }
      trackNestedPackages = Boolean(depSegs);
      if (depSegs) {
        deps.push({ name: depSegs[0], line: lineNo });
        if (depSegs.length === 2 && depSegs[1] === "package") {
          const valMatch = rhs.match(QUOTED_VALUE_RE);
          if (valMatch) deps.push({ name: valMatch[1] ?? valMatch[2], line: lineNo });
        }
        pushInlinePackages(rhs, lineNo, deps);
      }
      nestingDepth = updateTomlNesting(rhs, 0);
    } else {
      if (trackNestedPackages) pushInlinePackages(stripped, lineNo, deps);
      nestingDepth = updateTomlNesting(stripped, nestingDepth);
    }
  }

  return deps;
}

function forbiddenDepReason(crateName, depName) {
  const normalizedDep = depName.replaceAll("_", "-");
  if (crateName === "flowy-ui" && normalizedDep.startsWith("flowy-")) {
    return "flowy-ui is the shared UI foundation and must not depend on any flowy-* workspace crate";
  }
  if (
    crateName === "flowy-studio-ports" &&
    (normalizedDep === "gpui" ||
      normalizedDep.startsWith("gpui-") ||
      STUDIO_PORTS_FORBIDDEN_DEPS.has(normalizedDep))
  ) {
    return "flowy-studio-ports must remain zero-GPUI/zero-UI pure read models";
  }
  if (FEATURE_CRATES.has(crateName) && FEATURE_CRATE_FORBIDDEN_DEPS.has(normalizedDep)) {
    return `${crateName} is a feature crate below flowy-studio and must not depend upward on ${normalizedDep}`;
  }
  if (crateName === "flowy-studio" && STUDIO_FORBIDDEN_DEPS.has(normalizedDep)) {
    return `flowy-studio must not depend upward on host crate ${normalizedDep}`;
  }
  return null;
}

/** Pure manifest-text checker for crate layer DAG rules (unit-testable without disk I/O). */
export function inspectCrateManifestDeps(crateName, cargoTomlText) {
  const issues = [];
  const seen = new Set();
  for (const { name, line } of parseRuntimeDependencies(cargoTomlText)) {
    const reason = forbiddenDepReason(crateName, name);
    if (!reason) continue;
    const key = `${name.replaceAll("_", "-")}:${line}`;
    if (seen.has(key)) continue;
    seen.add(key);
    issues.push(
      `${crateName}/Cargo.toml:${line}: forbidden runtime dependency '${name}' — ${reason}; see flowy18_wip/docs/conventions.md`,
    );
  }
  return issues;
}

/** Scan every workspace crate's `Cargo.toml` under `cratesRoot` and enforce UI layer DAG. */
export function inspectCrateLayerDag(cratesRoot) {
  if (!existsSync(cratesRoot)) return [];
  const issues = [];
  const crates = readdirSync(cratesRoot, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
  for (const crateName of crates) {
    const manifestPath = join(cratesRoot, crateName, "Cargo.toml");
    if (!existsSync(manifestPath)) continue;
    issues.push(...inspectCrateManifestDeps(crateName, readFileSync(manifestPath, "utf8")));
  }
  return issues;
}

/** Unit fixtures executed by `check-ui-contracts.mjs --self-test`. */
export function selfTestArchitectureGates(check) {
  const prep = (source) => ({ production: stripTestCode(source) });
  const lines = (n) => Array.from({ length: n }, (_, i) => `fn f${i}() {}`).join("\n") + "\n";

  // 1. God Struct spread gate (core, legacy, new, generic/paren/qualified/free-fn/ext-trait bypasses)
  for (const [path, src] of [
    ["flowy-studio/src/panel/render.rs", "impl StudioPanel {}"],
    ["flowy-app/src/app/render.rs", "impl FlowyApp {}"],
    ["flowy-app/src/app/bootstrap.rs", "fn boot(app: &mut FlowyApp, cx: &mut Context<'_, FlowyApp>) {}"],
    ["flowy-studio/src/work_actions.rs", "impl StudioPanel {}"],
    ["flowy-app/src/app/shell/dock.rs", "impl FlowyApp {}"],
    ["flowy-app/src/app/personalization/memory.rs", "fn card(app: &FlowyApp, cx: &Context<'_, FlowyApp>) {}"],
    ["flowy-app/src/app/new_bridge.rs", "struct Holder { studio: Entity<StudioPanel> }\nfn bridge(apply: impl FnOnce(&mut StudioPanel, &mut Context<'_, StudioPanel>)) {}"],
    [
      "flowy-studio/src/new_feature.rs",
      [
        "// impl StudioPanel {}",
        'const S: &str = "impl FlowyApp {} fn f(a: &StudioPanel) {}";',
        "fn ok(cx: &mut Context<'_, SubStudioPanel>, other: &MockFlowyApp) {}",
        "impl Render for StudioPanel {}",
        "impl <T: Foo<Bar>> gpui::EventEmitter<T> for StudioPanel {}",
        "impl Focusable for StudioPanel {}",
        "impl std::fmt::Debug for FlowyApp {}",
        "#[cfg(test)]\nimpl StudioPanel {}",
        "#[cfg(test)]\nfn test_helper(panel: &mut StudioPanel, ent: Entity<StudioPanel>) {}",
      ].join("\n"),
    ],
  ]) {
    check(() => assert.deepEqual(inspectGodStructSpread(path, prep(src)), [], `allowed: ${path}`));
  }

  for (const [path, src, expected] of [
    ["flowy-studio/src/new_feature.rs", "impl StudioPanel {}", /new_feature\.rs:1:.*impl StudioPanel/],
    ["flowy-studio\\src\\nested\\win.rs", "impl crate::panel::StudioPanel {}", /nested\/win\.rs:1:.*impl StudioPanel/],
    ["flowy-studio/src/gen.rs", "impl<> StudioPanel {}", /gen\.rs:1:.*impl StudioPanel/],
    ["flowy-studio/src/lt.rs", "impl<'a> StudioPanel {}", /lt\.rs:1:.*impl StudioPanel/],
    ["flowy-studio/src/paren.rs", "impl (StudioPanel) {}", /paren\.rs:1:.*impl StudioPanel/],
    ["flowy-studio/src/free_fn.rs", "fn cheat(panel: &mut StudioPanel) {}", /free_fn\.rs:1:.*free-function\/helper reference to 'StudioPanel'/],
    ["flowy-studio/src/paren_ref.rs", "fn cheat(panel: &mut (StudioPanel)) {}", /paren_ref\.rs:1:.*free-function\/helper reference to 'StudioPanel'/],
    ["flowy-studio/src/ctx_fn.rs", "fn cheat(cx: &mut Context<'_, StudioPanel>) {}", /ctx_fn\.rs:1:.*free-function\/helper reference to 'StudioPanel'/],
    ["flowy-studio/src/weak_fn.rs", "fn cheat(w: WeakEntity<(StudioPanel)>) {}", /weak_fn\.rs:1:.*free-function\/helper reference to 'StudioPanel'/],
    ["flowy-studio/src/ent_fn.rs", "fn cheat(e: Entity<StudioPanel>) {}", /ent_fn\.rs:1:.*free-function\/helper reference to 'StudioPanel'/],
    ["flowy-studio/src/box_fn.rs", "fn cheat(p: Box<StudioPanel>) {}", /box_fn\.rs:1:.*free-function\/helper reference to 'StudioPanel'/],
    ["flowy-studio/src/ptr_fn.rs", "fn cheat(p: *mut StudioPanel) {}", /ptr_fn\.rs:1:.*free-function\/helper reference to 'StudioPanel'/],
    ["flowy-studio/src/ext_trait.rs", "impl StudioPanelExt for StudioPanel {}", /ext_trait\.rs:1:.*extension trait 'impl StudioPanelExt for StudioPanel'/],
    ["flowy-studio/src/gen_trait.rs", "impl<T: Foo<Bar>> crate::Ext<Vec<u8>> for StudioPanel {}", /gen_trait\.rs:1:.*extension trait 'impl Ext for StudioPanel'/],
    ["flowy-studio/src/box_trait.rs", "impl MyExt for Box<StudioPanel> {}", /box_trait\.rs:1:.*extension trait 'impl MyExt for StudioPanel'/],
    ["flowy-app/src/app/new_view.rs", "fn ok() {}\nimpl FlowyApp {}", /new_view\.rs:2:.*impl FlowyApp/],
    ["flowy-app/src/app/gen_app.rs", "impl<> (FlowyApp) {}", /gen_app\.rs:1:.*impl FlowyApp/],
    ["flowy-app/src/app/session_reset.rs", "fn sign_out(app: &mut FlowyApp) {}", /session_reset\.rs:1:.*free-function\/helper reference to 'FlowyApp'/],
    ["flowy-app/src/app/ref_app.rs", "fn cheat(r: Ref<'_, FlowyApp>) {}", /ref_app\.rs:1:.*free-function\/helper reference to 'FlowyApp'/],
    ["flowy-app/src/app/ext_app.rs", "impl FlowyAppExt for FlowyApp {}", /ext_app\.rs:1:.*extension trait 'impl FlowyAppExt for FlowyApp'/],
  ]) {
    check(() => assert.match(inspectGodStructSpread(path, prep(src))[0] ?? "", expected));
  }

  // 2. Production file size cap gate (800L ceiling, #[cfg(test)] excluded, shrink-only baselines)
  check(() => assert.deepEqual(inspectProdFileSizeCap("flowy-studio", "flowy-studio/src/new.rs", lines(800)), []));
  check(() =>
    assert.match(
      inspectProdFileSizeCap("flowy-studio", "flowy-studio\\src\\new.rs", lines(801))[0] ?? "",
      /flowy-studio\/src\/new\.rs: production line count 801 exceeds CI ceiling \(800 lines\)/,
    ),
  );
  check(() =>
    assert.deepEqual(
      inspectProdFileSizeCap("flowy-ui", "flowy-ui/src/w.rs", `#[cfg(test)]\nmod t {\n${lines(300)}}\n${lines(10)}`),
      [],
      "leading #[cfg(test)] block at index 0 is excluded cleanly",
    ),
  );
  check(() => assert.deepEqual(inspectProdFileSizeCap("flowy-agent", "flowy-agent/src/e.rs", lines(1200)), []));
  check(() => assert.deepEqual(inspectProdFileSizeCap("flowy-studio", "flowy-studio/src/panel/nav.rs", lines(880)), []));
  check(() =>
    assert.match(
      inspectProdFileSizeCap("flowy-studio", "flowy-studio/src/panel/nav.rs", lines(881))[0] ?? "",
      /exceeds shrink-only legacy baseline \(880 lines\)/,
    ),
  );
  check(() =>
    assert.match(
      inspectProdFileSizeCap("flowy-ui", "flowy-ui/src/icons/drawn.rs", lines(801))[0] ?? "",
      /exceeds CI ceiling \(800 lines\)/,
    ),
  );

  // 3. Stale allowlist detection & live ledger invariants
  const staleIssues = inspectStaleArchitectureAllowlists(
    [
      { crateName: "flowy-studio", relPath: "flowy-studio/src/a.rs", source: "impl StudioPanel {}", prepared: prep("impl StudioPanel {}") },
      { crateName: "flowy-studio", relPath: "flowy-studio/src/cleaned.rs", source: "fn ok() {}", prepared: prep("fn ok() {}") },
      { crateName: "flowy-app", relPath: "flowy-app/src/b.rs", source: "impl FlowyApp {}", prepared: prep("impl FlowyApp {}") },
      { crateName: "flowy-app", relPath: "flowy-app/src/ref_bypass.rs", source: "fn f(app: &FlowyApp) {}", prepared: prep("fn f(app: &FlowyApp) {}") },
      { crateName: "flowy-app", relPath: "flowy-app/src/cleaned_app.rs", source: "// impl FlowyApp {}", prepared: prep("// impl FlowyApp {}") },
      { crateName: "flowy-studio", relPath: "flowy-studio/src/big.rs", source: lines(850), prepared: prep(lines(850)) },
      { crateName: "flowy-studio", relPath: "flowy-studio/src/shrunk.rs", source: lines(780), prepared: prep(lines(780)) },
    ],
    {
      studioPanel: new Set(["flowy-studio/src/a.rs", "flowy-studio/src/missing.rs", "flowy-studio/src/cleaned.rs"]),
      flowyApp: new Set(["flowy-app/src/b.rs", "flowy-app/src/ref_bypass.rs", "flowy-app/src/cleaned_app.rs"]),
      prodFileLines: new Map([
        ["flowy-studio/src/big.rs", 900],
        ["flowy-studio/src/shrunk.rs", 850],
        ["flowy-ui/src/deleted.rs", 950],
      ]),
    },
  );
  check(() => assert.equal(staleIssues.length, 5, "detects all 5 stale entries across 3 allowlists"));
  check(() => {
    for (const p of STUDIO_PANEL_LEGACY_ALLOWLIST) assert.equal(STUDIO_PANEL_CORE_FILES.has(p), false);
    for (const p of FLOWY_APP_LEGACY_ALLOWLIST) assert.equal(FLOWY_APP_CORE_FILES.has(p), false);
    assert.equal(PROD_FILE_LINE_ALLOWLIST.has("flowy-ui/src/icons/drawn.rs"), false);
    for (const [, cap] of PROD_FILE_LINE_ALLOWLIST) assert.ok(cap > PROD_FILE_MAX_LINES);
  });

  // 4. Crate layer DAG gate (including escaped quotes, quoted headers/package, root dotted keys, gpui-pre)
  check(() =>
    assert.deepEqual(
      inspectCrateManifestDeps(
        "flowy-ui",
        '[package]\nname = "flowy-ui"\n[dependencies]\ngpui = { workspace = true }\n# flowy-studio = { workspace = true }\n[target.\'cfg(windows)\'.dependencies]\nwindows = { version = "0.62", features = [\n  "Win32_Foundation",\n] }\n[dev-dependencies]\nflowy-core = { workspace = true }\n[build-dependencies]\nflowy-core = { workspace = true }\n',
      ),
      [],
    ),
  );
  check(() =>
    assert.equal(
      inspectCrateManifestDeps(
        "flowy-ui",
        '[dependencies]\nflowy-core = { workspace = true }\n[target.\'cfg(windows)\'.dependencies]\nflowy-i18n = { workspace = true }\n[dependencies.alias_pkg]\npackage = "flowy-studio"\n',
      ).length,
      3,
    ),
  );
  check(() =>
    assert.equal(
      inspectCrateManifestDeps(
        "flowy-studio-ports",
        [
          "[dependencies]",
          "gpui = { workspace = true }",
          "gpui-pre = { workspace = true }",
          "gpui-kit.workspace = true",
          'ui = { package = "flowy-ui", workspace = true }',
          "flowy-i18n = { workspace = true }",
          "flowy-shell = { workspace = true }",
          "flowy-library = { workspace = true }",
          "flowy-studio = { workspace = true }",
          "flowy-app = { workspace = true }",
          "flowy-desktop = { workspace = true }",
        ].join("\n"),
      ).length,
      10,
      "flowy-studio-ports rejects gpui/gpui-pre/gpui-kit/flowy-ui/i18n/shell/library/studio/app/desktop",
    ),
  );
  check(() =>
    assert.equal(
      inspectCrateManifestDeps(
        "flowy-board",
        [
          'dependencies.flowy-studio = { workspace = true }',
          '["dependencies"]',
          'alias1 = { "package" = "flowy-app", workspace = true }',
          '[target."cfg(target_os = \\"windows\\")".dependencies]',
          "flowy-shell = { workspace = true }",
          '[target."cfg(target_os = \\"linux\\")".dependencies.flowy-desktop]',
          "workspace = true",
          '[target.\'cfg(unix)\'."dependencies"]',
          "flowy-studio = { workspace = true }",
          "[dependencies.alias2]",
          '"package" = "flowy-studio"',
        ].join("\n"),
      ).length,
      6,
      "TOML bypass forms (root dotted keys, quoted headers/package, escaped target cfg quotes) all fail closed",
    ),
  );
  for (const crateName of FEATURE_CRATES) {
    check(() =>
      assert.deepEqual(
        inspectCrateManifestDeps(
          crateName,
          '[dependencies]\nflowy-ui = { workspace = true }\nflowy-studio-ports = { workspace = true }\n[target.\'cfg(unix)\'.dev-dependencies]\nflowy-studio = { workspace = true }\n',
        ),
        [],
      ),
    );
  }
  check(() =>
    assert.equal(
      inspectCrateManifestDeps("flowy-studio", "[dependencies]\nflowy-app = true\nflowy-shell = true\nflowy-desktop = true\n").length,
      3,
    ),
  );

  // 5. Legacy theme-render anti-regression gate
  for (const [crateName, path, src] of [
    ["flowy-ui", "flowy-ui/src/components/button.rs", "impl RenderOnce for Button { fn render(self, _w: &mut Window, cx: &mut App) -> impl IntoElement { div() } }"],
    ["flowy-ui", "flowy-ui/src/window/top_bar.rs", "impl TopBarTab { fn render(self, theme: ResolvedTheme) -> impl IntoElement { div() } }"],
    ["flowy-ui", "flowy-ui/src/components/form_controls/rich_textarea.rs", "impl InlineToken { pub fn render_default_pill(self) -> Div { div() } }"],
    ["flowy-ui", "flowy-ui/src/components/overlays/modal_shell.rs", "impl ModalShell { pub fn render(self, theme: &ResolvedTheme, ui: &UiContext) -> AnyElement { todo!() } }"],
    ["flowy-ui", "flowy-ui/src/components/test_only.rs", "#[cfg(test)]\nmod t { impl X { pub fn render(self, theme: &ResolvedTheme) {} pub fn render_interactive(self) {} } }"],
    ["flowy-studio", "flowy-studio/src/view.rs", "impl Foo { pub fn render(self, theme: &ResolvedTheme) {} }"],
  ]) {
    check(() => assert.deepEqual(inspectLegacyThemeRender(crateName, path, prep(src)), [], `allowed: ${path}`));
  }

  for (const [path, src, expected] of [
    ["flowy-ui/src/components/bad.rs", "impl Bad { pub fn render(self, theme: &ResolvedTheme) -> Div { div() } }", /bad\.rs:1:.*legacy 'pub fn render/],
    ["flowy-ui/src/components/no_theme.rs", "impl Bad { pub fn render(self) -> Div { div() } }", /no_theme\.rs:1:.*legacy 'pub fn render/],
    ["flowy-ui/src/components/alias.rs", "use crate::ResolvedTheme as Theme; impl Bad { pub fn render(self, theme: &Theme) {} }", /alias\.rs:1:.*legacy 'pub fn render/],
    ["flowy-ui/src/components/where_bypass.rs", "impl Bad { pub fn render<T>(self, t: T) where T: AsRef<ResolvedTheme> {} }", /where_bypass\.rs:1:.*legacy 'pub fn render/],
    ["flowy-ui/src/components/const_gen.rs", "impl Bad { pub fn render<const N: usize = { 2 > 1 }>(self, theme: &ResolvedTheme) {} }", /const_gen\.rs:1:.*legacy 'pub fn render/],
    ["flowy-ui/src/components/raw_ident.rs", "impl Bad { pub fn r#render(self) {} }", /raw_ident\.rs:1:.*legacy 'pub fn render/],
    ["flowy-ui/src/components/pub_in.rs", "impl Bad { pub(in crate::components) extern \"C\" fn render(self) {} }", /pub_in\.rs:1:.*legacy 'pub fn render/],
    ["flowy-ui/src/components/overlays/modal_shell.rs", "impl ModalShell { pub fn render_interactive(self, theme: &ResolvedTheme) {} }", /modal_shell\.rs:1:.*render_interactive/],
    ["flowy-ui/src/components/raw_inter.rs", "impl Bad { pub(crate) fn r#render_interactive(self) {} }", /raw_inter\.rs:1:.*render_interactive/],
  ]) {
    check(() => assert.match(inspectLegacyThemeRender("flowy-ui", path, prep(src))[0] ?? "", expected));
  }

  const staleRenderIssues = inspectStaleArchitectureAllowlists(
    [{ crateName: "flowy-ui", relPath: "flowy-ui/src/components/overlays/modal_shell.rs", source: "impl RenderOnce for ModalShell {}", prepared: prep("impl RenderOnce for ModalShell {}") }],
    {
      studioPanel: new Set(),
      flowyApp: new Set(),
      prodFileLines: new Map(),
      legacyThemeRender: new Set([
        "flowy-ui/src/components/overlays/modal_shell.rs",
        "flowy-ui/src/components/overlays/deleted.rs",
      ]),
    },
  );
  check(() => assert.equal(staleRenderIssues.length, 2, "detects stale and missing entries in LEGACY_THEME_RENDER_ALLOWLIST"));
}
