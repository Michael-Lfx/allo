/**
 * Flowy 1.8 anti-bloat architecture CI gates:
 * 1. God Struct spread cap (forbids new inherent `impl StudioPanel` / `impl FlowyApp`
 *    outside core files and shrink-only legacy ledgers).
 * 2. Production file size advisory warning (800 non-test lines across UI architecture
 *    crates, non-blocking).
 * 3. Shrink-only stale allowlist detection (forces contributors to delete retired
 *    ledger entries as soon as files are decomposed or deleted).
 * 4. Crate layer DAG enforcement (prevents reverse runtime dependencies in Cargo.toml).
 * 5. Legacy theme-render anti-regression guard (forbids new `pub fn render(...)`
 *    or `pub fn render_interactive(...)` in `flowy-ui/src/`).
 * 6. `flowy-desktop` direct UI hot-patch dependency guard (dx 0.7.10 1-hop watcher).
 * 7. Top-level `src/<mod>/mod.rs` `pub(super)` anti-widening guard (0 exemptions).
 * 8. `types.rs` production line cap (<= 300 lines across crates, 0 exemptions).
 *
 * Safe to import from Bun or Node.
 */
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { loadWorkspaceDag } from "../ci-dag-plan.mjs";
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

export const PROD_FILE_WARN_LINES = 800;
export const TYPES_RS_MAX_PROD_LINES = 300;
export const DESKTOP_HOTPATCH_UI_DEPS = Object.freeze([
  "flowy-board",
  "flowy-composer",
  "flowy-i18n",
  "flowy-library",
  "flowy-studio",
  "flowy-ui",
]);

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
  "flowy-app/src/app/navigation.rs",
  "flowy-app/src/app/overlays.rs",
  "flowy-app/src/app/render.rs",
  "flowy-app/src/app/studio_bridge.rs",
]);

// Shrink-only legacy ledger of files outside STUDIO_PANEL_CORE_FILES that still
// carry inherent `impl StudioPanel` blocks. Retired to 0 in Wave 5b; never add
// new entries.
export const STUDIO_PANEL_LEGACY_ALLOWLIST = new Set([]);

// Shrink-only legacy ledger of files outside FLOWY_APP_CORE_FILES that still
// carry inherent `impl FlowyApp` blocks. Retired to 0 in Wave 6b; never add
// new entries.
export const FLOWY_APP_LEGACY_ALLOWLIST = new Set([]);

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
 * `#[cfg(test)]` are ignored and inline unit tests never trigger the 800-line advisory threshold.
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
 * Emit a non-blocking advisory warning when a UI architecture crate production
 * source file exceeds PROD_FILE_WARN_LINES (800 non-test lines).
 */
export function inspectProdFileSizeWarnings(crateName, relPath, source, prepared) {
  if (!UI_ARCH_CRATES.has(crateName)) return [];
  const normalized = normalizePath(relPath);
  const lineCount = prepared
    ? (prepared.prodLineCount ??= countProductionLines(source))
    : countProductionLines(source);
  if (lineCount <= PROD_FILE_WARN_LINES) return [];
  return [
    {
      relPath: normalized,
      lineCount,
      message: `[WARN] ${normalized}: production line count ${lineCount} exceeds advisory threshold (${PROD_FILE_WARN_LINES} lines, excluding #[cfg(test)]) — consider decomposing by responsibility; see flowy18_wip/docs/conventions.md`,
    },
  ];
}

/**
 * Format non-blocking production file size warnings sorted by lineCount desc,
 * then relPath asc. Defaults to a 1-line summary (count + top 3); pass
 * `{ verbose: true }` to expand every per-file warning line.
 */
