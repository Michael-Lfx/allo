#!/usr/bin/env bun
/**
 * Flowy 1.8 static doc, line/section-anchor, test-filter, crate-ledger, and a11y key contracts.
 * Companion to check-ui-contracts.mjs; safe to run with Bun or Node.
 * (Raw ScrollArea / scrollbar_width rules are enforced by Clippy `disallowed-methods`.)
 */
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { basename, dirname, join, posix, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { allLinuxPartitionedCrates, allPartitionedCrates } from "./ci-dag-plan.mjs";
import { scanTomlUnquoted, stripTomlComment } from "./lib/architecture-gates.mjs";
import {
  closing,
  codeOnly,
  isWindowsOnlyCfgAttr,
  parseModDecls,
  resolveTestOnlyPaths,
  rustFiles,
  stripTestCode,
} from "./lib/rust-scan.mjs";

export { stripTestCode };

const defaultRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");

// Shrink-only baseline of historical docs/plans links predating this check.
// All live docs (AGENTS.md, DESIGN.md, docs/architecture/**, new plans) require 0.
const legacyDocLinkAllowlist = new Map([
  ["docs/plans/conversation-artifact-library.zh.md", 3],
]);

// Core living architecture/design/convention docs whose inline backtick `crates/.../*.rs`
// references must resolve to real files (catches stale paths after module splits).
const livingDocBacktickPathDocs = new Set([
  "AGENTS.md",
  "DESIGN.md",
  "docs/conventions.md",
  "docs/gpui-pre-and-kit.md",
  "docs/architecture/README.md",
  "docs/architecture/router-work-and-tool-extension.md",
]);

// Living docs where `#L<n>` / `#L<n>-L<m>` line anchors, `#section` Markdown
// heading/HTML anchors, and bare section-number reference hygiene are enforced.
const livingDocLineAnchorDocs = new Set([
  ...livingDocBacktickPathDocs,
  "BLOCKED.md",
  "docs/README.md",
  "docs/architecture/flowy-v0/README.md",
  "docs/architecture/flowy-v0/BLOCKED.md",
  "docs/plans/README.md",
  "docs/plans/windows-build-rebase-pitfalls.md",
]);

const BACKTICK_RUST_PATH_RE =
  /`((?:flowy18_wip\/)?(?:crates\/)?flowy-[a-z0-9-]+\/(?:src|tests|examples)\/[A-Za-z0-9_./-]+\.rs)(#[^`]+|:[0-9:-]+|::[A-Za-z0-9_:]+)?`/g;

const LINE_ANCHOR_RE = /^#?L(\d+)(?:-L(\d+))?$/;

// Bare section-number references (`[Doc](a.md) §§5–8`, `[Doc §5.14](a.md)`, or
// ``[`Doc §5`](a.md)``) on relative Markdown links that omit a `#heading-slug` anchor.
const BARE_SECTION_NUM_RE = /§§?\s*\d+(?:\.\d+)*(?:\s*[–—-]\s*§?\d+(?:\.\d+)*)?/;
const BARE_MD_LINK_RE =
  /(?<!!)\[([^[\]]*)\]\(([^)?#\s]+\.md)(?:\?[^)#\s]*)?(?:\s+(?:"[^"]*"|'[^']*'))?\)(\s*§§?\s*\d+(?:\.\d+)*(?:\s*[–—-]\s*§?\d+(?:\.\d+)*)?)?/gi;

// Only inspects explicit crate-relative .rs paths inside Mermaid blocks of living docs
// (bare filenames without a crate/(src|tests|examples) prefix are not guessed).
const MERMAID_RUST_PATH_RE =
  /(?<![A-Za-z0-9_./-])(?:\.\.?\/)*(?:flowy18_wip\/)?(?:crates\/)?flowy-[a-z0-9-]+\/(?:src|tests|examples)\/[A-Za-z0-9_./-]+\.rs(?![A-Za-z0-9_-])/g;

// Workspace crates not yet included in the current CI coverage matrix; all 21
// workspace crates are covered by both full cargo test and --all-targets clippy.
export const CI_CRATE_EXEMPTIONS = new Set();

const CI_FULL_COVERAGE_JOB_OUTPUTS = new Map([
  ["windows-core-agent", "run_windows_core"],
  ["windows-ui-foundation", "run_windows_ui_foundation"],
  ["windows-ui-app", "run_windows_ui_app"],
]);
const CI_FULL_COVERAGE_JOBS = new Set(CI_FULL_COVERAGE_JOB_OUTPUTS.keys());
const YAML_BLOCK_HEADER_RE = /^([|>])(?:([+-])([1-9])?|([1-9])([+-])?)?(?:\s+#.*)?$/;
const CARGO_VALUE_FLAGS = new Set(["--manifest-path", "--target", "--target-dir", "--profile", "--features", "-F", "--color", "--jobs", "-j", "--message-format", "--config"]);
const CARGO_TEST_SINGLE_TARGET_FLAGS = new Set(["--lib", "--bins", "--bin", "--tests", "--test", "--examples", "--example", "--benches", "--bench", "--doc", "--no-run", "--ignored"]);
const CARGO_TEST_SINGLE_TARGET_PREFIXES = ["--bin=", "--test=", "--example=", "--bench="];
const NEXTEST_VALUE_FLAGS = new Set([
  "--config-file", "--user-config-file", "--tool-config-file", "--cargo-profile",
  "--retries", "--test-threads", "--status-level", "--final-status-level",
  "--failure-output", "--success-output", "--workspace-remap", "--target-dir-remap",
  "--archive-file", "-P",
]);
const NEXTEST_FORBIDDEN_VALUE_FLAGS = new Set(["-E", "--filterset", "--run-ignored", "--partition", "--no-tests"]);
const NEXTEST_FORBIDDEN_PREFIXES = ["-E=", "--filterset=", "--run-ignored=", "--partition=", "--no-tests="];
const TEST_HARNESS_VALUE_FLAGS = new Set(["--test-threads", "--color", "--format", "--logfile", "--report-time", "--shuffle-seed"]);
const TEST_HARNESS_FORBIDDEN_FLAGS = new Set(["--ignored", "--exact", "--skip", "--list"]);

function updateFenceState(line, openFence, lineNo = 0) {
  const m = line.match(/^\s*(`{3,}|~{3,})(.*)$/);
  if (!m) return { handled: false, openFence };
  if (!openFence) {
    if (m[1][0] === "`" && m[2].includes("`")) return { handled: false, openFence };
    const lang = m[2].trim().split(/\s+/)[0]?.toLowerCase() ?? "";
    return { handled: true, openFence: { char: m[1][0], len: m[1].length, line: lineNo, lang } };
  }
  if (m[1][0] === openFence.char && m[1].length >= openFence.len && !m[2].trim()) {
    return { handled: true, openFence: null };
  }
  return { handled: true, openFence };
}

function validateLivingDocRustPath(relPath, lineNo, rawTarget, kind, pathExists, repoRoot, brokenLinkResolved = null) {
  const stripped = rawTarget.replace(/^(?:\.\/)+/, "").replace(/^flowy18_wip\//, "");
  const display = kind === "backtick" ? `\`${rawTarget}\`` : rawTarget;
  if (stripped.split("/").includes("..")) {
    return `${relPath}:${lineNo}: parent traversal '..' is forbidden in ${kind} Rust path: ${display}`;
  }
  const resolvedTarget = resolve(repoRoot, stripped.startsWith("crates/") ? stripped : `crates/${stripped}`);
  if (!pathExists(resolvedTarget) && !brokenLinkResolved?.has(resolvedTarget)) {
    return `${relPath}:${lineNo}: broken ${kind} Rust path in living doc: ${display}`;
  }
  return null;
}

const lineCountCache = new Map();
const docTextCache = new Map();
const docAnchorsCache = new Map();

function maskInlineCode(line) {
  const spans = [];
  const masked = line.replace(/(?<!`)(`+)(?!`)([^\r\n]*?)(?<!`)\1(?!`)/g, (_m, _ticks, content) => {
    const trimmed =
      content.length >= 2 && content.startsWith(" ") && content.endsWith(" ") && content.trim().length > 0
        ? content.slice(1, -1)
        : content;
    const idx = spans.length;
    spans.push(trimmed);
    return `\0${idx}\0`;
  });
  return { masked, spans };
}

function restoreInlineCode(text, spans) {
  if (spans.length === 0) return text;
  return text.replace(/\0(\d+)\0/g, (_m, idx) => spans[Number(idx)] ?? "");
}

function defaultReadLineCount(targetPath) {
  if (lineCountCache.has(targetPath)) return lineCountCache.get(targetPath);
  if (!existsSync(targetPath) || !statSync(targetPath).isFile()) {
    lineCountCache.set(targetPath, null);
    return null;
  }
  const text = readFileSync(targetPath, "utf8");
  const lines = text.length === 0 ? 0 : text.replace(/\r?\n$/, "").split(/\r?\n/).length;
  lineCountCache.set(targetPath, lines);
  return lines;
}

function defaultReadDocText(targetPath) {
  if (docTextCache.has(targetPath)) return docTextCache.get(targetPath);
  if (!existsSync(targetPath) || !statSync(targetPath).isFile()) {
    docTextCache.set(targetPath, null);
    return null;
  }
  const text = readFileSync(targetPath, "utf8").replace(/^\uFEFF/, "");
  docTextCache.set(targetPath, text);
  return text;
}

/**
 * GitHub/GFM-compatible heading slugifier supporting ASCII and Unicode/CJK headings.
 * Keeps Unicode letters, marks, numbers, hyphens, and underscores; strips punctuation
 * and turns each space into `-` (without collapsing `--`, matching github-slugger).
 */
export function slugifyGithubHeading(rawHeading) {
  const { masked, spans } = maskInlineCode(rawHeading);
  const stripped = masked
    .replace(/!?\[([^[\]]*)\]\([^)]*\)/g, "$1")
    .replace(/<[^>]+>/g, "")
    .replace(
      /(^|[\s([{"'（【「*])(__?)([^\s_*](?:.*?[^\s_*])?)\2(?=$|[\s.,;:!?)\]}"'）】」。，、；：！？*])/g,
      "$1$3",
    )
    .replace(/\\([\\`*_{}[\]()#+\-.!~|<>])/g, "$1");
  const plain = restoreInlineCode(stripped, spans)
    .replace(/[\uFE00-\uFE0F\u200D]/g, "")
    .replace(/\t/g, " ")
    .trim()
    .toLowerCase();
  return plain
    .replace(/[^\p{L}\p{M}\p{N} _-]/gu, "")
    .replace(/ /g, "-");
}

/**
 * Extract valid Markdown section anchors (ATX heading slugs with duplicate `-1`/`-2`
 * disambiguation + explicit `<a id="...">` / `<a name="...">` anchors) outside fenced
 * code blocks and optional YAML frontmatter.
 */
export function extractMarkdownAnchors(markdownText) {
  const anchors = new Set();
  const occurrences = new Map();
  const lines = markdownText.replace(/^\uFEFF/, "").split(/\r?\n/);

  let startIdx = 0;
  if (lines[0]?.trim() === "---") {
    for (let j = 1; j < lines.length; j++) {
      const t = lines[j].trim();
      if (t === "---" || t === "...") {
        startIdx = j + 1;
        break;
      }
    }
  }

  let openFence = null;
  for (let i = startIdx; i < lines.length; i++) {
    const line = lines[i];
    const fence = updateFenceState(line, openFence, i + 1);
    openFence = fence.openFence;
    if (fence.handled || openFence) continue;

    const { masked: strippedInline } = maskInlineCode(line);
    for (const tag of strippedInline.matchAll(/<a\b([^>]*)>/gi)) {
      for (const attr of tag[1].matchAll(/(?:^|\s)(?:id|name)\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\s>"']+))/gi)) {
        const id = (attr[1] ?? attr[2] ?? attr[3] ?? "").trim();
        if (id) anchors.add(id);
      }
    }

    const headingMatch = line.match(/^ {0,3}(#{1,6})(?:[ \t]+(.*))?$/);
    if (!headingMatch) continue;
    const rawHeading = (headingMatch[2] ?? "").trim().replace(/(?:^|[ \t]+)#+$/, "").trim();
    if (!rawHeading) continue;
    const base = slugifyGithubHeading(rawHeading);
    if (!base) continue;

    let slug = base;
    if (occurrences.has(base)) {
      let n = occurrences.get(base);
      do {
        n += 1;
        slug = `${base}-${n}`;
      } while (occurrences.has(slug));
      occurrences.set(base, n);
    }
    occurrences.set(slug, 0);
    anchors.add(slug);
  }
  return anchors;
}

function validateLineAnchor(relPath, lineNo, displayTarget, fragment, resolvedTarget, readLineCount) {
  if (!fragment) return null;
  const anchor = fragment.match(LINE_ANCHOR_RE);
  if (!anchor) return null;
  const start = Number(anchor[1]);
  const end = anchor[2] ? Number(anchor[2]) : null;
  const totalLines = readLineCount(resolvedTarget);
  if (totalLines === null) return null;
  if (start < 1 || start > totalLines || (end !== null && (end < start || end > totalLines))) {
    return `${relPath}:${lineNo}: out-of-range line anchor in living doc: ${displayTarget} (target has ${totalLines} lines)`;
  }
  return null;
}

function validateSectionAnchor(relPath, lineNo, displayTarget, rawFragment, anchors) {
  if (!rawFragment) {
    return `${relPath}:${lineNo}: empty section anchor in living doc: ${displayTarget}`;
  }
  let decoded = rawFragment;
  try { decoded = decodeURIComponent(rawFragment); } catch { /* keep literal */ }
  if (!anchors.has(decoded)) {
    return `${relPath}:${lineNo}: broken markdown section anchor in living doc: ${displayTarget}`;
  }
  return null;
}

function collectBareSectionRefIssues(relPath, lineNo, maskedLine, spans) {
  const issues = [];
  BARE_MD_LINK_RE.lastIndex = 0;
  for (const m of maskedLine.matchAll(BARE_MD_LINK_RE)) {
    const [, maskedLabel, targetPath, trailingBare] = m;
    if (/^(?:https?:|mailto:|file:|\/|[a-zA-Z]:[\\/])/i.test(targetPath)) continue;
    const restoredLabel = restoreInlineCode(maskedLabel, spans);
    if (trailingBare || BARE_SECTION_NUM_RE.test(restoredLabel)) {
      const display = restoreInlineCode(m[0], spans);
      issues.push(
        `${relPath}:${lineNo}: bare section reference without '#anchor' is forbidden in living doc: ${display} (link directly to a '#heading-slug' anchor instead)`,
      );
    }
  }
  return issues;
}

export function inspectMarkdownContent(
  relPath,
  rawBytesOrText,
  baseDir,
  pathExists = existsSync,
  repoRoot = defaultRoot,
  readLineCount = defaultReadLineCount,
  readDocText = defaultReadDocText,
) {
  const rawBuffer = typeof rawBytesOrText === "string" ? Buffer.from(rawBytesOrText, "utf8") : rawBytesOrText;
  const issues = [];
  if (rawBuffer[0] === 0xef && rawBuffer[1] === 0xbb && rawBuffer[2] === 0xbf) {
    issues.push(`${relPath}:1: UTF-8 BOM is forbidden in markdown docs`);
  }
  if (rawBuffer.includes(0x0d)) {
    issues.push(`${relPath}: CRLF (\\r) line endings are forbidden in markdown docs`);
  }

  const text = rawBuffer.toString("utf8").replace(/^\uFEFF/, "");
  const lines = text.split(/\r?\n/);
  const selfLineCount = text.length === 0 ? 0 : text.replace(/\r?\n$/, "").split(/\r?\n/).length;
  let openFence = null;
  const linkIssues = [];
  const checkLineAnchors = livingDocLineAnchorDocs.has(relPath);
  let selfAnchors = null;
  const getSelfAnchors = () => {
    if (selfAnchors === null) selfAnchors = extractMarkdownAnchors(text);
    return selfAnchors;
  };
  const getTargetAnchors = (resolvedLink, targetText) => {
    if (readDocText === defaultReadDocText) {
      let cached = docAnchorsCache.get(resolvedLink);
      if (!cached) {
        cached = extractMarkdownAnchors(targetText);
        docAnchorsCache.set(resolvedLink, cached);
      }
      return cached;
    }
    return extractMarkdownAnchors(targetText);
  };

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const fence = updateFenceState(line, openFence, i + 1);
    openFence = fence.openFence;
    if (fence.handled) continue;
    if (openFence) {
      if (openFence.lang === "mermaid" && livingDocBacktickPathDocs.has(relPath)) {
        for (const match of line.matchAll(MERMAID_RUST_PATH_RE)) {
          const issue = validateLivingDocRustPath(relPath, i + 1, match[0], "mermaid", pathExists, repoRoot);
          if (issue) issues.push(issue);
        }
      }
      continue;
    }

    const { masked: stripped, spans } = maskInlineCode(line);
    if (checkLineAnchors) {
      issues.push(...collectBareSectionRefIssues(relPath, i + 1, stripped, spans));
    }
    const brokenLinkResolved = new Set();
    for (const match of stripped.matchAll(/!?\[[^[\]]*\]\(([^)\s]+)(?:\s+(?:"[^"]*"|'[^']*'))?\)/g)) {
      const target = match[1];
      if (/^(?:https?:|mailto:|<https?:)/.test(target)) continue;
      if (target.startsWith("#")) {
        if (checkLineAnchors) {
          const fragment = target.slice(1);
          if (LINE_ANCHOR_RE.test(fragment)) {
            const anchorIssue = validateLineAnchor(relPath, i + 1, target, fragment, relPath, () => selfLineCount);
            if (anchorIssue) issues.push(anchorIssue);
          } else {
            const anchorIssue = validateSectionAnchor(relPath, i + 1, target, fragment, getSelfAnchors());
            if (anchorIssue) issues.push(anchorIssue);
          }
        }
        continue;
      }
      if (/^(?:file:|\/|[a-zA-Z]:[\\/])/.test(target)) {
        linkIssues.push(`${relPath}:${i + 1}: machine-local or root-absolute link is forbidden: ${target}`);
        continue;
      }
      const hashIdx = target.indexOf("#");
      const beforeHash = hashIdx >= 0 ? target.slice(0, hashIdx) : target;
      const fragment = hashIdx >= 0 ? target.slice(hashIdx + 1) : "";
      const clean = beforeHash.split("?", 1)[0];
      if (!clean) continue;
      let decoded = clean;
      try { decoded = decodeURIComponent(clean); } catch { /* keep literal */ }
      const resolvedLink = resolve(baseDir, decoded);
      if (!pathExists(resolvedLink)) {
        brokenLinkResolved.add(resolvedLink);
        linkIssues.push(`${relPath}:${i + 1}: broken relative markdown link: ${target}`);
      } else if (checkLineAnchors && hashIdx >= 0) {
        if (LINE_ANCHOR_RE.test(fragment)) {
          const anchorIssue = validateLineAnchor(relPath, i + 1, target, fragment, resolvedLink, readLineCount);
          if (anchorIssue) issues.push(anchorIssue);
        } else if (resolvedLink.toLowerCase().endsWith(".md")) {
          const targetText = readDocText(resolvedLink);
          if (targetText === null) {
            issues.push(`${relPath}:${i + 1}: unable to read target markdown for section anchor in living doc: ${target}`);
          } else {
            const anchorIssue = validateSectionAnchor(
              relPath,
              i + 1,
              target,
              fragment,
              getTargetAnchors(resolvedLink, targetText),
            );
            if (anchorIssue) issues.push(anchorIssue);
          }
        }
      }
    }

    if (livingDocBacktickPathDocs.has(relPath) || checkLineAnchors) {
      for (const match of line.matchAll(BACKTICK_RUST_PATH_RE)) {
        if (livingDocBacktickPathDocs.has(relPath)) {
          const issue = validateLivingDocRustPath(relPath, i + 1, match[1], "backtick", pathExists, repoRoot, brokenLinkResolved);
          if (issue) {
            issues.push(issue);
            continue;
          }
        }
        if (checkLineAnchors && match[2]?.startsWith("#")) {
          const strippedTarget = match[1].replace(/^(?:\.\/)+/, "").replace(/^flowy18_wip\//, "");
          const resolvedTarget = resolve(repoRoot, strippedTarget.startsWith("crates/") ? strippedTarget : `crates/${strippedTarget}`);
          if (pathExists(resolvedTarget)) {
            const anchorIssue = validateLineAnchor(relPath, i + 1, `\`${match[1]}${match[2]}\``, match[2], resolvedTarget, readLineCount);
            if (anchorIssue) issues.push(anchorIssue);
          }
        }
      }
    }
  }

  if (openFence) {
    issues.push(`${relPath}:${openFence.line}: unclosed fenced code block`);
  }
  const allowedLinks = legacyDocLinkAllowlist.get(relPath) ?? 0;
  if (linkIssues.length > allowedLinks) {
    issues.push(...linkIssues.slice(allowedLinks));
  } else if (allowedLinks > 0 && linkIssues.length < allowedLinks) {
    issues.push(
      `${relPath}: stale entry in legacyDocLinkAllowlist (actual ${linkIssues.length} < allowed ${allowedLinks}) — shrink or remove it in scripts/check-docs-and-scroll.mjs`,
    );
  }
  return issues;
}

export function inspectLocaleNaming(relPath, messages) {
  const issues = [];
  if (messages === null || Array.isArray(messages) || typeof messages !== "object") {
    return [`${relPath}: locale dictionary must be an object`];
  }
  for (const key of Object.keys(messages)) {
    if (key.startsWith("a11y.") && !/^a11y\.[a-z0-9_]+$/.test(key)) {
      issues.push(`${relPath}: a11y key '${key}' must use lowercase snake_case after 'a11y.'`);
    }
  }
  return issues;
}

function parseWorkspaceCrateMembers(cargoTomlText) {
  const members = new Set();
  let inWorkspace = false;
  let collecting = false;
  let arrayBuf = "";
  for (const rawLine of cargoTomlText.split(/\r?\n/)) {
    const stripped = stripTomlComment(rawLine).trim();
    if (!stripped) continue;
    if (collecting) {
      const closeIdx = scanTomlUnquoted(stripped, (ch) => ch !== "]");
      if (closeIdx < stripped.length) { arrayBuf += ` ${stripped.slice(0, closeIdx)}`; collecting = false; break; }
      arrayBuf += ` ${stripped}`;
      continue;
    }
    if (stripped.startsWith("[") && stripped.endsWith("]")) {
      if (stripped.slice(1, -1).trim() === "workspace") { inWorkspace = true; continue; }
      if (inWorkspace) break;
      continue;
    }
    if (!inWorkspace) continue;
    const m = stripped.match(/^members\s*=\s*\[(.*)$/);
    if (!m) continue;
    const closeIdx = scanTomlUnquoted(m[1], (ch) => ch !== "]");
    if (closeIdx < m[1].length) { arrayBuf = m[1].slice(0, closeIdx); break; }
    arrayBuf = m[1];
    collecting = true;
  }
  if (collecting) return new Set();
  for (const m of arrayBuf.matchAll(/(?:"([^"]+)"|'([^']+)')/g)) {
    const item = m[1] ?? m[2];
    if (item.startsWith("crates/")) {
      const name = item.slice("crates/".length);
      if (name && !name.includes("/")) members.add(name);
    }
  }
  return members;
}

function unquoteYamlScalar(rhs) {
  if (rhs.length >= 2 && rhs[0] === '"') {
    const m = rhs.match(/^"((?:\\.|[^"\\])*)"(?:\s+#.*)?$/);
    if (m) return m[1].replace(/\\(.)/g, "$1");
  }
  if (rhs.length >= 2 && rhs[0] === "'") {
    const m = rhs.match(/^'((?:''|[^'])*)'(?:\s+#.*)?$/);
    if (m) return m[1].replace(/''/g, "'");
  }
  return rhs;
}

function foldYamlLines(lines) {
  let out = "";
  let blankRun = 0;
  for (const line of lines) {
    if (!line.trim()) { if (out) blankRun++; continue; }
    if (out) out += blankRun > 0 ? "\n".repeat(blankRun) : " ";
    out += line;
    blankRun = 0;
  }
  return out;
}

function unwrapActionsExpr(expr) {
  const trimmed = expr.trim();
  if (!trimmed || YAML_BLOCK_HEADER_RE.test(trimmed)) return null;
  const scalar = unquoteYamlScalar(trimmed).trim();
  const m = scalar.match(/^\$\{\{\s*(.+?)\s*\}\}$/);
  return (m ? m[1] : scalar).trim();
}

function isAllowedFullCoverageJobIf(expr, jobName) {
  if (expr === null) return true;
  const inner = unwrapActionsExpr(expr);
  if (!inner) return false;
  const expectedOutput = CI_FULL_COVERAGE_JOB_OUTPUTS.get(jobName);
  if (!expectedOutput) return false;
  const m = inner.match(/^!cancelled\(\)\s*&&\s*needs\.dag-plan\.outputs\.([a-z0-9_]+)\s*!=\s*['"]false['"]$/);
  return m?.[1] === expectedOutput;
}

function isAllowedFullMatrixStepIf(expr) {
  if (expr === null) return true;
  const inner = unwrapActionsExpr(expr);
  if (!inner) return false;
  return (
    /^needs\.dag-plan\.outputs\.full_matrix\s*(?:!=\s*['"]false['"]|==\s*['"]true['"])$/.test(inner)
    || /^(?:['"]false['"]\s*!=|['"]true['"]\s*==)\s*needs\.dag-plan\.outputs\.full_matrix$/.test(inner)
  );
}

function extractJobRunScripts(workflowYmlText, targetJobs) {
  const jobScriptsByJob = new Map();
  const foundJobs = new Set();
  const activeJobs = new Set();
  const duplicateJobs = new Set();
  let inJobs = false, jobIndent = null, jobKeyIndent = null, currentJob = null, jobIfExpr = null;
  let jobScripts = [];
  let stepsIndent = null, stepItemIndent = null, stepKeyIndent = null;
  let currentStep = null;
  let block = null;
  let plainScalar = null;

  const flushPlainScalar = () => {
    if (!plainScalar) return;
    const { value, commit } = plainScalar;
    plainScalar = null;
    commit(value);
  };
  const flushBlock = () => {
    if (!block) return;
    if (block.collect && currentStep) {
      currentStep.scripts.push(block.folded ? foldYamlLines(block.lines) : block.lines.join("\n"));
    }
    block = null;
  };
  const flushStep = () => {
    flushBlock();
    flushPlainScalar();
    if (!currentStep) return;
    if (currentJob && targetJobs.has(currentJob) && isAllowedFullMatrixStepIf(currentStep.ifExpr)) {
      jobScripts.push(...currentStep.scripts);
    }
    currentStep = null;
  };
  const flushJob = () => {
    flushStep();
    if (currentJob && targetJobs.has(currentJob)) {
      if (foundJobs.has(currentJob)) {
        duplicateJobs.add(currentJob);
        activeJobs.delete(currentJob);
        jobScriptsByJob.delete(currentJob);
      } else {
        foundJobs.add(currentJob);
        if (isAllowedFullCoverageJobIf(jobIfExpr, currentJob)) {
          activeJobs.add(currentJob);
          jobScriptsByJob.set(currentJob, jobScripts);
        }
      }
    }
    jobScripts = [];
  };
  const openBlock = (parentIndent, ind, collect) => {
    const explicit = Number(ind[3] ?? ind[4] ?? 0);
    block = { parentIndent, contentIndent: explicit > 0 ? parentIndent + explicit : null, folded: ind[1] === ">", lines: [], collect };
  };
  const startIfScalar = (keyIndent, rhs, assign) => {
    const ind = rhs.match(YAML_BLOCK_HEADER_RE);
    if (ind) {
      assign(rhs);
      openBlock(keyIndent, ind, false);
    } else {
      plainScalar = { keyIndent, value: rhs, commit: assign };
    }
  };
  const handleRunRhs = (keyIndent, rhs, collect) => {
    const ind = rhs.match(YAML_BLOCK_HEADER_RE);
    if (ind) {
      openBlock(keyIndent, ind, collect);
    } else if (collect && currentStep) {
      const step = currentStep;
      plainScalar = {
        keyIndent,
        value: rhs,
        commit: (v) => {
          const script = unquoteYamlScalar(v).trim();
          if (script) step.scripts.push(script);
        },
      };
    }
  };
  const maybeOpenNonRunBlock = (parentIndent, text) => {
    const ind = text.match(/^[A-Za-z0-9_-]+\s*:\s*(.+)$/)?.[1].match(YAML_BLOCK_HEADER_RE);
    if (ind) openBlock(parentIndent, ind, false);
  };
  const handleStepKeyLine = (keyIndent, text, collect) => {
    const runM = text.match(/^run\s*:(.*)$/);
    if (runM) { handleRunRhs(keyIndent, runM[1].trim(), collect); return; }
    const ifM = text.match(/^if\s*:(.*)$/);
    if (ifM && currentStep) {
      const step = currentStep;
      startIfScalar(keyIndent, ifM[1].trim(), (v) => { step.ifExpr = step.ifExpr === null ? v : ""; });
      return;
    }
    maybeOpenNonRunBlock(keyIndent, text);
  };

  for (const rawLine of workflowYmlText.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    const indent = rawLine.length - rawLine.trimStart().length;
    if (block) {
      if (!trimmed) { block.lines.push(""); continue; }
      if (block.contentIndent === null && indent > block.parentIndent) block.contentIndent = indent;
      if (block.contentIndent !== null && indent >= block.contentIndent) { block.lines.push(rawLine.slice(block.contentIndent)); continue; }
      flushBlock();
    }
    if (!trimmed || trimmed.startsWith("#")) continue;
    if (plainScalar) {
      if (indent > plainScalar.keyIndent) {
        plainScalar.value = plainScalar.value ? `${plainScalar.value} ${trimmed}` : trimmed;
        continue;
      }
      flushPlainScalar();
    }
    if (!inJobs) { if (indent === 0 && /^jobs\s*:\s*(?:#.*)?$/.test(trimmed)) inJobs = true; continue; }
    if (indent === 0) break;

    if (jobIndent === null) jobIndent = indent;
    if (indent === jobIndent) {
      flushJob();
      currentJob = trimmed.match(/^([A-Za-z0-9_-]+)\s*:\s*(?:#.*)?$/)?.[1] ?? null;
      jobKeyIndent = stepsIndent = stepItemIndent = stepKeyIndent = null;
      jobIfExpr = null;
      continue;
    }
    if (!currentJob) continue;
    if (jobKeyIndent === null) jobKeyIndent = indent;
    const collect = targetJobs.has(currentJob);

    if (stepsIndent !== null && (indent < stepsIndent || (indent === stepsIndent && !/^-(?:\s+|$)/.test(trimmed)))) {
      flushStep();
      stepsIndent = stepItemIndent = stepKeyIndent = null;
    }
    if (stepsIndent === null) {
      if (indent === jobKeyIndent && /^steps\s*:\s*(?:#.*)?$/.test(trimmed)) {
        stepsIndent = indent;
      } else if (indent === jobKeyIndent && /^if\s*:/.test(trimmed)) {
        startIfScalar(indent, trimmed.slice(trimmed.indexOf(":") + 1).trim(), (v) => {
          jobIfExpr = jobIfExpr === null ? v : "";
        });
      } else {
        maybeOpenNonRunBlock(indent, trimmed);
      }
      continue;
    }

    const itemMatch = rawLine.match(/^( *)(-(?:\s+|$))(.*)$/);
    if (itemMatch && (stepItemIndent === null || indent === stepItemIndent)) {
      flushStep();
      stepItemIndent = indent;
      const rest = itemMatch[3].trim();
      currentStep = { ifExpr: null, scripts: [] };
      if (!rest || rest.startsWith("#")) {
        stepKeyIndent = null;
      } else {
        stepKeyIndent = itemMatch[1].length + itemMatch[2].length;
        handleStepKeyLine(stepKeyIndent, rest, collect);
      }
      continue;
    }
    if (currentStep && stepKeyIndent === null && indent > stepItemIndent) {
      stepKeyIndent = indent;
    }
    if (stepKeyIndent !== null && indent === stepKeyIndent && currentStep) {
      handleStepKeyLine(indent, trimmed, collect);
      continue;
    }
    maybeOpenNonRunBlock(indent, trimmed);
  }
  flushJob();
  return { scripts: [...jobScriptsByJob.values()].flat(), foundJobs, activeJobs, duplicateJobs };
}

/** Single-pass shell lexer/splitter: strips `#` comments, joins `\` continuations, splits `;`/`&&`/newlines, and taints `|`/`||`. */
function lexShellCommands(scriptText) {
  const commands = [];
  let tokens = [], tainted = false, tok = "", inTok = false, quote = null;
  const pushTok = () => { if (inTok) { tokens.push(tok); tok = ""; inTok = false; } };
  const flushCmd = () => { pushTok(); if (tokens.length) commands.push({ tokens, tainted }); tokens = []; tainted = false; };

  for (let i = 0; i < scriptText.length; i++) {
    const ch = scriptText[i], next = scriptText[i + 1];
    if (quote === "'") { if (ch === "'") quote = null; else tok += ch; continue; }
    if (quote === '"') {
      if (ch === "\\" && i + 1 < scriptText.length) {
        if (next === "\n" || (next === "\r" && scriptText[i + 2] === "\n")) i += next === "\r" ? 2 : 1;
        else { tok += next; i++; }
      } else if (ch === '"') quote = null;
      else tok += ch;
      continue;
    }
    if (ch === "\\") {
      const cont = scriptText.slice(i + 1).match(/^[ \t]*\r?\n/);
      if (cont) { i += cont[0].length; continue; }
      if (i + 1 < scriptText.length) { tok += next; inTok = true; i++; }
      continue;
    }
    if (ch === "'" || ch === '"') { quote = ch; inTok = true; continue; }
    if (ch === "#" && !inTok) { const nl = scriptText.indexOf("\n", i); if (nl < 0) break; i = nl - 1; continue; }
    if (ch === "\r" || ch === "\n" || ch === ";") { flushCmd(); continue; }
    if (ch === "&" && next === "&") { flushCmd(); i++; continue; }
    if (ch === "|") { pushTok(); tainted = true; if (next === "|") i++; continue; }
    if (ch === " " || ch === "\t") { pushTok(); continue; }
    tok += ch;
    inTok = true;
  }
  flushCmd();
  return commands;
}

function recordCargoCoverage({ tokens, tainted }, testedCrates, clippyCrates) {
  if (tainted) return;
  let idx = 0;
  while (idx < tokens.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(tokens[idx])) idx++;
  if (tokens[idx] !== "cargo") return;
  const isNextestRun = tokens[idx + 1] === "nextest" && tokens[idx + 2] === "run";
  const subcmd = isNextestRun ? "nextest-run" : tokens[idx + 1];
  if (subcmd !== "test" && subcmd !== "nextest-run" && subcmd !== "clippy") return;

  const rest = tokens.slice(idx + (isNextestRun ? 3 : 2));
  const sepIdx = rest.indexOf("--");
  const cargoArgs = sepIdx >= 0 ? rest.slice(0, sepIdx) : rest;
  const extraArgs = sepIdx >= 0 ? rest.slice(sepIdx + 1) : [];

  const packages = [];
  let hasAllTargets = false, hasSingleTargetOrIgnored = false, hasPositionalArg = false;
  for (let i = 0; i < cargoArgs.length; i++) {
    const tok = cargoArgs[i];
    if (tok === "-p" || tok === "--package") { if (i + 1 < cargoArgs.length) packages.push(cargoArgs[++i]); continue; }
    if (tok.startsWith("--package=") || tok.startsWith("-p=")) { const pkg = tok.slice(tok.indexOf("=") + 1); if (pkg) packages.push(pkg); continue; }
    if (tok === "--all-targets") { hasAllTargets = true; continue; }
    if (CARGO_TEST_SINGLE_TARGET_FLAGS.has(tok) || CARGO_TEST_SINGLE_TARGET_PREFIXES.some((p) => tok.startsWith(p))) {
      hasSingleTargetOrIgnored = true;
      if (tok === "--bin" || tok === "--test" || tok === "--example" || tok === "--bench") i++;
      continue;
    }
    if (subcmd === "nextest-run") {
      if (NEXTEST_FORBIDDEN_VALUE_FLAGS.has(tok)) { hasSingleTargetOrIgnored = true; i++; continue; }
      if (
        NEXTEST_FORBIDDEN_PREFIXES.some((p) => tok.startsWith(p))
        || (tok.startsWith("-E") && tok.length > 2)
        || TEST_HARNESS_FORBIDDEN_FLAGS.has(tok)
        || tok.startsWith("--skip=")
      ) {
        hasSingleTargetOrIgnored = true;
        continue;
      }
      if (NEXTEST_VALUE_FLAGS.has(tok)) { i++; continue; }
    }
    if (CARGO_VALUE_FLAGS.has(tok)) { i++; continue; }
    if (!tok.startsWith("-")) hasPositionalArg = true;
  }

  if (subcmd === "test" || subcmd === "nextest-run") {
    if (hasSingleTargetOrIgnored || hasPositionalArg) return;
    for (let i = 0; i < extraArgs.length; i++) {
      const tok = extraArgs[i];
      if (TEST_HARNESS_FORBIDDEN_FLAGS.has(tok) || tok.startsWith("--skip=")) return;
      if (TEST_HARNESS_VALUE_FLAGS.has(tok)) { i++; continue; }
      if (!tok.startsWith("-")) return;
    }
    for (const pkg of packages) testedCrates.add(pkg);
    return;
  }
  if (hasAllTargets && !hasSingleTargetOrIgnored && !hasPositionalArg) {
    for (const pkg of packages) clippyCrates.add(pkg);
  }
}

/**
 * Verify 2-way consistency between `flowy18_wip/Cargo.toml` [workspace].members
 * and full-coverage CI jobs (`windows-core-agent`, `windows-ui-foundation`, and
 * `windows-ui-app`) in `.github/workflows/flowy18-ui.yml`.
 */
export function inspectCrateLedger(cargoTomlText, workflowYmlText, ciExemptions = CI_CRATE_EXEMPTIONS) {
  const issues = [];
  const workspaceCrates = parseWorkspaceCrateMembers(cargoTomlText);
  if (workspaceCrates.size === 0) return ["Cargo.toml: failed to parse any crates/* members under [workspace]"];

  const { scripts, foundJobs, activeJobs, duplicateJobs } = extractJobRunScripts(workflowYmlText, CI_FULL_COVERAGE_JOBS);
  for (const job of [...CI_FULL_COVERAGE_JOBS].sort()) {
    if (duplicateJobs.has(job)) {
      issues.push(`.github/workflows/flowy18-ui.yml: duplicate full-coverage job '${job}'`);
    } else if (!foundJobs.has(job)) {
      issues.push(`.github/workflows/flowy18-ui.yml: required full-coverage job '${job}' is missing`);
    } else if (!activeJobs.has(job)) {
      issues.push(`.github/workflows/flowy18-ui.yml: required full-coverage job '${job}' has a disallowed job-level 'if' condition`);
    }
  }

  const testedCrates = new Set(), clippyCrates = new Set();
  for (const script of scripts) {
    for (const cmd of lexShellCommands(script)) recordCargoCoverage(cmd, testedCrates, clippyCrates);
  }

  for (const name of [...new Set([...testedCrates, ...clippyCrates])].sort()) {
    if (!workspaceCrates.has(name)) {
      issues.push(`.github/workflows/flowy18-ui.yml: ghost crate '${name}' in full-coverage CI jobs is not listed in Cargo.toml [workspace].members`);
    }
  }
  for (const exempt of [...ciExemptions].sort()) {
    if (!workspaceCrates.has(exempt)) {
      issues.push(`CI_CRATE_EXEMPTIONS: '${exempt}' does not exist in Cargo.toml [workspace].members — remove it from scripts/check-docs-and-scroll.mjs`);
    } else if (testedCrates.has(exempt) && clippyCrates.has(exempt)) {
      issues.push(`CI_CRATE_EXEMPTIONS: stale exemption '${exempt}' is now covered by both full cargo test and --all-targets cargo clippy in .github/workflows/flowy18-ui.yml — remove it from scripts/check-docs-and-scroll.mjs`);
    }
  }
  for (const name of [...workspaceCrates].sort()) {
    if (ciExemptions.has(name)) continue;
    if (!testedCrates.has(name)) issues.push(`.github/workflows/flowy18-ui.yml: workspace crate '${name}' is missing full cargo test coverage in windows-core-agent / windows-ui-foundation / windows-ui-app`);
    if (!clippyCrates.has(name)) issues.push(`.github/workflows/flowy18-ui.yml: workspace crate '${name}' is missing --all-targets cargo clippy coverage in windows-core-agent / windows-ui-foundation / windows-ui-app`);
  }
  return issues;
}

function collectFiles(directory, extension) {
  if (!existsSync(directory)) return [];
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    if (entry.name === "node_modules" || entry.name === "target" || entry.name === "build.noindex") return [];
    const full = join(directory, entry.name);
    return entry.isDirectory() ? collectFiles(full, extension) : entry.name.endsWith(extension) ? [full] : [];
  });
}

export function inspectDagPartitions(
  cargoTomlText,
  windowsPartitioned = allPartitionedCrates(),
  linuxPartitioned = allLinuxPartitionedCrates(),
) {
  const issues = [];
  const workspaceCrates = parseWorkspaceCrateMembers(cargoTomlText);
  if (workspaceCrates.size === 0) return ["Cargo.toml: failed to parse any crates/* members under [workspace]"];
  for (const [label, partitionedCrates] of [["Windows", windowsPartitioned], ["Linux", linuxPartitioned]]) {
    for (const name of [...workspaceCrates].sort()) {
      if (!partitionedCrates.has(name)) {
        issues.push(`scripts/ci-dag-plan.mjs: workspace crate '${name}' is missing from ${label} JOB_PARTITIONS`);
      }
    }
    for (const name of [...partitionedCrates].sort()) {
      if (!workspaceCrates.has(name)) {
        issues.push(`scripts/ci-dag-plan.mjs: ghost crate '${name}' in ${label} JOB_PARTITIONS is not in Cargo.toml [workspace].members`);
      }
    }
  }
  return issues;
}

const TEST_ATTR_RE = /^#\s*\[\s*(?:::\s*)?(?:[A-Za-z_]\w*\s*::\s*)*test(?:\s*\(|\s*\])/;

/**
 * Collect `#[test]` / `#[tokio::test]` / `#[gpui::test]` attributed functions,
 * propagating file/module-level Windows `#[cfg(...)]` (outer and inner) and exact
 * ordered enclosing inline module chains per test function.
 */
function collectTestAttributedFns(maskedCode, rawSource, { isWindowsOnlyFile = false, baseMods = [] } = {}) {
  const tests = [];
  const attrRanges = [];
  for (const m of maskedCode.matchAll(/#\s*\[/g)) {
    const bracketStart = m.index + m[0].length - 1;
    const bracketEnd = closing(maskedCode, bracketStart);
    const attrMasked = maskedCode.slice(m.index, bracketEnd + 1);
    const attrRaw = rawSource.slice(m.index, bracketEnd + 1);
    attrRanges.push({
      start: m.index,
      end: bracketEnd + 1,
      isTest: TEST_ATTR_RE.test(attrMasked),
      isWindowsCfg: isWindowsOnlyCfgAttr(attrRaw),
    });
  }
  const attrByEnd = new Map(attrRanges.map((a) => [a.end, a]));

  const readStackedAttrs = (itemStart) => {
    let cursor = itemStart;
    let hasTestAttr = false;
    let hasWindowsCfg = false;
    while (cursor > 0) {
      while (cursor > 0 && /\s/.test(maskedCode[cursor - 1])) cursor--;
      const attr = attrByEnd.get(cursor);
      if (!attr) break;
      if (attr.isTest) hasTestAttr = true;
      if (attr.isWindowsCfg) hasWindowsCfg = true;
      cursor = attr.start;
    }
    return { hasTestAttr, hasWindowsCfg };
  };

  const inlineModBlocks = [];
  const modBlockRe = /\b(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*\{/g;
  for (const m of maskedCode.matchAll(modBlockRe)) {
    const openBrace = m.index + m[0].length - 1;
    const closeBrace = closing(maskedCode, openBrace);
    const attrs = readStackedAttrs(m.index);
    inlineModBlocks.push({
      start: openBrace,
      end: closeBrace,
      name: m[1],
      isWindowsCfg: attrs.hasWindowsCfg,
    });
  }

  let fileHasInnerWindowsCfg = false;
  if (/#\s*!\s*\[/.test(maskedCode)) {
    const innerWinAttrs = [];
    for (const m of maskedCode.matchAll(/#\s*!\s*\[/g)) {
      const bracketStart = m.index + m[0].length - 1;
      const bracketEnd = closing(maskedCode, bracketStart);
      const outerForm = rawSource.slice(m.index, bracketEnd + 1).replace(/^#\s*!/, "#");
      if (isWindowsOnlyCfgAttr(outerForm)) innerWinAttrs.push(m.index);
    }
    if (innerWinAttrs.length > 0) {
      const inlineModByOpen = new Map(inlineModBlocks.map((b) => [b.start, b]));
      const braceStack = [];
      let attrIdx = 0;
      for (let i = 0; i < maskedCode.length && attrIdx < innerWinAttrs.length; i++) {
        while (attrIdx < innerWinAttrs.length && innerWinAttrs[attrIdx] === i) {
          attrIdx++;
          if (braceStack.length === 0) {
            fileHasInnerWindowsCfg = true;
          } else {
            const enclosingMod = inlineModByOpen.get(braceStack.at(-1));
            if (enclosingMod) enclosingMod.isWindowsCfg = true;
          }
        }
        const ch = maskedCode[i];
        if (ch === "{") braceStack.push(i);
        else if (ch === "}" && braceStack.length > 0) braceStack.pop();
      }
    }
  }

  const fnRe = /\b(?:(?:pub(?:\s*\([^)]*\))?)\s+)?(?:(?:async|unsafe|const)\s+)*fn\s+([A-Za-z_]\w*)\s*[<(]/g;
  for (const m of maskedCode.matchAll(fnRe)) {
    const attrs = readStackedAttrs(m.index);
    if (!attrs.hasTestAttr) continue;
    const fnName = m[1];
    const enclosing = inlineModBlocks.filter((b) => b.start < m.index && m.index < b.end);
    const mods = [...baseMods, ...enclosing.map((b) => b.name)];
    const fullPath = mods.length > 0 ? `${mods.join("::")}::${fnName}` : fnName;
    const isWindowsOnly =
      isWindowsOnlyFile || fileHasInnerWindowsCfg || attrs.hasWindowsCfg || enclosing.some((b) => b.isWindowsCfg);
    tests.push({ name: fnName, mods, fullPath, isWindowsOnly });
  }
  return { tests, fileHasInnerWindowsCfg };
}

/**
 * Extract real test-attributed functions with exact ordered module paths from one
 * Rust source file (excluding production helpers and non-test functions).
 */
export function extractTestSymbolsFromSource(
  source,
  { isWindowsOnlyFile = false, baseMods = [] } = {},
) {
  const masked = codeOnly(source);
  const { tests } = collectTestAttributedFns(masked, source, { isWindowsOnlyFile, baseMods });
  return {
    tests,
    fnNames: new Set(tests.map((t) => t.name)),
    windowsTests: tests.filter((t) => t.isWindowsOnly),
  };
}

function parseManifestTargets(manifestText) {
  const targets = [];
  let current = null;
  const flush = () => {
    if (current) targets.push(current);
    current = null;
  };
  for (const rawLine of manifestText.split(/\r?\n/)) {
    const line = stripTomlComment(rawLine).trim();
    if (!line) continue;
    const arrSec = line.match(/^\[\[\s*([^\]]+)\s*\]\]$/);
    if (arrSec) {
      flush();
      const kind = arrSec[1].trim();
      if (kind === "bin" || kind === "test") current = { kind, name: null, path: null };
      continue;
    }
    const tblSec = line.match(/^\[\s*([^\]]+)\s*\]$/);
    if (tblSec) {
      flush();
      if (tblSec[1].trim() === "lib") current = { kind: "lib", name: null, path: null };
      continue;
    }
    if (!current) continue;
    const kv = line.match(/^(name|path)\s*=\s*(?:"((?:\\.|[^"\\])*)"|'([^']*)')$/);
    if (!kv) continue;
    const value = kv[2] !== undefined ? kv[2].replace(/\\(.)/g, "$1") : kv[3];
    current[kv[1]] = value;
  }
  flush();
  return targets;
}

/**
 * Walk a crate's real Cargo entry roots (`src/lib.rs`, `src/main.rs`, `src/bin/<name>.rs`,
 * `tests/<name>.rs`, `tests/<name>/main.rs`, and explicit `Cargo.toml` targets) following
 * `parseModDecls` to build an ordered full-path index of real test functions.
 */
export function buildCrateTestIndexFromSources(crateName, sourceEntries, { manifestText = "" } = {}) {
  const byPath = new Map();
  for (const entry of sourceEntries) {
    byPath.set(entry.relPath.replaceAll("\\", "/"), entry.source);
  }

  const binaries = new Set();
  const roots = [];
  const seenRoots = new Set();
  const manifestClaimed = new Set();
  let hasExplicitLib = false;
  const addRoot = (relPath, binary, rootKind, { fromManifest = false } = {}) => {
    const normalized = relPath.replaceAll("\\", "/");
    if (!byPath.has(normalized)) return false;
    const claimKey = `${rootKind}\0${normalized}`;
    if (!fromManifest && manifestClaimed.has(claimKey)) return false;
    if (fromManifest) manifestClaimed.add(claimKey);
    binaries.add(binary);
    const key = `${rootKind}\0${binary}\0${normalized}`;
    if (seenRoots.has(key)) return true;
    seenRoots.add(key);
    roots.push({ relPath: normalized, binary, rootKind });
    return true;
  };

  if (manifestText) {
    for (const target of parseManifestTargets(manifestText)) {
      if (target.kind === "lib") {
        hasExplicitLib = true;
        const targetRel = target.path ? posix.normalize(`${crateName}/${target.path}`) : `${crateName}/src/lib.rs`;
        addRoot(targetRel, target.name ?? crateName, "lib", { fromManifest: true });
      } else {
        if (target.name) binaries.add(target.name);
        if (target.path) {
          const targetRel = posix.normalize(`${crateName}/${target.path}`);
          addRoot(targetRel, target.name ?? basename(targetRel, ".rs"), target.kind, { fromManifest: true });
        } else if (target.name) {
          const baseDir = target.kind === "bin" ? `${crateName}/src/bin` : `${crateName}/tests`;
          const added =
            addRoot(`${baseDir}/${target.name}.rs`, target.name, target.kind, { fromManifest: true }) ||
            addRoot(`${baseDir}/${target.name}/main.rs`, target.name, target.kind, { fromManifest: true });
          if (!added && target.kind === "bin" && target.name === crateName) {
            addRoot(`${crateName}/src/main.rs`, target.name, "bin", { fromManifest: true });
          }
        }
      }
    }
  }

  if (!hasExplicitLib) addRoot(`${crateName}/src/lib.rs`, crateName, "lib");
  addRoot(`${crateName}/src/main.rs`, crateName, "bin");
  const srcBinPrefix = `${crateName}/src/bin/`;
  const testsPrefix = `${crateName}/tests/`;
  for (const relPath of [...byPath.keys()].sort()) {
    for (const [prefix, rootKind] of [[srcBinPrefix, "bin"], [testsPrefix, "test"]]) {
      if (!relPath.startsWith(prefix)) continue;
      const tail = relPath.slice(prefix.length);
      if (!tail.includes("/") && tail.endsWith(".rs")) {
        addRoot(relPath, tail.slice(0, -3), rootKind);
      } else if (tail.endsWith("/main.rs") && tail.indexOf("/") === tail.length - "/main.rs".length) {
        addRoot(relPath, tail.slice(0, -"/main.rs".length), rootKind);
      }
    }
  }

  const testsByKey = new Map();
  const visited = new Set();
  const maskedCache = new Map();
  const declsCache = new Map();
  const getMasked = (relPath, source) => {
    let masked = maskedCache.get(relPath);
    if (masked === undefined) {
      masked = codeOnly(source);
      maskedCache.set(relPath, masked);
    }
    return masked;
  };
  const getDecls = (relPath, source, isCrateRoot, viaExplicitPath, masked) => {
    const key = `${relPath}\0${isCrateRoot ? 1 : 0}\0${viaExplicitPath ? 1 : 0}`;
    let decls = declsCache.get(key);
    if (!decls) {
      decls = parseModDecls(relPath, source, { isCrateRoot, viaExplicitPath, masked });
      declsCache.set(key, decls);
    }
    return decls;
  };

  const queue = roots.map((r) => ({
    rootKind: r.rootKind,
    binary: r.binary,
    relPath: r.relPath,
    baseMods: [],
    isWindowsOnly: false,
    isCrateRoot: true,
    viaExplicitPath: false,
    ancestors: new Set([r.relPath]),
  }));

  while (queue.length > 0) {
    const node = queue.shift();
    const visitKey = `${node.rootKind}\0${node.binary}\0${node.relPath}\0${node.baseMods.join("::")}\0${node.isWindowsOnly ? 1 : 0}\0${node.isCrateRoot ? 1 : 0}\0${node.viaExplicitPath ? 1 : 0}`;
    if (visited.has(visitKey)) continue;
    visited.add(visitKey);

    const source = byPath.get(node.relPath);
    if (source === undefined) continue;
    const masked = getMasked(node.relPath, source);
    const { tests, fileHasInnerWindowsCfg } = collectTestAttributedFns(masked, source, {
      isWindowsOnlyFile: node.isWindowsOnly,
      baseMods: node.baseMods,
    });
    for (const t of tests) {
      const testKey = `${node.rootKind}\0${node.binary}\0${t.fullPath}`;
      const existing = testsByKey.get(testKey);
      if (existing) {
        existing.isWindowsOnly = existing.isWindowsOnly || t.isWindowsOnly;
      } else {
        testsByKey.set(testKey, {
          crate: crateName,
          binary: node.binary,
          fullPath: t.fullPath,
          isWindowsOnly: t.isWindowsOnly,
        });
      }
    }

    const effectiveWinOnly = node.isWindowsOnly || fileHasInnerWindowsCfg;
    for (const decl of getDecls(node.relPath, source, node.isCrateRoot, node.viaExplicitPath, masked)) {
      const target = decl.targets.find((candidate) => byPath.has(candidate));
      if (!target || node.ancestors.has(target)) continue;
      const nextAncestors = new Set(node.ancestors);
      nextAncestors.add(target);
      queue.push({
        rootKind: node.rootKind,
        binary: node.binary,
        relPath: target,
        baseMods: [...node.baseMods, ...decl.enclosingMods, decl.modName],
        isWindowsOnly: effectiveWinOnly || decl.isCfgWindows,
        isCrateRoot: false,
        viaExplicitPath: decl.hasExplicitPath,
        ancestors: nextAncestors,
      });
    }
  }

  return { tests: [...testsByKey.values()], binaries };
}

function buildCrateTestSymbolIndex(cratesRoot, crateName) {
  const crateDir = join(cratesRoot, crateName);
  const manifestPath = join(crateDir, "Cargo.toml");
  const manifestText = existsSync(manifestPath) ? readFileSync(manifestPath, "utf8") : "";
  const files = [...rustFiles(join(crateDir, "src")), ...rustFiles(join(crateDir, "tests"))];
  const sourceEntries = files.map((file) => ({
    relPath: relative(cratesRoot, file).replaceAll("\\", "/"),
    source: readFileSync(file, "utf8"),
  }));
  return buildCrateTestIndexFromSources(crateName, sourceEntries, { manifestText });
}

/** Parse balanced `package(...)`, `binary(...)`, and `test(...)` tokens (handling `/.../` regexes containing `)`). */
function extractFilterTokens(expr) {
  const tokens = [];
  const headRe = /\b(package|binary|test)\s*\(/g;
  for (const m of expr.matchAll(headRe)) {
    const kind = m[1];
    const open = m.index + m[0].length - 1;
    let depth = 1;
    let inRegex = false;
    let close = -1;
    for (let i = open + 1; i < expr.length; i++) {
      const ch = expr[i];
      if (inRegex) {
        if (ch === "\\") { i++; continue; }
        if (ch === "/") inRegex = false;
        continue;
      }
      if (ch === "/" && expr.slice(open + 1, i).trim() === "") { inRegex = true; continue; }
      if (ch === "(") depth++;
      else if (ch === ")") {
        depth--;
        if (depth === 0) { close = i; break; }
      }
    }
    if (close < 0) {
      tokens.push({ kind, val: expr.slice(open + 1).trim(), malformed: true });
      continue;
    }
    tokens.push({ kind, val: expr.slice(open + 1, close).trim(), malformed: false });
  }
  return tokens;
}

function compileTestFilterRegex(pattern) {
  if (!(pattern.startsWith("/") && pattern.endsWith("/") && pattern.length > 2)) return null;
  try {
    return new RegExp(pattern.slice(1, -1));
  } catch {
    return undefined;
  }
}

function testFilterMatchesPath(pattern, fullPath, { allowRegex = true } = {}) {
  if (!pattern) return false;
  if (allowRegex && pattern.startsWith("/") && pattern.endsWith("/") && pattern.length > 2) {
    const re = compileTestFilterRegex(pattern);
    return Boolean(re && re.test(fullPath));
  }
  return fullPath.includes(pattern);
}

function testFilterMatchesIndex(pattern, index, { allowRegex = true } = {}) {
  if (!index || !pattern) return false;
  if (allowRegex && pattern.startsWith("/") && pattern.endsWith("/") && pattern.length > 2) {
    const re = compileTestFilterRegex(pattern);
    if (!re) return false;
    return index.tests.some((t) => re.test(t.fullPath));
  }
  return index.tests.some((t) => t.fullPath.includes(pattern));
}

const EXPECTED_FILTERED_CARGO_TEST_CRATES = ["flowy-studio", "flowy-app"];

/**
 * Verify `.config/nextest.toml` binary/test selectors and `.github/workflows/flowy18-ui.yml`
 * Windows PR test filters (`$winAgentFilter`, `flowy-studio`, `flowy-app`) still resolve to
 * real ordered test paths/binaries in workspace crates (fail-closed on missing/reformatted rules
 * and reverse-checked against all `#[cfg(windows)]` tests across `flowy-agent`, `flowy-studio`,
 * and `flowy-app`).
 */
export function inspectTestFiltersForSources({ nextestTomlText, workflowYmlText, crateIndex }) {
  const issues = [];

  // 1. Parse `.config/nextest.toml` override `filter = '...'` or `filter = "..."` expressions
  const nextestFilters = [];
  for (const rawLine of nextestTomlText.split(/\r?\n/)) {
    const stripped = stripTomlComment(rawLine).trim();
    const m = stripped.match(/^filter\s*=\s*(?:'([^']+)'|"((?:\\.|[^"\\])+)")$/);
    if (!m) continue;
    const expr = m[1] ?? m[2].replace(/\\(.)/g, "$1");
    nextestFilters.push(expr);
  }
  if (nextestFilters.length === 0) {
    issues.push(".config/nextest.toml: failed to parse any override filter rules");
  }
  for (const expr of nextestFilters) {
    const tokens = extractFilterTokens(expr);
    let currentPkg = null;
    for (const { kind, val, malformed } of tokens) {
      if (malformed) {
        issues.push(`.config/nextest.toml: malformed or unclosed ${kind}(...) token: '${val}'`);
        continue;
      }
      if (kind === "package") {
        currentPkg = val;
        if (!crateIndex.has(currentPkg)) {
          issues.push(`.config/nextest.toml: filter references unknown crate '${currentPkg}'`);
        }
        continue;
      }
      if (!currentPkg) {
        issues.push(`.config/nextest.toml: ${kind}(${val}) appears without a preceding package(...) scope`);
        continue;
      }
      const idx = crateIndex.get(currentPkg);
      if (kind === "binary") {
        if (!idx?.binaries.has(val)) {
          issues.push(`.config/nextest.toml: binary(${val}) does not exist in crate '${currentPkg}'`);
        }
      } else if (kind === "test") {
        if (!testFilterMatchesIndex(val, idx, { allowRegex: true })) {
          issues.push(`.config/nextest.toml: test(${val}) matches no test or module in crate '${currentPkg}'`);
        }
      }
    }
  }

  // 2. Parse `.github/workflows/flowy18-ui.yml` `$winAgentFilter = @(...)`
  const winAgentMatch = workflowYmlText.match(/\$winAgentFilter\s*=\s*@\(([\s\S]*?)\)\s*-join/);
  if (!winAgentMatch) {
    issues.push(".github/workflows/flowy18-ui.yml: missing $winAgentFilter block");
  } else {
    const idx = crateIndex.get("flowy-agent");
    const winAgentTokens = extractFilterTokens(winAgentMatch[1]).filter(
      (t) => t.kind === "test" || t.kind === "binary",
    );
    if (winAgentTokens.length === 0) {
      issues.push(".github/workflows/flowy18-ui.yml: $winAgentFilter parsed 0 test(...) entries");
    }
    for (const { kind, val, malformed } of winAgentTokens) {
      if (malformed) {
        issues.push(`.github/workflows/flowy18-ui.yml: $winAgentFilter has malformed or unclosed '${kind}(...)' token: '${val}'`);
        continue;
      }
      if (kind === "binary") {
        if (!idx?.binaries.has(val)) {
          issues.push(`.github/workflows/flowy18-ui.yml: $winAgentFilter 'binary(${val})' does not exist in flowy-agent`);
        }
      } else if (!testFilterMatchesIndex(val, idx, { allowRegex: true })) {
        issues.push(`.github/workflows/flowy18-ui.yml: $winAgentFilter 'test(${val})' matches no test or module in flowy-agent`);
      }
    }
    for (const winTest of (idx?.tests ?? []).filter((t) => t.isWindowsOnly)) {
      const covered = winAgentTokens.some((tok) =>
        !tok.malformed &&
        (tok.kind === "binary"
          ? winTest.binary === tok.val
          : testFilterMatchesPath(tok.val, winTest.fullPath, { allowRegex: true })),
      );
      if (!covered) {
        issues.push(
          `.github/workflows/flowy18-ui.yml: $winAgentFilter omits #[cfg(windows)] test '${winTest.fullPath}' in flowy-agent`,
        );
      }
    }
  }

  // 3. Parse `Invoke-FilteredCargoTest '<crate>' @(...)` blocks (fail-closed + Windows reverse check)
  const filteredCratePatterns = new Map();
  for (const call of workflowYmlText.matchAll(/Invoke-FilteredCargoTest\s+'(flowy-[a-z0-9-]+)'\s*@\(([\s\S]*?)\)/g)) {
    const crateName = call[1];
    const idx = crateIndex.get(crateName);
    const items = [...call[2].matchAll(/'([^']+)'/g)].map((item) => item[1].trim()).filter(Boolean);
    const existing = filteredCratePatterns.get(crateName) ?? [];
    existing.push(...items);
    filteredCratePatterns.set(crateName, existing);
    for (const pattern of items) {
      if (!testFilterMatchesIndex(pattern, idx, { allowRegex: false })) {
        issues.push(`.github/workflows/flowy18-ui.yml: Invoke-FilteredCargoTest '${crateName}' filter '${pattern}' matches no test or module`);
      }
    }
  }
  for (const expectedCrate of EXPECTED_FILTERED_CARGO_TEST_CRATES) {
    if ((filteredCratePatterns.get(expectedCrate)?.length ?? 0) === 0) {
      issues.push(`.github/workflows/flowy18-ui.yml: missing or empty Invoke-FilteredCargoTest block for '${expectedCrate}'`);
    }
  }
  for (const [crateName, patterns] of filteredCratePatterns) {
    if (patterns.length === 0) continue;
    const idx = crateIndex.get(crateName);
    for (const winTest of (idx?.tests ?? []).filter((t) => t.isWindowsOnly)) {
      const covered = patterns.some((pattern) =>
        testFilterMatchesPath(pattern, winTest.fullPath, { allowRegex: false }),
      );
      if (!covered) {
        issues.push(
          `.github/workflows/flowy18-ui.yml: Invoke-FilteredCargoTest '${crateName}' omits #[cfg(windows)] test '${winTest.fullPath}' in ${crateName}`,
        );
      }
    }
  }

  return issues;
}

export function inspectTestFilterDrift(root = defaultRoot) {
  const nextestPath = join(root, ".config", "nextest.toml");
  const workflowPath = resolve(root, "..", ".github", "workflows", "flowy18-ui.yml");
  const missing = [];
  if (!existsSync(nextestPath)) missing.push(".config/nextest.toml: required nextest config file is missing");
  if (!existsSync(workflowPath)) missing.push(".github/workflows/flowy18-ui.yml: required workflow file is missing");
  if (missing.length > 0) return missing;

  const nextestTomlText = readFileSync(nextestPath, "utf8");
  const workflowYmlText = readFileSync(workflowPath, "utf8");
  const cratesRoot = join(root, "crates");
  const crateNames = new Set(["flowy-agent", "flowy-automation", "flowy-studio", "flowy-app"]);
  for (const m of nextestTomlText.matchAll(/package\(([a-z0-9-]+)\)/g)) crateNames.add(m[1]);
  for (const m of workflowYmlText.matchAll(/Invoke-FilteredCargoTest\s+'(flowy-[a-z0-9-]+)'/g)) crateNames.add(m[1]);
  const crateIndex = new Map();
  for (const crateName of crateNames) {
    if (existsSync(join(cratesRoot, crateName))) {
      crateIndex.set(crateName, buildCrateTestSymbolIndex(cratesRoot, crateName));
    }
  }
  return inspectTestFiltersForSources({ nextestTomlText, workflowYmlText, crateIndex });
}

export function runChecks(root = defaultRoot) {
  const issues = [];
  if (!existsSync(join(root, "AGENTS.md"))) {
    issues.push("AGENTS.md: required living doc is missing");
  }
  const mdFiles = [
    ...["AGENTS.md", "README.md", "DESIGN.md", "PRODUCT.md", "BLOCKED.md", "PROGRESS.md"]
      .map((name) => join(root, name))
      .filter((p) => existsSync(p)),
    ...collectFiles(join(root, "docs"), ".md"),
  ];
  const scannedRelDocs = new Set();
  for (const file of mdFiles) {
    const rel = relative(root, file).replaceAll("\\", "/");
    scannedRelDocs.add(rel);
    issues.push(...inspectMarkdownContent(rel, readFileSync(file), dirname(file), existsSync, root));
  }
  for (const allowRel of legacyDocLinkAllowlist.keys()) {
    if (!scannedRelDocs.has(allowRel)) {
      issues.push(`${allowRel}: stale entry in legacyDocLinkAllowlist (file no longer exists) — remove it from scripts/check-docs-and-scroll.mjs`);
    }
  }

  const localeDir = join(root, "crates", "flowy-i18n", "locales");
  if (existsSync(localeDir)) {
    for (const name of readdirSync(localeDir).filter((n) => n.endsWith(".json")).sort()) {
      const rel = `flowy-i18n/locales/${name}`;
      try {
        issues.push(...inspectLocaleNaming(rel, JSON.parse(readFileSync(join(localeDir, name), "utf8"))));
      } catch (err) {
        issues.push(`${rel}: invalid JSON (${err.message})`);
      }
    }
  }

  const ledgerFiles = [
    ["Cargo.toml", join(root, "Cargo.toml")],
    [".github/workflows/flowy18-ui.yml", resolve(root, "..", ".github", "workflows", "flowy18-ui.yml")],
  ];
  const missingLedger = ledgerFiles.filter(([, p]) => !existsSync(p));
  if (missingLedger.length) {
    for (const [label] of missingLedger) issues.push(`${label}: required crate-ledger file is missing`);
  } else {
    const [cargoText, workflowText] = ledgerFiles.map(([, p]) => readFileSync(p, "utf8"));
    issues.push(...inspectCrateLedger(cargoText, workflowText));
    issues.push(...inspectDagPartitions(cargoText));
  }
  issues.push(...inspectTestFilterDrift(root));
  return issues;
}

export function selfTest() {
  let count = 0;
  const check = (fn) => { fn(); count++; };

  const memExists = (p) => p.endsWith("ok.md");
  const memLines = () => 100;
  check(() => assert.deepEqual(inspectMarkdownContent("docs/a.md", Buffer.from("# Title\n[link](./ok.md)\n", "utf8"), "/repo/docs", memExists, "/repo", memLines), []));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from([0xef, 0xbb, 0xbf, 0x23]), "/repo/docs", memExists, "/repo", memLines).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("line1\r\nline2\n", "utf8"), "/repo/docs", memExists, "/repo", memLines).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("```rs\nfn a() {}\n", "utf8"), "/repo/docs", memExists, "/repo", memLines).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("[bad](./missing.md)\n", "utf8"), "/repo/docs", memExists, "/repo", memLines).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("[abs](D:/foo/bar.md)\n", "utf8"), "/repo/docs", memExists, "/repo", memLines).length, 1));
  check(() => assert.deepEqual(inspectMarkdownContent("docs/a.md", Buffer.from("```\n[skip](./missing.md)\n```\n`[inline](./missing.md)`\n", "utf8"), "/repo/docs", memExists, "/repo", memLines), []));
  // Bidirectional stale legacyDocLinkAllowlist detection
  check(() =>
    assert.match(
      inspectMarkdownContent("docs/plans/conversation-artifact-library.zh.md", Buffer.from("[ok](./ok.md)\n", "utf8"), "/repo/docs/plans", memExists, "/repo", memLines)[0] ?? "",
      /stale entry in legacyDocLinkAllowlist/,
    ),
  );

  const memRepoExists = (p) => p.replaceAll("\\", "/").endsWith("crates/flowy-ui/src/ok.rs");
  const mdCheck = (docRel, body, docDir = dirname(resolve("/repo", docRel)), lineCountFn = () => 100) =>
    inspectMarkdownContent(docRel, Buffer.from(body, "utf8"), docDir, memRepoExists, "/repo", lineCountFn);

  // Living-doc `#L<n>` / `#L<n>-L<m>` out-of-range line anchor validation
  check(() => assert.deepEqual(mdCheck("DESIGN.md", "[ok](crates/flowy-ui/src/ok.rs#L1-L100)\n"), []));
  check(() => assert.match(mdCheck("DESIGN.md", "[bad](crates/flowy-ui/src/ok.rs#L101)\n")[0] ?? "", /out-of-range line anchor.*target has 100 lines/));
  check(() => assert.match(mdCheck("BLOCKED.md", "[bad](crates/flowy-ui/src/ok.rs#L50-L150)\n")[0] ?? "", /out-of-range line anchor/));
  check(() => assert.match(mdCheck("docs/plans/windows-build-rebase-pitfalls.md", "[bad](../../crates/flowy-ui/src/ok.rs#L999)\n")[0] ?? "", /out-of-range line anchor/));
  check(() => assert.match(mdCheck("docs/architecture/router-work-and-tool-extension.md", "See `crates/flowy-ui/src/ok.rs#L200`.\n")[0] ?? "", /out-of-range line anchor/));
  check(() => assert.match(mdCheck("DESIGN.md", "[reversed](crates/flowy-ui/src/ok.rs#L50-L10)\n")[0] ?? "", /out-of-range line anchor/));
  check(() => assert.deepEqual(mdCheck("docs/plans/historical.md", "[old](../../crates/flowy-ui/src/ok.rs#L9999)\n"), []));

  check(() => assert.deepEqual(mdCheck("DESIGN.md", "See `crates/flowy-ui/src/ok.rs`, `flowy-ui/src/ok.rs:42`, and `flowy-ui/src/ok.rs::widget`.\n```\n`crates/flowy-ui/src/missing.rs`\n```\n"), []));
  for (const snippet of [
    "Stale ref `crates/flowy-ui/src/deleted.rs`.\n",
    "Numeric crate `crates/flowy-i18n/src/deleted.rs`.\n",
    "Traversal `crates/flowy-ui/src/../../flowy-ui/src/ok.rs`.\n",
    "Stale label [`crates/flowy-ui/src/deleted.rs`](crates/flowy-ui/src/ok.rs).\n",
    "Broken link+label [`crates/flowy-ui/src/deleted.rs`](crates/flowy-ui/src/deleted.rs).\n",
  ]) {
    check(() => assert.equal(mdCheck("DESIGN.md", snippet).length, 1));
  }
  for (const docRel of ["AGENTS.md", "docs/conventions.md", "docs/gpui-pre-and-kit.md"]) {
    check(() => assert.equal(mdCheck(docRel, "Stale ref `crates/flowy-ui/src/deleted.rs`.\n").length, 1));
  }
  check(() => assert.deepEqual(mdCheck("docs/plans/historical.md", "Historical mention `crates/flowy-ui/src/deleted.rs`.\n"), []));

  // Mermaid explicit crate-relative Rust path checks (living docs only)
  const archDoc = "docs/architecture/router-work-and-tool-extension.md";
  check(() => assert.deepEqual(mdCheck(archDoc, "```mermaid\nflowchart TD\n    A[\"flowy-ui/src/ok.rs:42 + `crates/flowy-ui/src/ok.rs::widget`\"]\n```\n"), []));
  check(() => assert.match(mdCheck(archDoc, "```mermaid\nflowchart TD\n    A[\"flowy-ui/src/deleted.rs\"]\n```\n")[0] ?? "", /broken mermaid Rust path.*flowy-ui\/src\/deleted\.rs/));
  check(() => assert.match(mdCheck(archDoc, "~~~mermaid\nflowchart TD\n    A[\"flowy-ui/src/deleted.rs\"]\n~~~\n")[0] ?? "", /broken mermaid Rust path.*flowy-ui\/src\/deleted\.rs/));
  check(() => assert.match(mdCheck(archDoc, "```mermaid\nflowchart TD\n    A[\"crates/flowy-ui/src/../../flowy-ui/src/ok.rs\"]\n```\n")[0] ?? "", /parent traversal '\.\.' is forbidden in mermaid Rust path/));
  check(() => assert.match(mdCheck(archDoc, "```mermaid\nflowchart TD\n    A[\"../../crates/flowy-ui/src/ok.rs\"]\n```\n")[0] ?? "", /parent traversal '\.\.' is forbidden in mermaid Rust path/));
  check(() => assert.deepEqual(mdCheck(archDoc, "```rust\n// crates/flowy-ui/src/deleted.rs\n```\n"), []));
  check(() => assert.deepEqual(mdCheck("docs/plans/historical.md", "```mermaid\nflowchart TD\n    A[\"flowy-ui/src/deleted.rs\"]\n```\n"), []));

  // AGENTS.md crate-table decoupling + preserved existence/link/anchor/encoding checks
  check(() => assert.deepEqual(mdCheck("AGENTS.md", "# Flowy\n\nSee [ok](crates/flowy-ui/src/ok.rs#L1-L10).\n"), [], "AGENTS.md without crate table passes"));
  check(() => assert.deepEqual(mdCheck("AGENTS.md", "- `flowy-ui`: primitives\n- `flowy-core`: fs gateway\n"), [], "AGENTS.md with reformatted bullet list passes"));
  check(() => assert.match(mdCheck("AGENTS.md", "[bad](crates/flowy-ui/src/ok.rs#L999)\n")[0] ?? "", /out-of-range line anchor/, "AGENTS.md #L line-anchor check stays intact"));
  check(() => assert.equal(mdCheck("AGENTS.md", "[broken](./missing.md)\n").length, 1, "AGENTS.md relative link check stays intact"));
  check(() => assert.equal(inspectMarkdownContent("AGENTS.md", Buffer.from([0xef, 0xbb, 0xbf, 0x23]), "/repo", memRepoExists, "/repo", memLines).length, 1, "AGENTS.md UTF-8 BOM check stays intact"));
  check(() => assert.equal(inspectMarkdownContent("AGENTS.md", Buffer.from("a\r\nb\n", "utf8"), "/repo", memRepoExists, "/repo", memLines).length, 1, "AGENTS.md CRLF check stays intact"));
  check(() => assert.ok(runChecks("/nonexistent-flowy18-root").includes("AGENTS.md: required living doc is missing"), "missing AGENTS.md fails closed"));

  // Crate ledger Cargo <-> CI 2-way consistency & anti-fake-green CI fixtures
  const sampleCargo = `[workspace]\nresolver = "3"\nmembers = [\n  "crates/flowy-core",\n  "crates/flowy-agent",\n  "crates/flowy-ui",\n  "crates/flowy-studio",\n  "crates/flowy-mcp",\n  # "crates/flowy-commented",\n]\n[workspace.dependencies]\nmembers = ["crates/flowy-ghost"]`;
  const sampleWorkflow = [
    "jobs:",
    "  linux-core-agent:",
    "    steps:",
    "      - run: cargo clippy -p flowy-agent --lib --locked -- -D warnings",
    "  linux-sandbox:",
    "    steps:",
    "      - run: cargo test -p flowy-core --locked --lib linux_bwrap_ -- --ignored --test-threads=1",
    "  windows-core-agent:",
    "    defaults:",
    "      run:",
    "        shell: pwsh",
    "    steps:",
    "      - name: Core and agent tests",
    "        run: |2-",
    "          # cargo test -p flowy-mcp --locked",
    "          cargo test \\",
    "            --package=flowy-core \\",
    "            --package flowy-agent \\",
    "            --locked -- --test-threads=1",
    "      - name: Core and agent clippy",
    "        run: |",
    "          # cargo clippy -p flowy-mcp --all-targets --locked -- -D warnings",
    "          cargo clippy -p flowy-core --package=flowy-agent --all-targets --locked -- -D warnings",
    "  windows-ui-foundation:",
    "    steps:",
    "      - name: UI folded scalar nextest and clippy",
    "        run: >",
    "          cargo nextest run",
    "          -p=flowy-ui --locked --test-threads=1",
    "",
    "          cargo clippy",
    "          -p flowy-ui --all-targets --locked -- -D warnings",
    "  windows-ui-app:",
    "    steps:",
    "      - name: Studio nextest and clippy",
    "        run: |",
    "          cargo nextest run -p flowy-studio --locked",
    "          cargo clippy -p flowy-studio --all-targets --locked -- -D warnings",
  ].join("\n");
  const ledger = (wf = sampleWorkflow, exempt = new Set(["flowy-mcp"])) =>
    inspectCrateLedger(sampleCargo, wf, exempt);

  check(() => assert.deepEqual(ledger(), [], "aligned ledger with |2-, folded >, \\ continuation, cargo nextest run, --package=/-p=, comments passes"));
  check(() => assert.match(inspectCrateLedger("[workspace]\nmembers = []\n", sampleWorkflow, new Set())[0] ?? "", /failed to parse any crates\/\* members/, "empty workspace member list must fail"));
  check(() => assert.match(inspectCrateLedger("[package]\nname = \"x\"\n", sampleWorkflow, new Set())[0] ?? "", /failed to parse any crates\/\* members/, "missing [workspace] must fail"));
  check(() => {
    const droppedJobIssues = ledger(sampleWorkflow.replace(/\n  windows-ui-app:[\s\S]*$/, ""));
    assert.ok(droppedJobIssues.some((m) => m.includes("required full-coverage job 'windows-ui-app' is missing")), "deleting a required CI job must report missing job");
    assert.ok(droppedJobIssues.some((m) => m.includes("'flowy-studio' is missing full cargo test")), "deleting a required CI job must also report uncovered crates");
  });
  check(() => {
    const movedAndDeletedJobWf = sampleWorkflow
      .replace("-p=flowy-ui --locked --test-threads=1", "-p=flowy-ui -p flowy-studio --locked --test-threads=1")
      .replace("-p flowy-ui --all-targets", "-p flowy-ui -p flowy-studio --all-targets")
      .replace(/\n  windows-ui-app:[\s\S]*$/, "");
    assert.match(ledger(movedAndDeletedJobWf)[0] ?? "", /required full-coverage job 'windows-ui-app' is missing/, "deleting a required CI job fails even if crates move to another job");
  });
  check(() => assert.match(ledger(sampleWorkflow.replace("-p flowy-studio --locked", "-p flowy-studio -p flowy-ghost --locked")).join("\n"), /ghost crate 'flowy-ghost' in full-coverage CI jobs/, "ghost crate in workflow cargo test must fail"));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p flowy-studio --all-targets", "-p flowy-studio -p flowy-ghost --all-targets")).join("\n"), /ghost crate 'flowy-ghost' in full-coverage CI jobs/, "ghost crate in workflow cargo clippy must fail"));
  check(() => assert.match(ledger(sampleWorkflow.replace("--package=flowy-core \\", "")).join("\n"), /'flowy-core' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("cargo test \\\n            --package=flowy-core \\\n            --package flowy-agent \\\n            --locked -- --test-threads=1", "cargo test -p flowy-core --locked --lib linux_bwrap_ -- --ignored --test-threads=1\n          cargo test -p flowy-agent --locked -- --test-threads=1")).join("\n"), /'flowy-core' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("--package=flowy-agent ", "")).join("\n"), /'flowy-agent' is missing --all-targets cargo clippy/));
  check(() => assert.match(ledger(sampleWorkflow.replace("--package=flowy-agent --all-targets", "--all-targets").replace("      - name: Core and agent clippy", "      - run: cargo clippy -p flowy-agent --lib --locked -- -D warnings\n      - name: Core and agent clippy")).join("\n"), /'flowy-agent' is missing --all-targets cargo clippy/));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p=flowy-ui --locked --test-threads=1", "-p flowy-ui --test smoke --locked && cargo test -p flowy-ui --locked -- only_one")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("cargo clippy -p flowy-core --package=flowy-agent --all-targets --locked -- -D warnings", "cargo clippy -p flowy-core --package=flowy-agent --all-targets --locked -- -D warnings || true")).join("\n"), /'flowy-core' is missing --all-targets cargo clippy/));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p=flowy-ui --locked --test-threads=1", "-p=flowy-ui --locked | tee out.log")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p=flowy-ui --locked --test-threads=1", "-p flowy-ui --locked -E 'test(foo)'")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p=flowy-ui --locked --test-threads=1", "-p flowy-ui --locked --filterset=default")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p=flowy-ui --locked --test-threads=1", "-p flowy-ui --locked --run-ignored all")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p=flowy-ui --locked --test-threads=1", "-p flowy-ui --locked --lib")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p=flowy-ui --locked --test-threads=1", "-p flowy-ui --locked smoke_filter")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("-p=flowy-ui --locked --test-threads=1", "-p flowy-ui --locked --list")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("cargo nextest run -p flowy-studio --locked", "cargo nextest run -p flowy-studio --locked || true")).join("\n"), /'flowy-studio' is missing full cargo test/));
  check(() => assert.match(ledger(sampleWorkflow.replace("      - name: UI folded scalar nextest and clippy\n        run: >\n          cargo nextest run\n          -p=flowy-ui --locked --test-threads=1\n\n          cargo clippy\n          -p flowy-ui --all-targets --locked -- -D warnings", "      - uses: actions/demo@v1\n        with:\n          run: cargo test -p flowy-ui --locked && cargo clippy -p flowy-ui --all-targets --locked\n      - name: Env decoy\n        env:\n          run: cargo test -p flowy-ui --locked && cargo clippy -p flowy-ui --all-targets --locked\n        run: echo ok")).join("\n"), /'flowy-ui' is missing full cargo test/));
  check(() => assert.equal(ledger(sampleWorkflow, new Set()).length, 2, "commented-out commands cannot satisfy coverage"));
  check(() => assert.match(ledger(sampleWorkflow, new Set(["flowy-mcp", "flowy-ui"]))[0] ?? "", /stale exemption 'flowy-ui'/));
  check(() => assert.match(ledger(sampleWorkflow, new Set(["flowy-mcp", "flowy-nonexistent"]))[0] ?? "", /'flowy-nonexistent' does not exist/));
  check(() => assert.equal(CI_CRATE_EXEMPTIONS.size, 0, "CI_CRATE_EXEMPTIONS must stay permanently empty"));

  // Full-matrix fail-closed allowlist checks: only unconditional or explicit full-matrix / job-gate expressions satisfy coverage
  check(() => assert.deepEqual(
    ledger(
      sampleWorkflow
        .replace("  windows-ui-app:\n", "  windows-ui-app:\n    if: ${{ !cancelled() && needs.dag-plan.outputs.run_windows_ui_app != 'false' }}\n")
        .replace("      - name: Studio nextest and clippy", "      - name: Studio nextest and clippy\n        if: ${{ needs.dag-plan.outputs.full_matrix != 'false' }}"),
    ),
    [],
    "allowlisted job gate + full_matrix != 'false' step satisfies full-matrix coverage",
  ));
  for (const badJobIf of [
    "",
    "\n      false",
    "false",
    "${{ !true }}",
    "${{ github.ref != 'refs/heads/main' }}",
    "${{ !cancelled() && needs.dag-plan.outputs.run_windows_core != 'false' }}",
    "${{ !cancelled() && needs.dag-plan.outputs.run_windows_ui_app != 'false' }}\n      && false",
    ">\n      false",
  ]) {
    check(() => {
      const joined = ledger(sampleWorkflow.replace("  windows-ui-app:\n", `  windows-ui-app:\n    if: ${badJobIf}\n`)).join("\n");
      assert.match(joined, /required full-coverage job 'windows-ui-app' has a disallowed job-level 'if' condition/, `job if (${JSON.stringify(badJobIf)}) must report disallowed job if`);
      assert.match(joined, /'flowy-studio' is missing full cargo test/, `job if (${JSON.stringify(badJobIf)}) must be rejected`);
    });
  }
  for (const postStepsIf of ["    if: false", "    if:\n      false", "    if:"]) {
    check(() => {
      const joined = ledger(`${sampleWorkflow}\n${postStepsIf}`).join("\n");
      assert.match(joined, /required full-coverage job 'windows-ui-app' has a disallowed job-level 'if' condition/, `post-steps (${JSON.stringify(postStepsIf)}) must be rejected`);
      assert.match(joined, /'flowy-studio' is missing full cargo test/, `post-steps (${JSON.stringify(postStepsIf)}) must not count coverage`);
    });
  }
  for (const badStepIf of [
    "",
    "\n          false",
    "${{ needs.dag-plan.outputs.full_matrix != 'false' }}\n          && false",
    "${{ needs.dag-plan.outputs.full_matrix == 'false' }}",
    "${{ needs.dag-plan.outputs.full_matrix != 'true' }}",
    "${{ 'false' == needs.dag-plan.outputs.full_matrix }}",
    "${{ github.ref != 'refs/heads/main' }}",
    "${{ github.event_name == 'pull_request' }}",
    "${{ !true }}",
    ">\n          false",
  ]) {
    check(() => assert.match(
      ledger(sampleWorkflow.replace("      - name: Studio nextest and clippy", `      - name: Studio nextest and clippy\n        if: ${badStepIf}`)).join("\n"),
      /'flowy-studio' is missing full cargo test/,
      `step if (${JSON.stringify(badStepIf)}) must be rejected`,
    ));
  }
  // Multiline plain-scalar `run:` continuation, duplicate full-coverage job, and bare `-` YAML step item guards
  check(() => assert.match(
    ledger(sampleWorkflow.replace(
      "      - name: Studio nextest and clippy\n        run: |\n          cargo nextest run -p flowy-studio --locked\n          cargo clippy -p flowy-studio --all-targets --locked -- -D warnings",
      "      - name: Studio nextest\n        run: cargo nextest run -p flowy-studio --locked\n          --lib\n      - name: Studio clippy\n        run: cargo clippy -p flowy-studio --all-targets --locked -- -D warnings",
    )).join("\n"),
    /'flowy-studio' is missing full cargo test/,
    "multiline plain-scalar run continuation with --lib must be rejected",
  ));
  check(() => assert.match(
    ledger(sampleWorkflow.replace(
      "      - name: Studio nextest and clippy\n        run: |\n          cargo nextest run -p flowy-studio --locked\n          cargo clippy -p flowy-studio --all-targets --locked -- -D warnings",
      "      - name: Studio nextest\n        run: cargo nextest run -p flowy-studio --locked\n          -p flowy-ghost\n      - name: Studio clippy\n        run: cargo clippy -p flowy-studio --all-targets --locked -- -D warnings",
    )).join("\n"),
    /ghost crate 'flowy-ghost' in full-coverage CI jobs/,
    "multiline plain-scalar run continuation with ghost crate must be caught",
  ));
  for (const dupTail of [
    "  windows-ui-app:\n    steps:\n      - run: echo noop",
    "  windows-ui-app:\n    if: false\n    steps:\n      - run: echo noop",
  ]) {
    check(() => {
      const joined = ledger(`${sampleWorkflow}\n${dupTail}`).join("\n");
      assert.match(joined, /duplicate full-coverage job 'windows-ui-app'/, "duplicate required job must be flagged");
      assert.match(joined, /'flowy-studio' is missing full cargo test/, "duplicate required job must drop earlier copy's scripts");
    });
  }
  check(() => {
    const bareDashWf = sampleWorkflow.replace(
      "      - name: Studio nextest and clippy\n        run: |\n          cargo nextest run -p flowy-studio --locked\n          cargo clippy -p flowy-studio --all-targets --locked -- -D warnings",
      [
        "      - name: Studio nextest",
        "        run: cargo nextest run -p flowy-studio --locked",
        "      -",
        "          if: false",
        "          run: cargo clippy -p flowy-studio --all-targets --locked -- -D warnings",
      ].join("\n"),
    );
    const issues = ledger(bareDashWf);
    assert.equal(issues.length, 1, "bare '-' step must flush previous step and enforce its own if: false");
    assert.match(issues[0] ?? "", /'flowy-studio' is missing --all-targets cargo clippy/);
  });
  check(() => assert.match(
    ledger(sampleWorkflow.replace("          cargo clippy -p flowy-studio --all-targets --locked -- -D warnings", "          cargo clippy -p flowy-studio --all-targets --locked -- -D warnings\n        if: ${{ needs.dag-plan.outputs.full_matrix != 'true' }}")).join("\n"),
    /'flowy-studio' is missing --all-targets cargo clippy/,
  ));
  const fullSampleSet = new Set(["flowy-core", "flowy-agent", "flowy-ui", "flowy-studio", "flowy-mcp"]);
  check(() => assert.deepEqual(inspectDagPartitions(sampleCargo, fullSampleSet, fullSampleSet), []));
  check(() => assert.match(inspectDagPartitions("[workspace]\nmembers = []\n", fullSampleSet, fullSampleSet)[0] ?? "", /failed to parse any crates\/\* members/));
  check(() => assert.match(inspectDagPartitions(sampleCargo, new Set(["flowy-core", "flowy-agent", "flowy-ui", "flowy-studio"]), fullSampleSet)[0] ?? "", /'flowy-mcp' is missing from Windows JOB_PARTITIONS/));
  check(() => assert.match(inspectDagPartitions(sampleCargo, fullSampleSet, new Set(["flowy-core", "flowy-agent", "flowy-ui", "flowy-studio"]))[0] ?? "", /'flowy-mcp' is missing from Linux JOB_PARTITIONS/));
  check(() => assert.match(inspectDagPartitions(sampleCargo, new Set([...fullSampleSet, "flowy-ghost"]), fullSampleSet)[0] ?? "", /ghost crate 'flowy-ghost' in Windows JOB_PARTITIONS/));
  check(() => assert.match(inspectDagPartitions(sampleCargo, fullSampleSet, new Set([...fullSampleSet, "flowy-ghost"]))[0] ?? "", /ghost crate 'flowy-ghost' in Linux JOB_PARTITIONS/));

  check(() => assert.deepEqual(inspectLocaleNaming("zh-CN.json", { "a11y.scroll_dock": "导航滚动区" }), []));
  check(() => assert.equal(inspectLocaleNaming("zh-CN.json", { "a11y.scrollDock": "bad" }).length, 1));

  // Test filter drift guard (nextest.toml + workflow Windows PR filters)
  const sampleAgentIndex = buildCrateTestIndexFromSources("flowy-agent", [
    {
      relPath: "flowy-agent/src/lib.rs",
      source: [
        "mod artifact_source;",
        "mod handle;",
        "mod prod_only;",
        "#[cfg(test)]",
        '#[path = "lib_tests.rs"]',
        "mod tests;",
      ].join("\n"),
    },
    {
      relPath: "flowy-agent/src/artifact_source.rs",
      source: [
        "#[cfg(test)]",
        "mod tests {",
        "  #[cfg(windows)]",
        "  #[test]",
        "  fn windows_path_test() {}",
        "  #[test]",
        "  fn rejects_traversal_and_symlinked_sources() {}",
        "}",
      ].join("\n"),
    },
    {
      relPath: "flowy-agent/src/handle/mod.rs",
      source: "#[cfg(test)]\nmod router_tests;\n",
    },
    {
      relPath: "flowy-agent/src/handle/router_tests.rs",
      source: [
        "#[test]",
        "fn handle_router_ok() {}",
        "mod nested_outer {",
        "  mod nested_inner {",
        "    #[tokio::test]",
        "    async fn deep_inline_test() {}",
        "  }",
        "}",
      ].join("\n"),
    },
    {
      relPath: "flowy-agent/src/lib_tests.rs",
      source: "#[test]\nfn root_lib_test() {}\n",
    },
    {
      relPath: "flowy-agent/src/prod_only.rs",
      source: "pub fn prod_helper_only() {}\n",
    },
    {
      relPath: "flowy-agent/src/orphan_unreferenced.rs",
      source: "#[test]\nfn orphan_test_must_not_match() {}\n",
    },
    {
      relPath: "flowy-agent/tests/fake_model_harness/main.rs",
      source: "mod contention_matrix;\n",
    },
    {
      relPath: "flowy-agent/tests/fake_model_harness/contention_matrix.rs",
      source: "#[test]\nfn contention_2_foo() {}\n",
    },
    {
      relPath: "flowy-agent/tests/direct_integration.rs",
      source: [
        '#[path = "direct_integration/sub_suite.rs"]',
        "mod sub_suite;",
        "#[test]",
        "fn direct_integration_entry() {}",
      ].join("\n"),
    },
    {
      relPath: "flowy-agent/tests/direct_integration/sub_suite.rs",
      source: "#[test]\nfn sub_suite_case() {}\n",
    },
    {
      relPath: "flowy-agent/tests/unused_dir/orphan_integration.rs",
      source: "#[test]\nfn orphan_integration_case() {}\n",
    },
  ]);
  const sampleStudioIndex = buildCrateTestIndexFromSources("flowy-studio", [
    { relPath: "flowy-studio/src/lib.rs", source: "mod drawer;\n" },
    {
      relPath: "flowy-studio/src/drawer.rs",
      source: "#[cfg(test)]\nmod tests {\n  #[gpui::test]\n  fn office_loader_test() {}\n}\n",
    },
  ]);
  const sampleAppIndex = buildCrateTestIndexFromSources("flowy-app", [
    { relPath: "flowy-app/src/lib.rs", source: "mod app;\n" },
    {
      relPath: "flowy-app/src/app/mod.rs",
      source: "mod navigation;\n#[cfg(test)]\nmod artifact_tests;\n",
    },
    {
      relPath: "flowy-app/src/app/navigation.rs",
      source: '#[cfg(test)]\n#[path = "navigation_tests.rs"]\nmod tests;\n',
    },
    {
      relPath: "flowy-app/src/app/navigation_tests.rs",
      source: "#[gpui::test]\nfn nav_caption_test() {}\n",
    },
    {
      relPath: "flowy-app/src/app/artifact_tests.rs",
      source: "#[cfg(windows)]\n#[gpui::test]\nfn save_picker_test() {}\n",
    },
  ]);
  const sampleCrateIndex = new Map([
    [
      "flowy-automation",
      buildCrateTestIndexFromSources("flowy-automation", [
        { relPath: "flowy-automation/src/lib.rs", source: "mod schedule;\n" },
        { relPath: "flowy-automation/src/schedule.rs", source: "#[cfg(test)]\nmod tests {\n  #[test]\n  fn tick() {}\n}\n" },
      ]),
    ],
    ["flowy-agent", sampleAgentIndex],
    ["flowy-studio", sampleStudioIndex],
    ["flowy-app", sampleAppIndex],
  ]);
  const sampleNextest = [
    "[[profile.default.overrides]]",
    "filter = 'package(flowy-automation) | (package(flowy-agent) & (test(contention_2_) | binary(fake_model_harness) | test(handle::) | test(/^tests::/)))'",
  ].join("\n");
  const sampleWfFilters = [
    "$winAgentFilter = @(",
    "  'test(windows_)',",
    "  'test(artifact_source::)',",
    "  'test(rejects_traversal_and_symlinked_sources)'",
    ") -join ' | '",
    "Invoke-FilteredCargoTest 'flowy-studio' @('office_loader_test') 1",
    "Invoke-FilteredCargoTest 'flowy-app' @('app::navigation::tests::', 'save_picker_test') 2",
  ].join("\n");
  for (const bad of ["handle::handle::", "tests::handle::", "handle::artifact_source::", "/^handle::dummy$/"]) {
    check(() => {
      const issues = inspectTestFiltersForSources({
        nextestTomlText: sampleNextest.replace("test(handle::)", "test(handle::) | test(" + bad + ")"),
        workflowYmlText: sampleWfFilters,
        crateIndex: sampleCrateIndex,
      });
      assert.equal(issues.length, 1, "reject a stale path among valid filters: " + bad);
      assert.ok(issues[0].includes("test(" + bad + ")"));
    });
  }
  check(() => {
    const issues = inspectTestFiltersForSources({
      nextestTomlText: sampleNextest,
      workflowYmlText: sampleWfFilters.replace("app::navigation::tests::", "navigation::app::tests::"),
      crateIndex: sampleCrateIndex,
    });
    assert.match(issues[0] ?? "", /navigation::app::tests::/);
  });
  check(() => assert.deepEqual(inspectTestFiltersForSources({ nextestTomlText: sampleNextest, workflowYmlText: sampleWfFilters, crateIndex: sampleCrateIndex }), []));
  // Ordered nested inline mod, integration test binary (no bogus binary:: prefix), orphan exclusion, production fn exclusion, substring & regex semantics
  check(() =>
    assert.deepEqual(
      inspectTestFiltersForSources({
        nextestTomlText: [
          "filter = 'package(flowy-agent) & (test(handle::router_tests::nested_outer::nested_inner::) | test(nested_outer::nested_inner::deep_) | binary(direct_integration) | test(direct_integration_entry) | test(sub_suite::) | test(contention_matrix::))'",
        ].join("\n"),
        workflowYmlText: sampleWfFilters.replace("'office_loader_test'", "'office_loader'"),
        crateIndex: sampleCrateIndex,
      }),
      [],
      "ordered nested inline mod, integration test entry/submod, and substring matching pass",
    ),
  );
  for (const [label, badFilter] of [
    ["reversed nested inline mod", "nested_inner::nested_outer::"],
    ["integration test file stem as module prefix", "direct_integration::"],
    ["subdir integration binary name as module prefix", "fake_model_harness::"],
    ["orphan src file test", "orphan_test_must_not_match"],
    ["orphan src module", "orphan_unreferenced::"],
    ["orphan integration file test", "orphan_integration_case"],
    ["production helper fn", "prod_helper_only"],
    ["production-only module", "prod_only::"],
    ["invalid regex syntax", "/[unclosed/"],
  ]) {
    check(() => {
      const issues = inspectTestFiltersForSources({
        nextestTomlText: sampleNextest.replace("test(handle::)", `test(handle::) | test(${badFilter})`),
        workflowYmlText: sampleWfFilters,
        crateIndex: sampleCrateIndex,
      });
      assert.equal(issues.length, 1, `must reject ${label}: ${badFilter}`);
      assert.ok(issues[0].includes(`test(${badFilter})`));
    });
  }
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: sampleNextest.replace("binary(fake_model_harness)", "binary(deleted_bin)"),
        workflowYmlText: sampleWfFilters,
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /binary\(deleted_bin\) does not exist/,
    ),
  );
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: sampleNextest.replace("test(contention_2_)", "test(renamed_missing_test)"),
        workflowYmlText: sampleWfFilters,
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /test\(renamed_missing_test\) matches no test or module/,
    ),
  );
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: sampleNextest,
        workflowYmlText: sampleWfFilters.replace("rejects_traversal_and_symlinked_sources", "ghost_agent_test"),
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /\$winAgentFilter 'test\(ghost_agent_test\)'/,
    ),
  );
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: sampleNextest,
        workflowYmlText: sampleWfFilters.replace("office_loader_test", "deleted_studio_test"),
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /Invoke-FilteredCargoTest 'flowy-studio' filter 'deleted_studio_test'/,
    ),
  );
  // Fail-closed & edge-case fixtures: missing files, double-quoted TOML, regex parens, missing blocks, unscoped selector, prod helper non-masking
  check(() => assert.equal(inspectTestFilterDrift("/nonexistent-flowy18-root").length, 2, "missing nextest.toml & workflow fail closed"));
  check(() =>
    assert.deepEqual(
      inspectTestFiltersForSources({
        nextestTomlText: 'filter = "package(flowy-agent) & test(/^(handle|tests)::/)"',
        workflowYmlText: sampleWfFilters,
        crateIndex: sampleCrateIndex,
      }),
      [],
      "double-quoted TOML filter and regex containing parentheses parse cleanly",
    ),
  );
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: "# no filters here",
        workflowYmlText: sampleWfFilters,
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /failed to parse any override filter rules/,
    ),
  );
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: "filter = 'test(contention_2_)'",
        workflowYmlText: sampleWfFilters,
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /without a preceding package\(\.\.\.\) scope/,
    ),
  );
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: sampleNextest,
        workflowYmlText: "Invoke-FilteredCargoTest 'flowy-studio' @('office_loader_test') 1\nInvoke-FilteredCargoTest 'flowy-app' @('app::navigation::tests::') 1",
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /missing \$winAgentFilter block/,
    ),
  );
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: sampleNextest,
        workflowYmlText: sampleWfFilters.replace(/Invoke-FilteredCargoTest 'flowy-app'[\s\S]*$/, ""),
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /missing or empty Invoke-FilteredCargoTest block for 'flowy-app'/,
    ),
  );
  check(() => {
    const prodOnly = extractTestSymbolsFromSource(
      [
        "fn deleted_test_name() {}",
        "mod prod_helper {}",
        "#[cfg(all(test, windows))]",
        "mod win_mod_only {",
        "  #[test]",
        "  fn inherited_win_mod_test() {}",
        "}",
        "#[cfg(all(test, not(windows)))]",
        "mod unix_only_mod {",
        "  #[test]",
        "  fn unix_only_test() {}",
        "}",
        "#[cfg(test)]",
        "mod unit_tests {",
        "  fn test_helper_only() {}",
        "  #[tokio::test]",
        "  async fn real_async_test() {}",
        '  #[cfg(target_os = "windows")]',
        "  #[test]",
        "  fn target_os_win_test() {}",
        '  #[cfg(all(windows, not(feature = "x")))]',
        "  #[test]",
        "  fn nested_all_win_test() {}",
        "}",
      ].join("\n"),
    );
    const fullPaths = new Set(prodOnly.tests.map((t) => t.fullPath));
    const winPaths = new Set(prodOnly.windowsTests.map((t) => t.fullPath));
    assert.equal(prodOnly.fnNames.has("deleted_test_name"), false, "production fn cannot mask deleted test");
    assert.equal(prodOnly.fnNames.has("test_helper_only"), false, "non-test helper fn inside #[cfg(test)] cannot mask deleted test");
    assert.equal(prodOnly.tests.some((t) => t.mods.includes("prod_helper")), false, "production mod cannot mask deleted test module");
    assert.equal(fullPaths.has("unit_tests::real_async_test"), true);
    assert.equal(fullPaths.has("win_mod_only::inherited_win_mod_test"), true, "compound #[cfg(all(test, windows))] mod must be extracted");
    assert.equal(fullPaths.has("unix_only_mod::unix_only_test"), true, "nested #[cfg(all(test, not(windows)))] mod must be extracted");
    assert.equal(winPaths.has("win_mod_only::inherited_win_mod_test"), true, "module-level #[cfg(all(test, windows))] must propagate to enclosed tests");
    assert.equal(winPaths.has("unit_tests::target_os_win_test"), true, 'target_os = "windows" must be detected');
    assert.equal(winPaths.has("unit_tests::nested_all_win_test"), true, "nested all(windows, not(...)) must be detected");
    assert.equal(winPaths.has("unix_only_mod::unix_only_test"), false, "all(test, not(windows)) must not be treated as Windows-only");
    const targetOsEntry = prodOnly.windowsTests.find((t) => t.name === "target_os_win_test");
    assert.deepEqual(targetOsEntry?.mods, ["unit_tests"]);
    assert.equal(
      stripTestCode('#[cfg(all(test, not(windows)))]\nfn t1() { x.unwrap(); }\n#[cfg(all(not(windows), test))]\nfn t2() { y.unwrap(); }\n#[cfg(all(not(test), windows))]\nfn p1() { keep1(); }\n#[cfg(all(any(test, feature = "x"), windows))]\nfn p2() { keep2(); }\n#[cfg(any(test, target_os = "macos"))]\nfn p3() { keep3(); }').includes("unwrap"),
      false,
      "stripTestCode must strip nested all(test, not(...)) and all(not(...), test)",
    );
    const stripped = stripTestCode('#[cfg(all(not(test), windows))]\nfn p1() { keep1(); }\n#[cfg(all(any(test, feature = "x"), windows))]\nfn p2() { keep2(); }\n#[cfg(any(test, target_os = "macos"))]\nfn p3() { keep3(); }');
    assert.equal(stripped.includes("keep1") && stripped.includes("keep2") && stripped.includes("keep3"), true, "stripTestCode must never strip not(test) or any(test, ...) production branches");
  });
  check(() =>
    assert.match(
      inspectTestFiltersForSources({
        nextestTomlText: sampleNextest,
        workflowYmlText: sampleWfFilters.replace("app::navigation::tests::", "navigation_tests"),
        crateIndex: sampleCrateIndex,
      })[0] ?? "",
      /Invoke-FilteredCargoTest 'flowy-app' filter 'navigation_tests'/,
      "file stem of #[path = \"navigation_tests.rs\"] mod tests; must not satisfy filter check",
    ),
  );
  // Reverse Windows-only completeness check across flowy-agent, flowy-studio, AND flowy-app (including module/file cfg inheritance)
  check(() => {
    const agentWithInheritedWinMod = buildCrateTestIndexFromSources("flowy-agent", [
      {
        relPath: "flowy-agent/src/lib.rs",
        source: [
          "mod artifact_source;",
          "mod handle;",
          "#[cfg(all(test, windows))]",
          "mod win_scope;",
          "#[cfg(test)]",
          '#[path = "lib_tests.rs"]',
          "mod tests;",
        ].join("\n"),
      },
      {
        relPath: "flowy-agent/src/artifact_source.rs",
        source: "#[cfg(test)]\nmod tests {\n  #[cfg(windows)]\n  #[test]\n  fn windows_path_test() {}\n  #[test]\n  fn rejects_traversal_and_symlinked_sources() {}\n}\n",
      },
      { relPath: "flowy-agent/src/handle/mod.rs", source: "#[test]\nfn handle_ok() {}\n" },
      { relPath: "flowy-agent/src/lib_tests.rs", source: "#[test]\nfn root_ok() {}\n" },
      { relPath: "flowy-agent/src/win_scope/mod.rs", source: "mod child;\n" },
      { relPath: "flowy-agent/src/win_scope/child.rs", source: "#[test]\nfn uncovered_win32_check() {}\n" },
      { relPath: "flowy-agent/tests/fake_model_harness/main.rs", source: "#[test]\nfn contention_2_foo() {}\n" },
    ]);
    const issues = inspectTestFiltersForSources({
      nextestTomlText: sampleNextest,
      workflowYmlText: sampleWfFilters,
      crateIndex: new Map([...sampleCrateIndex, ["flowy-agent", agentWithInheritedWinMod]]),
    });
    assert.match(
      issues[0] ?? "",
      /\$winAgentFilter omits #\[cfg\(windows\)\] test 'win_scope::child::uncovered_win32_check' in flowy-agent/,
      "reverse completeness check must catch omitted inherited #[cfg(windows)] test in flowy-agent",
    );
  });
  check(() => {
    const studioWithWinFile = buildCrateTestIndexFromSources("flowy-studio", [
      { relPath: "flowy-studio/src/lib.rs", source: "mod drawer;\n#[cfg(windows)]\nmod win_host;\n" },
      { relPath: "flowy-studio/src/drawer.rs", source: "#[cfg(test)]\nmod tests {\n  #[gpui::test]\n  fn office_loader_test() {}\n}\n" },
      { relPath: "flowy-studio/src/win_host.rs", source: "#[cfg(test)]\nmod tests {\n  #[gpui::test]\n  fn studio_win_ole_drop() {}\n}\n" },
    ]);
    const issues = inspectTestFiltersForSources({
      nextestTomlText: sampleNextest,
      workflowYmlText: sampleWfFilters,
      crateIndex: new Map([...sampleCrateIndex, ["flowy-studio", studioWithWinFile]]),
    });
    assert.match(
      issues[0] ?? "",
      /Invoke-FilteredCargoTest 'flowy-studio' omits #\[cfg\(windows\)\] test 'win_host::tests::studio_win_ole_drop' in flowy-studio/,
      "reverse completeness check must catch omitted #[cfg(windows)] test in flowy-studio",
    );
  });
  check(() => {
    const appWithInnerWinAttr = buildCrateTestIndexFromSources("flowy-app", [
      { relPath: "flowy-app/src/lib.rs", source: "mod app;\nmod win_shell;\n" },
      { relPath: "flowy-app/src/app/mod.rs", source: "mod navigation;\n#[cfg(test)]\nmod artifact_tests;\n" },
      { relPath: "flowy-app/src/app/navigation.rs", source: '#[cfg(test)]\n#[path = "navigation_tests.rs"]\nmod tests;\n' },
      { relPath: "flowy-app/src/app/navigation_tests.rs", source: "#[gpui::test]\nfn nav_caption_test() {}\n" },
      { relPath: "flowy-app/src/app/artifact_tests.rs", source: "#[cfg(windows)]\n#[gpui::test]\nfn save_picker_test() {}\n" },
      { relPath: "flowy-app/src/win_shell.rs", source: "#![cfg(windows)]\n#[gpui::test]\nfn app_win_tray_menu() {}\n" },
    ]);
    const issues = inspectTestFiltersForSources({
      nextestTomlText: sampleNextest,
      workflowYmlText: sampleWfFilters,
      crateIndex: new Map([...sampleCrateIndex, ["flowy-app", appWithInnerWinAttr]]),
    });
    assert.match(
      issues[0] ?? "",
      /Invoke-FilteredCargoTest 'flowy-app' omits #\[cfg\(windows\)\] test 'win_shell::app_win_tray_menu' in flowy-app/,
      "reverse completeness check must catch omitted #![cfg(windows)] test in flowy-app",
    );
  });
  check(() => {
    const issues = inspectTestFiltersForSources({
      nextestTomlText: sampleNextest,
      workflowYmlText: sampleWfFilters.replace(", 'save_picker_test'", ""),
      crateIndex: sampleCrateIndex,
    });
    assert.match(
      issues[0] ?? "",
      /Invoke-FilteredCargoTest 'flowy-app' omits #\[cfg\(windows\)\] test 'app::artifact_tests::save_picker_test' in flowy-app/,
      "removing a Windows-only test filter from flowy-app must be caught by reverse check",
    );
  });
  check(() => {
    const issues = inspectTestFiltersForSources({
      nextestTomlText: sampleNextest,
      workflowYmlText: sampleWfFilters
        .replace("'test(windows_)',\n", "")
        .replace("'test(artifact_source::)',", "'test(tests::artifact_source::)',"),
      crateIndex: sampleCrateIndex,
    });
    assert.ok(
      issues.some((m) => m.includes("test(tests::artifact_source::)")),
      "unordered module filter in $winAgentFilter must fail forward check",
    );
    assert.ok(
      issues.some((m) => m.includes("omits #[cfg(windows)] test 'artifact_source::tests::windows_path_test'")),
      "unordered module filter must NOT falsely satisfy reverse Windows completeness check",
    );
  });
  check(() => {
    const binAndInlineSub = buildCrateTestIndexFromSources("flowy-demo", [
      { relPath: "flowy-demo/src/lib.rs", source: "#[cfg(windows)]\nmod inline_wrap {\n  mod out_of_line_child;\n}\n" },
      { relPath: "flowy-demo/src/inline_wrap/out_of_line_child.rs", source: "#[test]\nfn child_win_test() {}\n" },
      { relPath: "flowy-demo/src/bin/helper_cli.rs", source: "#[test]\nfn cli_smoke() {}\n" },
    ]);
    assert.deepEqual(
      binAndInlineSub.tests
        .map((t) => [t.binary, t.fullPath, t.isWindowsOnly])
        .sort((a, b) => a[0].localeCompare(b[0]) || a[1].localeCompare(b[1])),
      [
        ["flowy-demo", "inline_wrap::out_of_line_child::child_win_test", true],
        ["helper_cli", "cli_smoke", false],
      ],
      "out-of-line mod inside inline #[cfg(windows)] mod and src/bin/<name>.rs root resolve exact ordered paths",
    );
    assert.equal(binAndInlineSub.binaries.has("helper_cli"), true);
  });
  // L2 audit regressions: nested src/**/tests/*.rs non-root resolution, #[path] + nested inline mod, Cargo.toml overrides, paired windows/unix, unclosed regex, cycles, any(test, windows)
  check(() => {
    const nestedTestsEntries = [
      { relPath: "flowy-demo/src/lib.rs", source: "mod handle;\n" },
      { relPath: "flowy-demo/src/handle/mod.rs", source: "#[cfg(test)]\nmod tests;\n" },
      { relPath: "flowy-demo/src/handle/tests/mod.rs", source: "mod background_init;\n" },
      { relPath: "flowy-demo/src/handle/tests/background_init.rs", source: "mod sub;\n" },
      { relPath: "flowy-demo/src/handle/tests/background_init/sub.rs", source: "#[test]\nfn nested_sub_case() {}\n" },
      { relPath: "flowy-demo/src/handle/tests/sub.rs", source: "#[test]\nfn wrong_sibling_case() {}\n" },
    ];
    const nestedIdx = buildCrateTestIndexFromSources("flowy-demo", nestedTestsEntries);
    assert.deepEqual(
      nestedIdx.tests.map((t) => t.fullPath),
      ["handle::tests::background_init::sub::nested_sub_case"],
      "src/**/tests/<file>.rs must NOT be treated as a crate root; mod sub; resolves under <file>/sub.rs",
    );
    const testOnlySet = resolveTestOnlyPaths("flowy-demo", nestedTestsEntries);
    assert.equal(testOnlySet.has("flowy-demo/src/handle/tests/background_init/sub.rs"), true, "resolveTestOnlyPaths must resolve mod sub; inside src/**/tests/<file>.rs under <file>/sub.rs");
    assert.equal(testOnlySet.has("flowy-demo/src/handle/tests/sub.rs"), false, "resolveTestOnlyPaths must not resolve src/**/tests/<file>.rs mod sub; to sibling tests/sub.rs");
  });
  check(() => {
    const aliasedNested = buildCrateTestIndexFromSources("flowy-demo", [
      { relPath: "flowy-demo/src/lib.rs", source: '#[path = "aliased.rs"]\nmod real;\n' },
      { relPath: "flowy-demo/src/aliased.rs", source: "mod inner {\n  mod leaf;\n}\n" },
      { relPath: "flowy-demo/src/inner/leaf.rs", source: "#[test]\nfn aliased_leaf_test() {}\n" },
    ]);
    assert.deepEqual(
      aliasedNested.tests.map((t) => t.fullPath),
      ["real::inner::leaf::aliased_leaf_test"],
      "#[path = \"aliased.rs\"] mod real; with inline mod inner { mod leaf; } resolves to dir/inner/leaf.rs",
    );
  });
  check(() => {
    const manifestTargetsIdx = buildCrateTestIndexFromSources(
      "flowy-desktop",
      [
        { relPath: "flowy-desktop/src/lib.rs", source: "#[test]\nfn ignored_default_lib() {}\n" },
        { relPath: "flowy-desktop/src/custom_lib.rs", source: "#[test]\nfn explicit_lib_test() {}\n" },
        { relPath: "flowy-desktop/src/main.rs", source: "#[test]\nfn desktop_main_test() {}\n" },
        { relPath: "flowy-desktop/tests/custom/entry.rs", source: "#[test]\nfn explicit_it_test() {}\n" },
      ],
      {
        manifestText: [
          "[package]",
          'name = "flowy-desktop"',
          "[lib] # explicit lib override",
          'name = "desktop_core"',
          "path = 'src/custom_lib.rs'",
          "[[bin]]",
          'name = "flowy-app" # renames default src/main.rs bin',
          'path = "src/main.rs"',
          "[[example]]",
          'name = "demo_example"',
          'path = "examples/demo.rs"',
          "[[test]]",
          "name = 'custom_it'",
          'path = "tests/custom/entry.rs"',
        ].join("\n"),
      },
    );
    assert.deepEqual(
      manifestTargetsIdx.tests
        .map((t) => [t.binary, t.fullPath])
        .sort((a, b) => a[0].localeCompare(b[0]) || a[1].localeCompare(b[1])),
      [
        ["custom_it", "explicit_it_test"],
        ["desktop_core", "explicit_lib_test"],
        ["flowy-app", "desktop_main_test"],
      ],
      "Cargo.toml [lib], [[bin]] path='src/main.rs' rename, and [[test]] explicit path must override auto-discovery without duplicating binaries",
    );
    assert.equal(manifestTargetsIdx.binaries.has("flowy-desktop"), false, "renamed src/main.rs bin must not retain ghost default crate binary");
  });
  check(() => {
    const pairedWinUnix = buildCrateTestIndexFromSources("flowy-app", [
      {
        relPath: "flowy-app/src/lib.rs",
        source: [
          "mod app;",
          "#[cfg(windows)]",
          '#[path = "lock_win.rs"]',
          "mod lock;",
          "#[cfg(unix)]",
          '#[path = "lock_unix.rs"]',
          "mod lock;",
          "#[cfg(unix)]",
          "#[test]",
          "fn dual_inline_lock() {}",
          "#[cfg(windows)]",
          "#[test]",
          "fn dual_inline_lock() {}",
          "#[cfg(any(test, windows))]",
          "#[test]",
          "fn cross_os_any_test() {}",
        ].join("\n"),
      },
      { relPath: "flowy-app/src/app/mod.rs", source: "mod navigation;\n#[cfg(test)]\nmod artifact_tests;\n" },
      { relPath: "flowy-app/src/app/navigation.rs", source: '#[cfg(test)]\n#[path = "navigation_tests.rs"]\nmod tests;\n' },
      { relPath: "flowy-app/src/app/navigation_tests.rs", source: "#[gpui::test]\nfn nav_caption_test() {}\n" },
      { relPath: "flowy-app/src/app/artifact_tests.rs", source: "#[cfg(windows)]\n#[gpui::test]\nfn save_picker_test() {}\n" },
      { relPath: "flowy-app/src/lock_win.rs", source: "#[test]\nfn dual_mod_lock() {}\n" },
      { relPath: "flowy-app/src/lock_unix.rs", source: "#[test]\nfn dual_mod_lock() {}\n" },
    ]);
    assert.equal(
      pairedWinUnix.tests.find((t) => t.fullPath === "cross_os_any_test")?.isWindowsOnly,
      false,
      "#[cfg(any(test, windows))] must NOT be treated as Windows-only",
    );
    const issues = inspectTestFiltersForSources({
      nextestTomlText: sampleNextest,
      workflowYmlText: sampleWfFilters,
      crateIndex: new Map([...sampleCrateIndex, ["flowy-app", pairedWinUnix]]),
    });
    assert.ok(
      issues.some((m) => m.includes("omits #[cfg(windows)] test 'dual_inline_lock' in flowy-app")),
      "paired #[cfg(unix)] + #[cfg(windows)] same-name test must fail closed when omitted",
    );
    assert.ok(
      issues.some((m) => m.includes("omits #[cfg(windows)] test 'lock::dual_mod_lock' in flowy-app")),
      "paired #[cfg(windows)] / #[cfg(unix)] #[path] modules must fail closed when omitted",
    );
    assert.equal(
      issues.some((m) => m.includes("cross_os_any_test")),
      false,
      "#[cfg(any(test, windows))] must not trigger Windows omission error",
    );
  });
  check(() => {
    const nextestMalformed = inspectTestFiltersForSources({
      nextestTomlText: "filter = 'package(flowy-agent) & (test(handle::) | test(/unclosed))'",
      workflowYmlText: sampleWfFilters,
      crateIndex: sampleCrateIndex,
    });
    assert.equal(nextestMalformed.length, 1);
    assert.match(nextestMalformed[0] ?? "", /malformed or unclosed test\(\.\.\.\) token/);
    const wfMalformed = inspectTestFiltersForSources({
      nextestTomlText: sampleNextest,
      workflowYmlText: sampleWfFilters.replace(
        "'test(rejects_traversal_and_symlinked_sources)'",
        "'test(rejects_traversal_and_symlinked_sources)',\n  'test(/unclosed)'",
      ),
      crateIndex: sampleCrateIndex,
    });
    assert.equal(wfMalformed.length, 1);
    assert.match(wfMalformed[0] ?? "", /\$winAgentFilter has malformed or unclosed 'test\(\.\.\.\)' token/);
  });
  check(() => {
    const cyclic = buildCrateTestIndexFromSources("flowy-cycle", [
      { relPath: "flowy-cycle/src/lib.rs", source: '#[path = "lib.rs"]\nmod self_loop;\n#[path = "b.rs"]\nmod b;\n#[test]\nfn root_ok() {}\n' },
      { relPath: "flowy-cycle/src/b.rs", source: '#[path = "lib.rs"]\nmod back_to_root;\n#[test]\nfn b_ok() {}\n' },
    ]);
    assert.deepEqual(
      cyclic.tests.map((t) => t.fullPath).sort(),
      ["b::b_ok", "root_ok"],
      "self-cycle and 2-cycle #[path] declarations must terminate cleanly without dropping valid tests",
    );
  });
  check(() => assert.match(mdCheck("docs/architecture/flowy-v0/BLOCKED.md", "[bad](../../../crates/flowy-ui/src/ok.rs#L999)\n")[0] ?? "", /out-of-range line anchor/));

  // Markdown section-anchor, Chinese/CJK heading, duplicate suffix, code-fence, HTML-anchor, and bare-section hygiene
  const targetMdPath = resolve("/repo", "docs/architecture/flowy-v0/BLOCKED.md");
  const targetMdContent = [
    "---",
    "# frontmatter-comment-not-heading",
    "---",
    "# 总览",
    "## 现役冻结裁决总览",
    "## 2. Foo Bar 1",
    "## 2. Foo Bar",
    "## 2. Foo Bar",
    "## 2. Foo Bar",
    "## Repeat",
    "## Repeat",
    "### 11.27 Phase 1–4 全链路落盘、UI 门禁与真机启动终验（2026-11-25）",
    "## <a data-id=\"not-anchor\" id=\"explicit-id\" name='explicit-name'></a>显式锚点",
    "Inline `<a id=\"inline-fake\"></a>` must not register.",
    "```markdown",
    "## fenced-backtick-heading",
    "<a id=\"fenced-anchor\"></a>",
    "```",
    "~~~md",
    "## fenced-tilde-heading",
    "~~~",
    "````md",
    "```",
    "## nested-four-backtick-heading",
    "```",
    "````",
  ].join("\n");
  const mdDocsMap = new Map([[targetMdPath, targetMdContent]]);
  const sectionExists = (p) => mdDocsMap.has(p) || p.replaceAll("\\", "/").endsWith("crates/flowy-ui/src/ok.rs");
  const readMemDoc = (p) => mdDocsMap.get(p) ?? null;
  const secCheck = (docRel, body) =>
    inspectMarkdownContent(docRel, Buffer.from(body, "utf8"), dirname(resolve("/repo", docRel)), sectionExists, "/repo", () => 100, readMemDoc);

  check(() => assert.equal(slugifyGithubHeading("11.52 本机助理早期实测"), "1152-本机助理早期实测"));
  check(() => assert.equal(slugifyGithubHeading("0. 2026-11-26 现役落地对照（PR #492 · `feat/flowy-v1-integration`）"), "0-2026-11-26-现役落地对照pr-492--featflowy-v1-integration"));
  check(() => assert.equal(slugifyGithubHeading("`foo_bar` & _baz_ & `_keep_`"), "foo_bar--baz--_keep_"));
  check(() => assert.equal(slugifyGithubHeading("`Arc<RuntimeStore>` Lifecycle"), "arcruntimestore-lifecycle"));
  check(() => assert.equal(slugifyGithubHeading("`Option<T>` & `Result<T, E>`"), "optiont--resultt-e"));
  check(() => assert.equal(slugifyGithubHeading("Syntax `[Doc](a.md)` here"), "syntax-docamd-here"));
  check(() => assert.equal(slugifyGithubHeading("Use `` `foo` `` bar"), "use-foo-bar"));
  check(() => assert.equal(slugifyGithubHeading("⚠️ 第一轮调研对象错了，已重做"), "-第一轮调研对象错了已重做"));
  check(() => assert.equal(slugifyGithubHeading("警告 ⚠️ 注意"), "警告--注意"));
  check(() => assert.equal(slugifyGithubHeading("**_bold_italic_**"), "bold_italic"));
  check(() => assert.deepEqual(
    secCheck("docs/architecture/README.md", [
      "[cjk](flowy-v0/BLOCKED.md#现役冻结裁决总览)",
      "[encoded](flowy-v0/BLOCKED.md#%E7%8E%B0%E5%BD%B9%E5%86%BB%E7%BB%93%E8%A3%81%E5%86%B3%E6%80%BB%E8%A7%88)",
      "[ascii](flowy-v0/BLOCKED.md#2-foo-bar)",
      "[explicit-1](flowy-v0/BLOCKED.md#2-foo-bar-1)",
      "[dup-skips-1-to-2](flowy-v0/BLOCKED.md#2-foo-bar-2)",
      "[dup-next-3](flowy-v0/BLOCKED.md#2-foo-bar-3)",
      "[repeat-0](flowy-v0/BLOCKED.md#repeat)",
      "[repeat-1](flowy-v0/BLOCKED.md#repeat-1)",
      "[cjk-phase](flowy-v0/BLOCKED.md#1127-phase-14-全链路落盘ui-门禁与真机启动终验2026-11-25)",
      "[html-id](flowy-v0/BLOCKED.md#explicit-id)",
      "[html-name](flowy-v0/BLOCKED.md#explicit-name)",
      "[heading-with-html](flowy-v0/BLOCKED.md#显式锚点)",
      "[md-line-ok](flowy-v0/BLOCKED.md#L1-L10)",
      "[ext-ignored](https://example.com/page#does-not-exist)",
      "```md",
      "[ignored-in-fence](flowy-v0/BLOCKED.md#nonexistent-in-fence)",
      "[ignored-bare](flowy-v0/BLOCKED.md) §§5–8",
      "```",
    ].join("\n") + "\n"),
    [],
    "valid Chinese, percent-encoded, duplicate, explicit HTML, #L line, external, and fenced links pass",
  ));
  check(() => assert.deepEqual(
    secCheck("docs/architecture/README.md", "# 中文自引用\n[self](#中文自引用)\n[self-line](#L1-L2)\n"),
    [],
    "same-file Chinese section anchor and valid #L line anchor pass",
  ));
  for (const [label, badLink] of [
    ["nonexistent ascii section", "[bad](flowy-v0/BLOCKED.md#nonexistent-section)"],
    ["nonexistent chinese section", "[坏链接](flowy-v0/BLOCKED.md#不存在的章节)"],
    ["nonexistent duplicate suffix", "[bad-dup](flowy-v0/BLOCKED.md#2-foo-bar-4)"],
    ["empty cross-file anchor", "[empty](flowy-v0/BLOCKED.md#)"],
    ["empty same-file anchor", "[empty](#)"],
    ["nonexistent same-file anchor", "# 标题\n[bad-self](#不存在)"],
    ["backtick-fenced heading not real", "[fenced](flowy-v0/BLOCKED.md#fenced-backtick-heading)"],
    ["tilde-fenced heading not real", "[tilde](flowy-v0/BLOCKED.md#fenced-tilde-heading)"],
    ["nested four-backtick fenced heading not real", "[nested](flowy-v0/BLOCKED.md#nested-four-backtick-heading)"],
    ["fenced html anchor not real", "[fenced-html](flowy-v0/BLOCKED.md#fenced-anchor)"],
    ["inline-code html anchor not real", "[inline-html](flowy-v0/BLOCKED.md#inline-fake)"],
    ["data-id html attribute not real", "[data-id](flowy-v0/BLOCKED.md#not-anchor)"],
    ["yaml frontmatter comment not real", "[fm](flowy-v0/BLOCKED.md#frontmatter-comment-not-heading)"],
  ]) {
    check(() => assert.match(
      secCheck("docs/architecture/README.md", `${badLink}\n`)[0] ?? "",
      /(?:broken markdown section anchor|empty section anchor)/,
      `must reject ${label}`,
    ));
  }
  check(() => assert.match(
    secCheck("docs/architecture/README.md", "[bad-line](flowy-v0/BLOCKED.md#L999)\n")[0] ?? "",
    /out-of-range line anchor/,
    "#L out-of-range line anchor on .md still fails",
  ));
  check(() => assert.match(
    secCheck("docs/architecture/README.md", "# 仅两行\n[bad-self-line](#L99)\n")[0] ?? "",
    /out-of-range line anchor/,
    "same-file #L out-of-range line anchor fails",
  ));
  check(() => assert.match(
    secCheck("docs/architecture/README.md", "[BLOCKED](flowy-v0/BLOCKED.md) §§5–8\n")[0] ?? "",
    /bare section reference without '#anchor'/,
    "bare trailing section reference on relative .md link must fail in living doc",
  ));
  check(() => assert.match(
    secCheck("docs/architecture/README.md", "[`BLOCKED.md`](flowy-v0/BLOCKED.md) §5\n")[0] ?? "",
    /bare section reference without '#anchor'/,
    "bare trailing section reference after backtick-labeled .md link must fail",
  ));
  check(() => assert.match(
    secCheck("docs/architecture/README.md", "[先记.md §5.14](flowy-v0/BLOCKED.md)\n")[0] ?? "",
    /bare section reference without '#anchor'/,
    "bare section number inside .md link label without '#anchor' must fail",
  ));
  check(() => assert.match(
    secCheck("docs/architecture/README.md", "[`BLOCKED.md §5`](flowy-v0/BLOCKED.md)\n")[0] ?? "",
    /bare section reference without '#anchor'/,
    "bare section number inside backtick-formatted .md link label must fail",
  ));
  check(() => assert.match(
    secCheck("docs/architecture/README.md", '[BLOCKED](flowy-v0/BLOCKED.md "title") §5\n')[0] ?? "",
    /bare section reference without '#anchor'/,
    "bare trailing section reference on titled .md link must fail",
  ));
  check(() => assert.match(
    secCheck("docs/architecture/README.md", "[BLOCKED](flowy-v0/BLOCKED.md?plain=1) §5\n")[0] ?? "",
    /bare section reference without '#anchor'/,
    "bare trailing section reference on query-string .md link must fail",
  ));
  check(() => assert.deepEqual(
    secCheck("docs/architecture/README.md", "`[BLOCKED §5](flowy-v0/BLOCKED.md)`\n"),
    [],
    "standalone inline-code example containing bare section syntax must pass",
  ));
  check(() => assert.deepEqual(
    secCheck("docs/architecture/README.md", "Interval [0, 5) §3 see [Other](flowy-v0/BLOCKED.md)\n"),
    [],
    "prose bracket interval [0, 5) before a clean .md link must not false-positive",
  ));
  check(() => assert.deepEqual(
    secCheck("docs/plans/historical.md", "[old](../architecture/flowy-v0/BLOCKED.md#nonexistent) §§5–8\n[self](#missing)\n"),
    [],
    "historical docs outside livingDocLineAnchorDocs stay untouched",
  ));
  check(() => assert.deepEqual(
    secCheck("docs/plans/README.md", "[valid](../architecture/flowy-v0/BLOCKED.md#现役冻结裁决总览)\n"),
    [],
    "docs/plans/README.md is enforced as a living anchor doc",
  ));
  check(() => assert.match(
    secCheck("docs/architecture/flowy-v0/README.md", "[bad](BLOCKED.md#不存在)\n")[0] ?? "",
    /broken markdown section anchor/,
    "docs/architecture/flowy-v0/README.md is enforced as a living anchor doc",
  ));

  console.log(`Flowy 1.8 docs & contract ledger scanner: ${count} fixture assertions passed`);
}

const scriptPath = fileURLToPath(import.meta.url);
const invokedPath = process.argv[1] ? resolve(process.argv[1]) : "";
const isDirectRun =
  Boolean(import.meta.main) ||
  (Boolean(invokedPath) &&
    (process.platform === "win32"
      ? invokedPath.toLowerCase() === scriptPath.toLowerCase()
      : invokedPath === scriptPath));
if (isDirectRun) {
  if (process.argv.includes("--self-test")) {
    selfTest();
  } else {
    const issues = runChecks();
    if (issues.length) {
      console.error(issues.join("\n"));
      process.exitCode = 1;
    } else {
      console.log("Flowy 1.8 docs, line-anchor, test-filter, and ledger contracts passed");
    }
  }
}
