#!/usr/bin/env bun
/**
 * Flowy 1.8 static doc, ScrollArea anti-regression, and a11y key contracts.
 * Companion to check-ui-contracts.mjs; safe to run with Bun or Node.
 */
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { allLinuxPartitionedCrates, allPartitionedCrates } from "./ci-dag-plan.mjs";
import { scanTomlUnquoted, stripTomlComment } from "./lib/architecture-gates.mjs";
import {
  codeOnly,
  collectCrateProductionSources,
  resolveTestOnlyPaths,
  stripTestCode,
} from "./lib/rust-scan.mjs";

export { stripTestCode };

const defaultRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");

// Shrink-only allowlist of legacy raw scroll viewports outside flowy-ui/src/components/scroll.rs.
// flowy-library/src/markdown/ has migrated to ScrollArea (0); only legacy
// popover_with_placement in flowy-ui/src/components/overlays/popover.rs remains (1).
const rawScrollAllowlist = new Map([
  ["flowy-ui/src/components/overlays/popover.rs", 1],
]);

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

const BACKTICK_RUST_PATH_RE =
  /`((?:flowy18_wip\/)?(?:crates\/)?flowy-[a-z0-9-]+\/(?:src|tests|examples)\/[A-Za-z0-9_./-]+\.rs)(?:#[^`]+|:[0-9:-]+|::[A-Za-z0-9_:]+)?`/g;

// Only inspects explicit crate-relative .rs paths inside Mermaid blocks of living docs
// (bare filenames without a crate/(src|tests|examples) prefix are not guessed).
const MERMAID_RUST_PATH_RE =
  /(?<![A-Za-z0-9_./-])(?:\.\.?\/)*(?:flowy18_wip\/)?(?:crates\/)?flowy-[a-z0-9-]+\/(?:src|tests|examples)\/[A-Za-z0-9_./-]+\.rs(?![A-Za-z0-9_-])/g;

// Workspace crates not yet included in the current CI coverage matrix; all 21
// workspace crates are covered by both full cargo test and --all-targets clippy.
export const CI_CRATE_EXEMPTIONS = new Set();

const CI_FULL_COVERAGE_JOBS = new Set(["windows-core-agent", "windows-ui-foundation", "windows-ui-app"]);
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

export function inspectScrollUsage(path, source) {
  if (path === "flowy-ui/src/components/scroll.rs") return [];
  const production = stripTestCode(source);
  const code = codeOnly(production);
  const issues = [];
  const add = (offset, message) =>
    issues.push(`${path}:${production.slice(0, offset).split("\n").length}: ${message}`);

  const rawMatches = [...code.matchAll(/\.(overflow_y_scroll|overflow_x_scroll|overflow_scroll)\s*\(/g)];
  const allowed = rawScrollAllowlist.get(path) ?? 0;
  if (rawMatches.length > allowed) {
    const first = rawMatches[allowed] ?? rawMatches[0];
    add(
      first.index,
      `raw .${first[1]}() exceeds ScrollArea baseline (${rawMatches.length} > ${allowed}); use flowy_ui::{scroll_area, scroll_list_host}`,
    );
  }
  for (const match of code.matchAll(/\.scrollbar_width\s*\(/g)) {
    add(match.index, "do not set .scrollbar_width() outside flowy-ui/src/components/scroll.rs");
  }
  return issues;
}

export function inspectMarkdownContent(
  relPath,
  rawBytesOrText,
  baseDir,
  pathExists = existsSync,
  repoRoot = defaultRoot,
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
  let openFence = null;
  const linkIssues = [];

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

    const stripped = line.replace(/`[^`]*`/g, "");
    const brokenLinkResolved = new Set();
    for (const match of stripped.matchAll(/!?\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g)) {
      const target = match[1];
      if (/^(?:https?:|mailto:|#|<https?:)/.test(target)) continue;
      if (/^(?:file:|\/|[a-zA-Z]:[\\/])/.test(target)) {
        linkIssues.push(`${relPath}:${i + 1}: machine-local or root-absolute link is forbidden: ${target}`);
        continue;
      }
      const clean = target.split("#", 1)[0].split("?", 1)[0];
      if (!clean) continue;
      let decoded = clean;
      try { decoded = decodeURIComponent(clean); } catch { /* keep literal */ }
      const resolvedLink = resolve(baseDir, decoded);
      if (!pathExists(resolvedLink)) {
        brokenLinkResolved.add(resolvedLink);
        linkIssues.push(`${relPath}:${i + 1}: broken relative markdown link: ${target}`);
      }
    }

    if (livingDocBacktickPathDocs.has(relPath)) {
      for (const match of line.matchAll(BACKTICK_RUST_PATH_RE)) {
        const issue = validateLivingDocRustPath(relPath, i + 1, match[1], "backtick", pathExists, repoRoot, brokenLinkResolved);
        if (issue) issues.push(issue);
      }
    }
  }

  if (openFence) {
    issues.push(`${relPath}:${openFence.line}: unclosed fenced code block`);
  }
  const allowedLinks = legacyDocLinkAllowlist.get(relPath) ?? 0;
  if (linkIssues.length > allowedLinks) {
    issues.push(...linkIssues.slice(allowedLinks));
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

function parseAgentsMdCrateTable(agentsMdText) {
  const crates = new Set();
  let openFence = null;
  for (const line of agentsMdText.split(/\r?\n/)) {
    const fence = updateFenceState(line, openFence);
    openFence = fence.openFence;
    if (fence.handled || openFence) continue;
    const m = line.match(/^\|\s*`(flowy-[a-z0-9-]+)`\s*\|/);
    if (m) crates.add(m[1]);
  }
  return crates;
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

function isAllowedFullCoverageJobIf(expr) {
  if (!expr) return true;
  const inner = unwrapActionsExpr(expr);
  if (!inner) return false;
  return /^!cancelled\(\)\s*&&\s*needs\.source-contracts\.outputs\.run_windows_(?:core|ui_foundation|ui_app)\s*!=\s*['"]false['"]$/.test(inner);
}

function isAllowedFullMatrixStepIf(expr) {
  if (!expr) return true;
  const inner = unwrapActionsExpr(expr);
  if (!inner) return false;
  return (
    /^needs\.source-contracts\.outputs\.full_matrix\s*(?:!=\s*['"]false['"]|==\s*['"]true['"])$/.test(inner)
    || /^(?:['"]false['"]\s*!=|['"]true['"]\s*==)\s*needs\.source-contracts\.outputs\.full_matrix$/.test(inner)
  );
}

function extractJobRunScripts(workflowYmlText, targetJobs) {
  const scripts = [];
  let inJobs = false, jobIndent = null, jobKeyIndent = null, currentJob = null, jobIfExpr = "";
  let stepsIndent = null, stepItemIndent = null, stepKeyIndent = null;
  let currentStep = null;
  let block = null;

  const flushBlock = () => {
    if (!block) return;
    if (block.collect && currentStep) {
      currentStep.scripts.push(block.folded ? foldYamlLines(block.lines) : block.lines.join("\n"));
    }
    block = null;
  };
  const flushStep = () => {
    flushBlock();
    if (!currentStep) return;
    if (
      currentJob
      && targetJobs.has(currentJob)
      && isAllowedFullCoverageJobIf(jobIfExpr)
      && isAllowedFullMatrixStepIf(currentStep.ifExpr)
    ) {
      scripts.push(...currentStep.scripts);
    }
    currentStep = null;
  };
  const openBlock = (parentIndent, ind, collect) => {
    const explicit = Number(ind[3] ?? ind[4] ?? 0);
    block = { parentIndent, contentIndent: explicit > 0 ? parentIndent + explicit : null, folded: ind[1] === ">", lines: [], collect };
  };
  const handleRunRhs = (parentIndent, rhs, collect) => {
    const ind = rhs.match(YAML_BLOCK_HEADER_RE);
    if (ind) openBlock(parentIndent, ind, collect);
    else if (collect && rhs && currentStep) currentStep.scripts.push(unquoteYamlScalar(rhs));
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
      currentStep.ifExpr = ifM[1].trim();
      maybeOpenNonRunBlock(keyIndent, text);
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
    if (!inJobs) { if (indent === 0 && /^jobs\s*:\s*(?:#.*)?$/.test(trimmed)) inJobs = true; continue; }
    if (indent === 0) break;

    if (jobIndent === null) jobIndent = indent;
    if (indent === jobIndent) {
      flushStep();
      currentJob = trimmed.match(/^([A-Za-z0-9_-]+)\s*:\s*(?:#.*)?$/)?.[1] ?? null;
      jobKeyIndent = stepsIndent = stepItemIndent = stepKeyIndent = null;
      jobIfExpr = "";
      continue;
    }
    if (!currentJob) continue;
    if (jobKeyIndent === null) jobKeyIndent = indent;
    const collect = targetJobs.has(currentJob);

    if (stepsIndent !== null && (indent < stepsIndent || (indent === stepsIndent && !trimmed.startsWith("-")))) {
      flushStep();
      stepsIndent = stepItemIndent = stepKeyIndent = null;
    }
    if (stepsIndent === null) {
      if (indent === jobKeyIndent && /^steps\s*:\s*(?:#.*)?$/.test(trimmed)) {
        stepsIndent = indent;
      } else if (indent === jobKeyIndent && /^if\s*:/.test(trimmed)) {
        jobIfExpr = trimmed.slice(trimmed.indexOf(":") + 1).trim();
        maybeOpenNonRunBlock(indent, trimmed);
      } else {
        maybeOpenNonRunBlock(indent, trimmed);
      }
      continue;
    }

    const itemMatch = rawLine.match(/^( *)(-\s+)(.*)$/);
    if (itemMatch && (stepItemIndent === null || indent === stepItemIndent)) {
      flushStep();
      stepItemIndent = indent;
      stepKeyIndent = itemMatch[1].length + itemMatch[2].length;
      currentStep = { ifExpr: "", scripts: [] };
      handleStepKeyLine(stepKeyIndent, itemMatch[3].trim(), collect);
      continue;
    }
    if (stepKeyIndent !== null && indent === stepKeyIndent && currentStep) {
      handleStepKeyLine(indent, trimmed, collect);
      continue;
    }
    maybeOpenNonRunBlock(indent, trimmed);
  }
  flushStep();
  return scripts;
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
 * Verify 3-way consistency across `flowy18_wip/Cargo.toml` [workspace].members,
 * `flowy18_wip/AGENTS.md` crate table, and full-coverage CI jobs (`windows-core-agent`,
 * `windows-ui-foundation`, and `windows-ui-app`) in `.github/workflows/flowy18-ui.yml`.
 */
export function inspectCrateLedger(cargoTomlText, agentsMdText, workflowYmlText, ciExemptions = CI_CRATE_EXEMPTIONS) {
  const issues = [];
  const workspaceCrates = parseWorkspaceCrateMembers(cargoTomlText);
  if (workspaceCrates.size === 0) return ["Cargo.toml: failed to parse any crates/* members under [workspace]"];

  const agentsCrates = parseAgentsMdCrateTable(agentsMdText);
  for (const name of [...workspaceCrates].sort()) {
    if (!agentsCrates.has(name)) issues.push(`AGENTS.md: workspace crate '${name}' from Cargo.toml is missing from the crate table`);
  }
  for (const name of [...agentsCrates].sort()) {
    if (!workspaceCrates.has(name)) issues.push(`AGENTS.md: ghost crate '${name}' in crate table is not listed in Cargo.toml [workspace].members`);
  }

  const testedCrates = new Set(), clippyCrates = new Set();
  for (const script of extractJobRunScripts(workflowYmlText, CI_FULL_COVERAGE_JOBS)) {
    for (const cmd of lexShellCommands(script)) recordCargoCoverage(cmd, testedCrates, clippyCrates);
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

export function runChecks(root = defaultRoot) {
  const issues = [];
  const cratesRoot = join(root, "crates");
  for (const crate of ["flowy-ui", "flowy-library", "flowy-composer", "flowy-board", "flowy-app", "flowy-studio"]) {
    for (const { relPath, source } of collectCrateProductionSources(cratesRoot, crate)) {
      issues.push(...inspectScrollUsage(relPath, source));
    }
  }

  const mdFiles = [
    ...["AGENTS.md", "README.md", "DESIGN.md", "PRODUCT.md"]
      .map((name) => join(root, name))
      .filter((p) => existsSync(p)),
    ...collectFiles(join(root, "docs"), ".md"),
  ];
  for (const file of mdFiles) {
    const rel = relative(root, file).replaceAll("\\", "/");
    issues.push(...inspectMarkdownContent(rel, readFileSync(file), dirname(file), existsSync, root));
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
    ["AGENTS.md", join(root, "AGENTS.md")],
    [".github/workflows/flowy18-ui.yml", resolve(root, "..", ".github", "workflows", "flowy18-ui.yml")],
  ];
  const missingLedger = ledgerFiles.filter(([, p]) => !existsSync(p));
  if (missingLedger.length) {
    for (const [label] of missingLedger) issues.push(`${label}: required crate-ledger file is missing`);
  } else {
    const [cargoText, agentsText, workflowText] = ledgerFiles.map(([, p]) => readFileSync(p, "utf8"));
    issues.push(...inspectCrateLedger(cargoText, agentsText, workflowText));
    issues.push(...inspectDagPartitions(cargoText));
  }
  return issues;
}

export function selfTest() {
  let count = 0;
  const check = (fn) => { fn(); count++; };

  check(() => assert.deepEqual(inspectScrollUsage("flowy-ui/src/components/scroll.rs", "fn wrap() { div().overflow_y_scroll().scrollbar_width(px(10.0)); }"), []));
  check(() => assert.equal(inspectScrollUsage("flowy-app/src/app/shell/dock.rs", "fn list() { div().overflow_y_scroll(); }").length, 1));
  check(() => assert.equal(inspectScrollUsage("flowy-app/src/app/shell/dock.rs", "fn list() { div().scrollbar_width(px(6.0)); }").length, 1));
  check(() => assert.deepEqual(inspectScrollUsage("flowy-app/src/app/shell/dock.rs", "#[cfg(test)]\nmod tests {\n fn t() { div().overflow_y_scroll(); }\n}"), []));
  check(() => assert.deepEqual(inspectScrollUsage("flowy-ui/src/components/overlays/popover.rs", "fn a() { div().overflow_y_scroll(); }"), []));
  check(() => assert.equal(inspectScrollUsage("flowy-ui/src/components/overlays/popover.rs", "fn a() { div().overflow_y_scroll(); div().overflow_y_scroll(); }").length, 1));
  check(() => assert.equal(inspectScrollUsage("flowy-library/src/markdown/blocks.rs", "fn a() { div().overflow_x_scroll(); }").length, 1));

  // Verify out-of-line #[cfg(test)] mod files are skipped via shared rust-scan.mjs
  const testOnly = resolveTestOnlyPaths("demo", [
    { relPath: "demo/src/lib.rs", source: "mod prod;\n#[cfg(test)]\nmod scroll_tests;" },
    { relPath: "demo/src/prod.rs", source: "fn ok() {}" },
    { relPath: "demo/src/scroll_tests.rs", source: "fn t() { div().overflow_y_scroll(); }" },
  ]);
  check(() => assert.equal(testOnly.has("demo/src/scroll_tests.rs") && !testOnly.has("demo/src/prod.rs"), true));

  const memExists = (p) => p.endsWith("ok.md");
  check(() => assert.deepEqual(inspectMarkdownContent("docs/a.md", Buffer.from("# Title\n[link](./ok.md)\n", "utf8"), "/repo/docs", memExists), []));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from([0xef, 0xbb, 0xbf, 0x23]), "/repo/docs", memExists).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("line1\r\nline2\n", "utf8"), "/repo/docs", memExists).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("```rs\nfn a() {}\n", "utf8"), "/repo/docs", memExists).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("[bad](./missing.md)\n", "utf8"), "/repo/docs", memExists).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("[abs](D:/foo/bar.md)\n", "utf8"), "/repo/docs", memExists).length, 1));
  check(() => assert.deepEqual(inspectMarkdownContent("docs/a.md", Buffer.from("```\n[skip](./missing.md)\n```\n`[inline](./missing.md)`\n", "utf8"), "/repo/docs", memExists), []));

  const memRepoExists = (p) => p.replaceAll("\\", "/").endsWith("crates/flowy-ui/src/ok.rs");
  const mdCheck = (docRel, body, docDir = dirname(resolve("/repo", docRel))) =>
    inspectMarkdownContent(docRel, Buffer.from(body, "utf8"), docDir, memRepoExists, "/repo");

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

  // Crate ledger 3-way consistency & anti-fake-green CI fixtures
  const sampleCargo = `[workspace]\nresolver = "3"\nmembers = [\n  "crates/flowy-core",\n  "crates/flowy-agent",\n  "crates/flowy-ui",\n  "crates/flowy-studio",\n  "crates/flowy-mcp",\n  # "crates/flowy-commented",\n]\n[workspace.dependencies]\nmembers = ["crates/flowy-ghost"]`;
  const sampleAgents = `| Crate | Role | API |\n| --- | --- | --- |\n| \`flowy-core\` | core | atomic |\n| \`flowy-agent\` | agent | handle |\n| \`flowy-ui\` | ui | theme |\n| \`flowy-studio\` | studio | panel |\n| \`flowy-mcp\` | mcp | client |`;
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
  const ledger = (wf = sampleWorkflow, agents = sampleAgents, exempt = new Set(["flowy-mcp"])) =>
    inspectCrateLedger(sampleCargo, agents, wf, exempt);

  check(() => assert.deepEqual(ledger(), [], "aligned ledger with |2-, folded >, \\ continuation, cargo nextest run, --package=/-p=, comments passes"));
  check(() => assert.match(ledger(sampleWorkflow, sampleAgents.replace("| `flowy-ui` | ui | theme |\n", ""))[0] ?? "", /AGENTS\.md: workspace crate 'flowy-ui'.*missing/));
  check(() => assert.match(ledger(sampleWorkflow, `${sampleAgents}\n| \`flowy-ghost\` | g | n |`)[0] ?? "", /AGENTS\.md: ghost crate 'flowy-ghost'/));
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
  check(() => assert.equal(ledger(sampleWorkflow, sampleAgents, new Set()).length, 2, "commented-out commands cannot satisfy coverage"));
  check(() => assert.match(ledger(sampleWorkflow, sampleAgents, new Set(["flowy-mcp", "flowy-ui"]))[0] ?? "", /stale exemption 'flowy-ui'/));
  check(() => assert.match(ledger(sampleWorkflow, sampleAgents, new Set(["flowy-mcp", "flowy-nonexistent"]))[0] ?? "", /'flowy-nonexistent' does not exist/));
  check(() => assert.equal(CI_CRATE_EXEMPTIONS.size, 0, "CI_CRATE_EXEMPTIONS must stay permanently empty"));

  // Full-matrix fail-closed allowlist checks: only unconditional or explicit full-matrix / job-gate expressions satisfy coverage
  check(() => assert.deepEqual(
    ledger(
      sampleWorkflow
        .replace("  windows-ui-app:\n", "  windows-ui-app:\n    if: ${{ !cancelled() && needs.source-contracts.outputs.run_windows_ui_app != 'false' }}\n")
        .replace("      - name: Studio nextest and clippy", "      - name: Studio nextest and clippy\n        if: ${{ needs.source-contracts.outputs.full_matrix != 'false' }}"),
    ),
    [],
    "allowlisted job gate + full_matrix != 'false' step satisfies full-matrix coverage",
  ));
  for (const badJobIf of [
    "false",
    "${{ !true }}",
    "${{ github.ref != 'refs/heads/main' }}",
    ">\n      false",
  ]) {
    check(() => assert.match(
      ledger(sampleWorkflow.replace("  windows-ui-app:\n", `  windows-ui-app:\n    if: ${badJobIf}\n`)).join("\n"),
      /'flowy-studio' is missing full cargo test/,
      `job if (${badJobIf}) must be rejected`,
    ));
  }
  for (const badStepIf of [
    "${{ needs.source-contracts.outputs.full_matrix == 'false' }}",
    "${{ needs.source-contracts.outputs.full_matrix != 'true' }}",
    "${{ 'false' == needs.source-contracts.outputs.full_matrix }}",
    "${{ github.ref != 'refs/heads/main' }}",
    "${{ github.event_name == 'pull_request' }}",
    "${{ !true }}",
    ">\n          false",
  ]) {
    check(() => assert.match(
      ledger(sampleWorkflow.replace("      - name: Studio nextest and clippy", `      - name: Studio nextest and clippy\n        if: ${badStepIf}`)).join("\n"),
      /'flowy-studio' is missing full cargo test/,
      `step if (${badStepIf}) must be rejected`,
    ));
  }
  check(() => assert.match(
    ledger(sampleWorkflow.replace("          cargo clippy -p flowy-studio --all-targets --locked -- -D warnings", "          cargo clippy -p flowy-studio --all-targets --locked -- -D warnings\n        if: ${{ needs.source-contracts.outputs.full_matrix != 'true' }}")).join("\n"),
    /'flowy-studio' is missing --all-targets cargo clippy/,
  ));
  const fullSampleSet = new Set(["flowy-core", "flowy-agent", "flowy-ui", "flowy-studio", "flowy-mcp"]);
  check(() => assert.deepEqual(inspectDagPartitions(sampleCargo, fullSampleSet, fullSampleSet), []));
  check(() => assert.match(inspectDagPartitions(sampleCargo, new Set(["flowy-core", "flowy-agent", "flowy-ui", "flowy-studio"]), fullSampleSet)[0] ?? "", /'flowy-mcp' is missing from Windows JOB_PARTITIONS/));
  check(() => assert.match(inspectDagPartitions(sampleCargo, fullSampleSet, new Set(["flowy-core", "flowy-agent", "flowy-ui", "flowy-studio"]))[0] ?? "", /'flowy-mcp' is missing from Linux JOB_PARTITIONS/));
  check(() => assert.match(inspectDagPartitions(sampleCargo, new Set([...fullSampleSet, "flowy-ghost"]), fullSampleSet)[0] ?? "", /ghost crate 'flowy-ghost'/));

  check(() => assert.deepEqual(inspectLocaleNaming("zh-CN.json", { "a11y.scroll_dock": "导航滚动区" }), []));
  check(() => assert.equal(inspectLocaleNaming("zh-CN.json", { "a11y.scrollDock": "bad" }).length, 1));
  console.log(`Flowy 1.8 docs & scroll scanner: ${count} fixture assertions passed`);
}

const invokedPath = process.argv[1] ? resolve(process.argv[1]) : "";
if (import.meta.main || invokedPath === fileURLToPath(import.meta.url)) {
  if (process.argv.includes("--self-test")) {
    selfTest();
  } else {
    const issues = runChecks();
    if (issues.length) {
      console.error(issues.join("\n"));
      process.exitCode = 1;
    } else {
      console.log("Flowy 1.8 docs, ScrollArea, and a11y contracts passed");
    }
  }
}