export function formatProdFileSizeWarnings(warnings, { verbose = false } = {}) {
  if (!warnings || warnings.length === 0) return [];
  const sorted = [...warnings].sort(
    (a, b) =>
      b.lineCount - a.lineCount ||
      (a.relPath < b.relPath ? -1 : a.relPath > b.relPath ? 1 : 0),
  );
  if (verbose) {
    return sorted.map((entry) => entry.message);
  }
  const top = sorted
    .slice(0, 3)
    .map((entry) => `${entry.relPath} (${entry.lineCount}L)`)
    .join(", ");
  const noun = sorted.length === 1 ? "file exceeds" : "files exceed";
  return [
    `[WARN] ${sorted.length} UI production ${noun} advisory threshold (${PROD_FILE_WARN_LINES} lines, excluding #[cfg(test)]); top: ${top} — pass --verbose-warnings to list all`,
  ];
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
    legacyThemeRender: LEGACY_THEME_RENDER_ALLOWLIST,
  },
) {
  const byPath = new Map(workspaceSources.map((entry) => [normalizePath(entry.relPath), entry]));
  const issues = [];

  for (const rule of GOD_STRUCT_RULES) {
    for (const allowPath of allowlists[rule.key] ?? []) {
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
export function scanTomlUnquoted(text, onChar) {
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

export function stripTomlComment(line) {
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
  if (segs.length === 1 && segs[0] === "dependencies") return { kind: "deps", depName: null, targetScoped: false };
  if (segs.length === 2 && segs[0] === "dependencies") return { kind: "dep-subtable", depName: segs[1], targetScoped: false };
  if (segs.length === 3 && segs[0] === "target" && segs[2] === "dependencies") {
    return { kind: "deps", depName: null, targetScoped: true };
  }
  if (segs.length === 4 && segs[0] === "target" && segs[2] === "dependencies") {
    return { kind: "dep-subtable", depName: segs[3], targetScoped: true };
  }
  return { kind: "none", depName: null, targetScoped: false };
}

function pushInlinePackages(text, line, deps, targetScoped = false) {
  INLINE_PKG_RE.lastIndex = 0;
  for (const match of text.matchAll(INLINE_PKG_RE)) {
    deps.push({ name: match[1] ?? match[2], line, targetScoped });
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
  let sectionTargetScoped = false;
  let nestingDepth = 0;
  let trackNestedPackages = false;
  let nestedTargetScoped = false;

  for (let i = 0; i < lines.length; i++) {
    const lineNo = i + 1;
    const stripped = stripTomlComment(lines[i]).trim();
    if (!stripped) continue;

    if (nestingDepth === 0 && stripped.startsWith("[") && stripped.endsWith("]")) {
      if (stripped.startsWith("[[")) {
        sectionKind = "none";
        sectionTargetScoped = false;
        continue;
      }
      const classified = classifyManifestHeader(stripped.slice(1, -1).trim());
      sectionKind = classified.kind;
      sectionTargetScoped = classified.targetScoped;
      if (classified.depName) deps.push({ name: classified.depName, line: lineNo, targetScoped: classified.targetScoped });
      continue;
    }

    if (sectionKind === "dep-subtable") {
      const pkgMatch = stripped.match(SUBTABLE_PKG_RE);
      if (pkgMatch) deps.push({ name: pkgMatch[1] ?? pkgMatch[2], line: lineNo, targetScoped: sectionTargetScoped });
      continue;
    }

    if (sectionKind !== "deps" && sectionKind !== "root") continue;

    if (nestingDepth === 0) {
      const eqIndex = findTomlEquals(stripped);
      if (eqIndex <= 0) continue;
      const segments = splitTomlKeySegments(stripped.slice(0, eqIndex));
      const rhs = stripped.slice(eqIndex + 1).trim();
      let depSegs = null;
      let targetScoped = sectionTargetScoped;
      if (sectionKind === "deps") {
        depSegs = segments;
      } else if (segments[0] === "dependencies" && segments.length >= 2) {
        depSegs = segments.slice(1);
        targetScoped = false;
      } else if (segments[0] === "target" && segments.length >= 4 && segments[2] === "dependencies") {
        depSegs = segments.slice(3);
        targetScoped = true;
      }
      trackNestedPackages = Boolean(depSegs);
      nestedTargetScoped = targetScoped;
      if (depSegs) {
        deps.push({ name: depSegs[0], line: lineNo, targetScoped });
        if (depSegs.length === 2 && depSegs[1] === "package") {
          const valMatch = rhs.match(QUOTED_VALUE_RE);
          if (valMatch) deps.push({ name: valMatch[1] ?? valMatch[2], line: lineNo, targetScoped });
        }
        pushInlinePackages(rhs, lineNo, deps, targetScoped);
      }
      nestingDepth = updateTomlNesting(rhs, 0);
    } else {
      if (trackNestedPackages) pushInlinePackages(stripped, lineNo, deps, nestedTargetScoped);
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
  if (crateName === "flowy-agent-store") {
    if (normalizedDep.startsWith("flowy-") && normalizedDep !== "flowy-core") {
      return "flowy-agent-store is the zero-UI/zero-HTTP/zero-LLM persistence foundation and may only depend on flowy-core within the workspace";
    }
    if (
      normalizedDep === "gpui" ||
      normalizedDep.startsWith("gpui-") ||
      normalizedDep === "reqwest" ||
      normalizedDep.startsWith("rpi-") ||
      normalizedDep === "tokio" ||
      normalizedDep.startsWith("tokio-") ||
      normalizedDep === "futures" ||
      normalizedDep === "futures-util" ||
      normalizedDep === "async-trait"
    ) {
      return `flowy-agent-store must remain zero-UI/zero-HTTP/zero-LLM/sync-only and must not depend on ${normalizedDep}`;
    }
  }
  if (crateName === "flowy-memory") {
    if (normalizedDep.startsWith("flowy-") && normalizedDep !== "flowy-core") {
      return "flowy-memory may only depend on flowy-core within the workspace";
    }
    if (
      normalizedDep === "gpui" ||
      normalizedDep.startsWith("gpui-") ||
      normalizedDep === "reqwest" ||
      normalizedDep.startsWith("rpi-") ||
      normalizedDep.startsWith("tokio-") ||
      normalizedDep === "futures" ||
      normalizedDep === "futures-util" ||
      normalizedDep === "async-trait"
    ) {
      return `flowy-memory must remain zero-UI/zero-HTTP/zero-LLM and must not depend on ${normalizedDep}`;
    }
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

// Cargo validates TOML and identifies members, but metadata does not expose [lints].
// Blank triple-quoted strings so pasted manifests in descriptions cannot satisfy the check.
function inheritsWorkspaceLints(text) {
  const source = text.replace(
    /#[^\n]*|"""(?:\\.|[^\\])*?"""(?:"{0,2})|'''.*?'''(?:'{0,2})|"(?:\\.|[^"\\])*"|'[^']*'/gs,
    (token) => (token.startsWith('"""') || token.startsWith("'''") ? '""' : token),
  );
  let section = [];
  let depth = 0;
  for (const raw of source.split(/\r?\n/)) {
    const line = stripTomlComment(raw).trim();
    if (!line) continue;
    if (!depth && line.startsWith("[") && line.endsWith("]")) {
      section = line.startsWith("[[") && line.endsWith("]]") ? [null] : splitTomlKeySegments(line.slice(1, -1));
      continue;
    }
    depth = updateTomlNesting(line, depth);
    if (depth) continue;
    const eq = findTomlEquals(line);
    if (eq < 1) continue;
    const key = [...section, ...splitTomlKeySegments(line.slice(0, eq))];
    const value = line.slice(eq + 1).trim();
    if (key[0] !== "lints") continue;
    if (key.length === 2 && key[1] === "workspace") return value === "true";
    if (key.length === 1) return /^\{\s*(?:workspace|"workspace"|'workspace')\s*=\s*true\s*,?\s*\}$/.test(value);
  }
  return false;
}

function inspectWorkspaceManifests(crates, readManifest, labelOf = (name) => `crates/${name}/Cargo.toml`) {
  if (!crates.length) return ["Cargo.toml: no workspace members — restore [workspace].members"];
  const issues = [];
  for (const name of crates) {
    const label = labelOf(name);
    const text = readManifest(name);
    if (text == null) {
      issues.push(`${label}: missing workspace manifest — restore the member manifest`);
      continue;
    }
    if (!inheritsWorkspaceLints(text)) {
      issues.push(`${label}: inherit workspace lint policy — add [lints] with workspace = true`);
    }
    issues.push(...inspectCrateManifestDeps(name, text));
  }
  return issues;
}

/** Use the same Cargo member list and manifest paths as the CI planner; patches are not members. */
export function inspectCrateLayerDag(cratesRoot) {
  const workspaceRoot = resolve(cratesRoot, "..");
  const workspace = join(workspaceRoot, "Cargo.toml");
  let dag;
  try {
    dag = loadWorkspaceDag(workspace);
  } catch (error) {
    return [
      `${workspace}: cannot load workspace members — check Cargo.toml and member manifests\n` +
        String(error.stderr || error.message).trim(),
    ];
  }
  const labelBase = dag.workspaceRoot ?? workspaceRoot;
  return inspectWorkspaceManifests(
    dag.crates,
    (name) => {
      const manifestPath = dag.manifestPaths?.get(name) ?? join(cratesRoot, name, "Cargo.toml");
      return existsSync(manifestPath) ? readFileSync(manifestPath, "utf8") : null;
    },
    (name) => {
      const manifestPath = dag.manifestPaths?.get(name);
      return manifestPath ? normalizePath(relative(labelBase, manifestPath)) : `crates/${name}/Cargo.toml`;
    },
  );
}

/** Pure manifest checker enforcing that `flowy-desktop` directly depends on all 6 UI crates for dx 0.7.10 1-hop hot-patching. */
export function inspectDesktopHotpatchManifest(cargoTomlText) {
  const directDeps = new Set(
    parseRuntimeDependencies(cargoTomlText)
      .filter((dep) => !dep.targetScoped)
      .map((dep) => dep.name.replaceAll("_", "-")),
  );
  const issues = [];
  for (const required of DESKTOP_HOTPATCH_UI_DEPS) {
    if (!directDeps.has(required)) {
      issues.push(
        `flowy-desktop/Cargo.toml: missing direct [dependencies] entry '${required}' — required so dx 0.7.10 1-hop local_dependencies watcher hot-patches UI workspace crates`,
      );
    }
  }
  return issues;
}

/** Verify `crates/flowy-desktop/Cargo.toml` directly lists all 6 hot-patch UI crates. */
export function inspectDesktopHotpatchDirectDeps(cratesRoot) {
  const manifestPath = join(cratesRoot, "flowy-desktop", "Cargo.toml");
  if (!existsSync(manifestPath)) {
    return ["flowy-desktop/Cargo.toml: missing desktop manifest required for hot-patch direct-dependency check"];
  }
  return inspectDesktopHotpatchManifest(readFileSync(manifestPath, "utf8"));
}

const TOP_LEVEL_MOD_RS_RE = /^flowy-[^/]+\/src\/[^/]+\/mod\.rs$/;
const PUB_SUPER_RE = /\bpub\s*\(\s*super\s*\)/g;

/** Forbid `pub(super)` in top-level `src/<mod>/mod.rs` files where it silently widens to `pub(crate)`. */
export function inspectTopLevelModPubSuper(relPath, prepared) {
  const normalized = normalizePath(relPath);
  if (!TOP_LEVEL_MOD_RS_RE.test(normalized)) return [];
  const { production, code } = resolvePreparedCode(prepared);
  const issues = [];
  PUB_SUPER_RE.lastIndex = 0;
  for (const match of code.matchAll(PUB_SUPER_RE)) {
    const line = production.slice(0, match.index).split("\n").length;
    issues.push(
      `${normalized}:${line}: pub(super) in top-level module '${normalized}' silently widens to pub(crate) — keep child-shared items private, or write explicit pub(crate) if sibling modules call them`,
    );
  }
  return issues;
}

/** Enforce hard 300-production-line ceiling on every `types.rs` module. */
export function inspectTypesRsSize(relPath, source, prepared) {
  const normalized = normalizePath(relPath);
  if (!/(?:^|\/)types\.rs$/.test(normalized)) return [];
  const lineCount = prepared
    ? (prepared.prodLineCount ??= countProductionLines(source))
    : countProductionLines(source);
  if (lineCount <= TYPES_RS_MAX_PROD_LINES) return [];
  return [
    `${normalized}: production line count ${lineCount} exceeds types.rs hard limit (${TYPES_RS_MAX_PROD_LINES} lines, excluding #[cfg(test)]) — split domain types into focused modules`,
  ];
}

/** Unit fixtures executed by `check-ui-contracts.mjs --self-test`. */
export function selfTestArchitectureGates(check) {
  const prep = (source) => ({ production: stripTestCode(source) });
  const lines = (n) => Array.from({ length: n }, (_, i) => `fn f${i}() {}`).join("\n") + "\n";

  // 1. God Struct spread gate (core, legacy, new, generic/paren/qualified/free-fn/ext-trait bypasses)
  for (const [path, src] of [
    ["flowy-studio/src/panel/render.rs", "impl StudioPanel {}"],
    ["flowy-app/src/app/render.rs", "impl FlowyApp {}"],
    ["flowy-app/src/app/navigation.rs", "impl FlowyApp {}"],
    ["flowy-app/src/app/bootstrap.rs", "fn boot(app: &mut FlowyApp, cx: &mut Context<'_, FlowyApp>) {}"],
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

  // 2. Unified 800-line non-blocking advisory warning (#[cfg(test)] excluded, UI crates only)
  check(() => assert.deepEqual(inspectProdFileSizeWarnings("flowy-studio", "flowy-studio/src/new.rs", lines(800)), []));
  check(() => {
    const res = inspectProdFileSizeWarnings("flowy-studio", "flowy-studio\\src\\new.rs", lines(801));
    assert.equal(res.length, 1);
    assert.equal(res[0].relPath, "flowy-studio/src/new.rs");
    assert.equal(res[0].lineCount, 801);
    assert.equal(
      res[0].message,
      "[WARN] flowy-studio/src/new.rs: production line count 801 exceeds advisory threshold (800 lines, excluding #[cfg(test)]) — consider decomposing by responsibility; see flowy18_wip/docs/conventions.md",
    );
  });
  check(() =>
    assert.deepEqual(
      inspectProdFileSizeWarnings("flowy-ui", "flowy-ui/src/w.rs", `#[cfg(test)]\nmod t {\n${lines(500)}}\n${lines(700)}`),
      [],
      "#[cfg(test)] block at index 0 is excluded cleanly from 800-line warning",
    ),
  );
  check(() => assert.deepEqual(inspectProdFileSizeWarnings("flowy-agent", "flowy-agent/src/e.rs", lines(1200)), []));

  // 2b. Summary (default 1 line + Top 3) vs verbose expansion
  check(() => assert.deepEqual(formatProdFileSizeWarnings([]), []));
  const unsortedWarnings = [
    ...inspectProdFileSizeWarnings("flowy-ui", "flowy-ui/src/b.rs", lines(850)),
    ...inspectProdFileSizeWarnings("flowy-studio", "flowy-studio/src/z.rs", lines(920)),
    ...inspectProdFileSizeWarnings("flowy-studio", "flowy-studio/src/a.rs", lines(920)),
    ...inspectProdFileSizeWarnings("flowy-desktop", "flowy-desktop/src/top.rs", lines(1100)),
  ];
  const originalOrder = unsortedWarnings.map((w) => w.relPath);
  check(() => {
    const summary = formatProdFileSizeWarnings(unsortedWarnings);
    assert.equal(summary.length, 1);
    assert.match(
      summary[0],
      /^\[WARN\] 4 UI production files exceed advisory threshold \(800 lines, excluding #\[cfg\(test\)\]\); top: flowy-desktop\/src\/top\.rs \(1100L\), flowy-studio\/src\/a\.rs \(920L\), flowy-studio\/src\/z\.rs \(920L\).*--verbose-warnings/,
    );
    assert.equal(summary[0].includes("flowy-ui/src/b.rs"), false);
    assert.deepEqual(
      unsortedWarnings.map((w) => w.relPath),
      originalOrder,
      "formatProdFileSizeWarnings does not mutate caller array",
    );
  });
  check(() => {
    const expanded = formatProdFileSizeWarnings(unsortedWarnings, { verbose: true });
    assert.equal(expanded.length, 4);
    assert.deepEqual(
      expanded.map((line) => line.match(/^\[WARN\] ([^:]+):/)?.[1]),
      [
        "flowy-desktop/src/top.rs",
        "flowy-studio/src/a.rs",
        "flowy-studio/src/z.rs",
        "flowy-ui/src/b.rs",
      ],
    );
  });
  check(() => {
    const single = formatProdFileSizeWarnings(
      inspectProdFileSizeWarnings("flowy-ui", "flowy-ui/src/only.rs", lines(810)),
    );
    assert.equal(single.length, 1);
    assert.match(single[0], /^\[WARN\] 1 UI production file exceeds advisory threshold.*flowy-ui\/src\/only\.rs \(810L\).*--verbose-warnings/);
  });

  // 3. Stale allowlist detection & live ledger invariants
  const staleIssues = inspectStaleArchitectureAllowlists(
    [
      { crateName: "flowy-studio", relPath: "flowy-studio/src/a.rs", source: "impl StudioPanel {}", prepared: prep("impl StudioPanel {}") },
      { crateName: "flowy-studio", relPath: "flowy-studio/src/cleaned.rs", source: "fn ok() {}", prepared: prep("fn ok() {}") },
      { crateName: "flowy-app", relPath: "flowy-app/src/b.rs", source: "impl FlowyApp {}", prepared: prep("impl FlowyApp {}") },
      { crateName: "flowy-app", relPath: "flowy-app/src/ref_bypass.rs", source: "fn f(app: &FlowyApp) {}", prepared: prep("fn f(app: &FlowyApp) {}") },
      { crateName: "flowy-app", relPath: "flowy-app/src/cleaned_app.rs", source: "// impl FlowyApp {}", prepared: prep("// impl FlowyApp {}") },
    ],
    {
      studioPanel: new Set(["flowy-studio/src/a.rs", "flowy-studio/src/missing.rs", "flowy-studio/src/cleaned.rs"]),
      flowyApp: new Set(["flowy-app/src/b.rs", "flowy-app/src/ref_bypass.rs", "flowy-app/src/cleaned_app.rs"]),
      legacyThemeRender: new Set(),
    },
  );
  check(() => assert.equal(staleIssues.length, 3, "detects all 3 stale entries across studioPanel and flowyApp allowlists"));
  check(() => {
    assert.equal(PROD_FILE_WARN_LINES, 800);
    assert.equal(STUDIO_PANEL_LEGACY_ALLOWLIST.size, 0);
    assert.equal(FLOWY_APP_LEGACY_ALLOWLIST.size, 0);
    for (const p of STUDIO_PANEL_LEGACY_ALLOWLIST) assert.equal(STUDIO_PANEL_CORE_FILES.has(p), false);
    for (const p of FLOWY_APP_LEGACY_ALLOWLIST) assert.equal(FLOWY_APP_CORE_FILES.has(p), false);
  });

  // Only workspace members inherit lints. Ignore dependencies, metadata and comments.
  const manifests = (text) => inspectWorkspaceManifests(["flowy-core"], () => text);
  for (const valid of [
    "[lints]\nworkspace = true # inherit",
    "lints.workspace = true\n[package]",
    "lints = { workspace = true }",
    "['lints']\n\"workspace\" = true",
    "[[bin]]\nname = 'flowy-app'\n[lints]\nworkspace = true",
  ]) {
    check(() => assert.deepEqual(manifests(valid), []));
  }
  for (const missing of [
    "[package]\nname = 'flowy-core'",
    "[lints]",
    "[[lints]]\nworkspace = true",
    "[[package.metadata.x]]\nlints.workspace = true",
    "[[package.metadata.x]]\nlints = { workspace = true }",
    "[lints]\n# workspace = true",
    "[lints]\nworkspace = false",
    "[package.metadata.lints]\nworkspace = true",
    "[dependencies]\nlints.workspace = true",
    "[dependencies]\nflowy-ui = { workspace = true }",
    "[package]\ndescription = '''\n[lints]\nworkspace = true\n'''",
    '[package]\ndescription = """\n[lints]\nworkspace = true\n"""',
    '[package]\ndescription = """\n[lints]\nworkspace = true\n""""',
  ]) {
    check(() => assert.match(manifests(missing)[0], /flowy-core\/Cargo\.toml:.*\[lints\].*workspace = true/));
  }
  check(() => assert.match(inspectWorkspaceManifests([], () => null)[0], /Cargo\.toml:.*no workspace members/));
  check(() => assert.match(manifests(null)[0], /flowy-core\/Cargo\.toml:.*missing/));

  // Real Cargo metadata integration: renamed package dir, excluded non-members, metadata failure.
  {
    const ws = mkdtempSync(join(tmpdir(), "flowy18-lint-dag-"));
    try {
      const writeCrate = (relDir, manifest) => {
        mkdirSync(join(ws, relDir, "src"), { recursive: true });
        writeFileSync(join(ws, relDir, "Cargo.toml"), manifest, "utf8");
        writeFileSync(join(ws, relDir, "src", "lib.rs"), "", "utf8");
      };
      writeFileSync(
        join(ws, "Cargo.toml"),
        '[workspace]\nresolver = "2"\nmembers = ["crates/flowy-core", "crates/custom-dir"]\n[workspace.lints.rust]\n',
        "utf8",
      );
      writeCrate("crates/flowy-core", '[package]\nname = "flowy-core"\nversion = "0.1.0"\nedition = "2021"\n[lints]\nworkspace = true\n');
      const renamedBase = '[package]\nname = "flowy-renamed"\nversion = "0.1.0"\nedition = "2021"\n';
      writeCrate("crates/custom-dir", renamedBase);
      writeCrate("patches/third-party", '[package]\nname = "third-party"\nversion = "0.1.0"\nedition = "2021"\n');
      writeCrate("crates/unlisted-dir", '[package]\nname = "unlisted-dir"\nversion = "0.1.0"\nedition = "2021"\n');

      check(() => {
        const issues = inspectCrateLayerDag(join(ws, "crates"));
        assert.equal(issues.length, 1, `expected only renamed member failure, got: ${issues.join("; ")}`);
        assert.match(issues[0], /^crates\/custom-dir\/Cargo\.toml:.*\[lints\].*workspace = true/);
      });
      writeFileSync(join(ws, "crates/custom-dir/Cargo.toml"), `${renamedBase}[lints]\nworkspace = true\n`, "utf8");
      check(() => assert.deepEqual(inspectCrateLayerDag(join(ws, "crates")), []));
      check(() =>
        assert.match(
          inspectCrateLayerDag(join(ws, "missing-workspace", "crates"))[0] ?? "",
          /cannot load workspace members/,
        ),
      );
    } finally {
      rmSync(ws, { recursive: true, force: true });
    }
  }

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
  check(() =>
    assert.deepEqual(
      inspectCrateManifestDeps(
        "flowy-agent-store",
        "[dependencies]\nflowy-core = { workspace = true }\nrusqlite = { workspace = true }\nserde = { workspace = true }\nsha2 = { workspace = true }\nuuid = { workspace = true }\n",
      ),
      [],
      "flowy-agent-store allows flowy-core and lightweight sync persistence dependencies",
    ),
  );
  check(() =>
    assert.equal(
      inspectCrateManifestDeps(
        "flowy-agent-store",
        [
          "[dependencies]",
          "flowy-agent-core = { workspace = true }",
          "flowy-ui = { workspace = true }",
          "gpui = { workspace = true }",
          "gpui-kit = { workspace = true }",
          "reqwest = { workspace = true }",
          "rpi-ai = { workspace = true }",
          "tokio = { workspace = true }",
          "tokio-util = { workspace = true }",
          "futures = { workspace = true }",
          "async-trait = { workspace = true }",
        ].join("\n"),
      ).length,
      10,
      "flowy-agent-store rejects non-core workspace crates, GPUI, HTTP, LLM, and async runtimes",
    ),
  );
  check(() =>
    assert.deepEqual(
      inspectCrateManifestDeps(
        "flowy-memory",
        "[dependencies]\nflowy-core = { workspace = true }\nrusqlite = { workspace = true }\nserde = { workspace = true }\nthiserror = { workspace = true }\ntokio = { version = \"1\", default-features = false, features = [\"sync\"] }\nuuid = { workspace = true }\n",
      ),
      [],
      "flowy-memory allows flowy-core, sqlite, serialization, uuid, and tokio sync",
    ),
  );
  check(() =>
    assert.equal(
      inspectCrateManifestDeps(
        "flowy-memory",
        [
          "[dependencies]",
          "flowy-agent-store = { workspace = true }",
          "flowy-agent = { workspace = true }",
          "flowy-ui = { workspace = true }",
          "gpui = { workspace = true }",
          "gpui-kit = { workspace = true }",
          "reqwest = { workspace = true }",
          "rpi-ai = { workspace = true }",
          "tokio-util = { workspace = true }",
          "futures = { workspace = true }",
          "async-trait = { workspace = true }",
        ].join("\n"),
      ).length,
      10,
      "flowy-memory rejects non-core workspace crates, GPUI, HTTP, LLM, and extra async crates",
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
      legacyThemeRender: new Set([
        "flowy-ui/src/components/overlays/modal_shell.rs",
        "flowy-ui/src/components/overlays/deleted.rs",
      ]),
    },
  );
  check(() => assert.equal(staleRenderIssues.length, 2, "detects stale and missing entries in LEGACY_THEME_RENDER_ALLOWLIST"));

  // 6. flowy-desktop direct UI hot-patch deps (dx 0.7.10 1-hop watcher)
  const fullDesktopManifest = [
    "[dependencies]",
    ...DESKTOP_HOTPATCH_UI_DEPS.map((dep) => `${dep} = { workspace = true }`),
  ].join("\n");
  check(() => assert.deepEqual(inspectDesktopHotpatchManifest(fullDesktopManifest), []));
  check(() =>
    assert.match(
      inspectDesktopHotpatchManifest(fullDesktopManifest.replace("flowy-board = { workspace = true }\n", ""))[0] ?? "",
      /missing direct \[dependencies\] entry 'flowy-board'/,
    ),
  );
  check(() =>
    assert.match(
      inspectDesktopHotpatchManifest(
        fullDesktopManifest.replace("flowy-ui = { workspace = true }", "[target.'cfg(unix)'.dependencies]\nflowy-ui = { workspace = true }"),
      )[0] ?? "",
      /missing direct \[dependencies\] entry 'flowy-ui'/,
    ),
  );

  // 7. Top-level src/<mod>/mod.rs pub(super) anti-widening guard
  check(() => assert.deepEqual(inspectTopLevelModPubSuper("flowy-agent/src/handle/mod.rs", prep("fn child_shared() {}\npub(crate) fn sibling() {}\n// pub(super) fn comment() {}\n#[cfg(test)]\npub(super) fn test_only() {}")), []));
  check(() => assert.deepEqual(inspectTopLevelModPubSuper("flowy-agent/src/handle/guards/mod.rs", prep("pub(super) fn nested_ok() {}")), []));
  check(() => assert.deepEqual(inspectTopLevelModPubSuper("flowy-agent/src/handle/submit.rs", prep("pub(super) fn sibling_ok() {}")), []));
  check(() =>
    assert.match(
      inspectTopLevelModPubSuper("flowy-agent/src/handle/mod.rs", prep("pub(super) fn widened() {}"))[0] ?? "",
      /handle\/mod\.rs:1:.*pub\(super\).*pub\(crate\)/,
    ),
  );

  // 8. types.rs 300-line production cap
  check(() => assert.deepEqual(inspectTypesRsSize("flowy-studio/src/types.rs", lines(300)), []));
  check(() =>
    assert.deepEqual(
      inspectTypesRsSize("flowy-studio/src/types.rs", `${lines(250)}#[cfg(test)]\nmod tests {\n${lines(100)}}\n`),
      [],
    ),
  );
  check(() => assert.deepEqual(inspectTypesRsSize("flowy-studio/src/other.rs", lines(500)), []));
  check(() =>
    assert.match(
      inspectTypesRsSize("flowy-studio/src/types.rs", lines(301))[0] ?? "",
      /types\.rs: production line count 301 exceeds types\.rs hard limit \(300/,
    ),
  );
}
