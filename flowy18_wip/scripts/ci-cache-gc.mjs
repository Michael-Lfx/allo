#!/usr/bin/env node
/**
 * Prune superseded GitHub Actions Rust caches for Flowy 1.8 on `main`,
 * keeping strictly the newest entry per Flowy 1.8 cache prefix so the
 * repository stays comfortably below GitHub's 10 GiB cache ceiling even when
 * `Cargo.toml` or `Cargo.lock` rotates the Swatinem/rust-cache hash.
 *
 * Safety invariants:
 *   1. Strict prefix allowlist: ONLY touches the 7 `v0-rust-flowy18-*` keys
 *      owned by `.github/workflows/flowy18-ui.yml`. Never touches root
 *      `v0-rust-ci-linux-check-*`, `bun-*`, or unknown caches.
 *   2. Fail-closed per prefix: if any matched entry has an unparseable
 *      timestamp or non-integer id, that entire prefix group is skipped.
 *   3. Always retains the newest 1 cache entry per matched prefix.
 *
 * Usage:
 *   node flowy18_wip/scripts/ci-cache-gc.mjs --self-test
 *   node flowy18_wip/scripts/ci-cache-gc.mjs --dry-run
 *   node flowy18_wip/scripts/ci-cache-gc.mjs --apply
 */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(scriptDir, "..", "..");

export const FLOWY18_CACHE_PREFIXES = [
  "v0-rust-flowy18-linux-core-",
  "v0-rust-flowy18-linux-ui-",
  "v0-rust-flowy18-linux-sandbox-",
  "v0-rust-flowy18-macos-sandbox-",
  "v0-rust-flowy18-windows-core-",
  "v0-rust-flowy18-windows-ui-foundation-",
  "v0-rust-flowy18-windows-ui-app-",
];

function matchPrefix(key, prefixes) {
  if (typeof key !== "string") return null;
  for (const prefix of prefixes) {
    if (key.startsWith(prefix)) return prefix;
  }
  return null;
}

function normalizeEntry(raw) {
  const id = raw?.id;
  const key = raw?.key;
  const ref = raw?.ref;
  const createdAt = raw?.created_at ?? raw?.createdAt;
  const sizeBytes = raw?.size_in_bytes ?? raw?.sizeInBytes ?? 0;
  const parsedTime = typeof createdAt === "string" ? Date.parse(createdAt) : Number.NaN;
  const valid =
    Number.isSafeInteger(id) &&
    id > 0 &&
    typeof key === "string" &&
    ref === "refs/heads/main" &&
    Number.isFinite(parsedTime) &&
    typeof sizeBytes === "number" &&
    sizeBytes >= 0;
  return { id, key, ref, createdAt, parsedTime, sizeBytes, valid };
}

/**
 * Pure cache pruning planner. Only considers `ref === "refs/heads/main"`
 * entries matching the 7 Flowy 1.8 prefixes, deduplicates identical IDs across
 * offset-paginated responses (failing closed on conflicting metadata for the
 * same ID), keeps the newest entry per prefix (`createdAt` desc, then `id`
 * desc), and marks older superseded entries for deletion.
 */
export function planCachePrune(rawEntries, prefixes = FLOWY18_CACHE_PREFIXES) {
  const groups = new Map(prefixes.map((p) => [p, []]));
  const untouched = [];

  for (const raw of rawEntries ?? []) {
    const prefix = raw?.ref === "refs/heads/main" ? matchPrefix(raw?.key, prefixes) : null;
    if (!prefix) {
      untouched.push(raw);
      continue;
    }
    groups.get(prefix).push(normalizeEntry(raw));
  }

  const kept = [];
  const toDelete = [];
  const skippedPrefixes = [];

  for (const [prefix, entries] of groups.entries()) {
    if (entries.length === 0) continue;
    if (entries.some((e) => !e.valid)) {
      skippedPrefixes.push(prefix);
      kept.push(...entries);
      continue;
    }
    // Deduplicate identical cache IDs caused by GitHub offset pagination drift;
    // fail closed for the prefix if the same ID carries conflicting metadata.
    const byId = new Map();
    let conflict = false;
    for (const entry of entries) {
      const prev = byId.get(entry.id);
      if (prev) {
        if (prev.key !== entry.key || prev.createdAt !== entry.createdAt) {
          conflict = true;
          break;
        }
        continue;
      }
      byId.set(entry.id, entry);
    }
    if (conflict) {
      skippedPrefixes.push(prefix);
      kept.push(...entries);
      continue;
    }
    const unique = [...byId.values()];
    unique.sort((a, b) => (b.parsedTime - a.parsedTime) || (b.id - a.id));
    kept.push(unique[0]);
    for (let i = 1; i < unique.length; i++) {
      toDelete.push(unique[i]);
    }
  }

  const freedBytes = toDelete.reduce((sum, e) => sum + e.sizeBytes, 0);
  const keptBytes = kept.reduce((sum, e) => sum + e.sizeBytes, 0);
  return { kept, toDelete, untouched, skippedPrefixes, freedBytes, keptBytes };
}

export function extractWorkflowFlowy18SharedKeys(workflowYmlText) {
  const keys = new Set();
  for (const match of workflowYmlText.matchAll(/^\s*shared-key:\s*(.+?)\s*(?:#.*)?$/gm)) {
    const raw = match[1].trim();
    const unquoted =
      (raw.startsWith('"') && raw.endsWith('"')) || (raw.startsWith("'") && raw.endsWith("'"))
        ? raw.slice(1, -1)
        : raw;
    keys.add(unquoted);
  }
  return [...keys].sort();
}

function stripYamlInlineComment(value) {
  let quote = null;
  for (let i = 0; i < value.length; i++) {
    const ch = value[i];
    if (quote) {
      if (ch === quote) {
        if (quote === "'" && value[i + 1] === "'") {
          i++;
        } else if (quote === '"' && value[i - 1] === "\\") {
          continue;
        } else {
          quote = null;
        }
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (ch === "#" && (i === 0 || /\s/.test(value[i - 1]))) {
      return value.slice(0, i).trim();
    }
  }
  return value.trim();
}

function unquoteYamlScalar(raw) {
  const cleaned = stripYamlInlineComment(raw);
  if (cleaned.length >= 2 && cleaned.startsWith('"') && cleaned.endsWith('"')) {
    return cleaned.slice(1, -1);
  }
  if (cleaned.length >= 2 && cleaned.startsWith("'") && cleaned.endsWith("'")) {
    return cleaned.slice(1, -1).replace(/''/g, "'");
  }
  return cleaned;
}

/**
 * Parse one direct child mapping section (`env:` or `with:`) of a GitHub
 * Actions step block, supporting single-line values, quoted scalars, and YAML
 * multiline block scalars (`|` / `>` / `|-` / `>-`).
 */
function parseStepYamlSection(stepLines, stepIndent, sectionName) {
  const map = new Map();
  let propIndent = null;
  for (let i = 0; i < stepLines.length; i++) {
    const line = stepLines[i];
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const indent = line.match(/^(\s*)/)[1].length;
    if (i === 0 && /^\s*-\s+/.test(line)) {
      const mFirst = line.match(/^(\s*-\s+)/);
      propIndent = mFirst[1].length;
      continue;
    }
    if (propIndent === null && indent > stepIndent) {
      propIndent = indent;
    }
    if (propIndent === null || indent !== propIndent) continue;
    const secMatch = line.match(
      new RegExp(`^\\s*(?:(["'])${sectionName}\\1|${sectionName})\\s*:\\s*(?:#.*)?$`),
    );
    if (!secMatch) continue;

    let j = i + 1;
    let entryIndent = null;
    while (j < stepLines.length) {
      const cur = stepLines[j];
      const curTrim = cur.trim();
      if (!curTrim || curTrim.startsWith("#")) {
        j++;
        continue;
      }
      const curIndent = cur.match(/^(\s*)/)[1].length;
      if (curIndent <= propIndent) break;
      if (entryIndent === null) entryIndent = curIndent;
      if (curIndent !== entryIndent) {
        j++;
        continue;
      }
      const kv = cur.match(/^\s*(?:(["'])([A-Za-z0-9_.-]+)\1|([A-Za-z0-9_.-]+))\s*:\s*(.*)$/);
      if (!kv) {
        j++;
        continue;
      }
      const key = kv[2] ?? kv[3];
      const rawRest = stripYamlInlineComment(kv[4]);
      if (/^[|>][+-]?\d*$/.test(rawRest)) {
        const blockLines = [];
        j++;
        while (j < stepLines.length) {
          const bLine = stepLines[j];
          const bTrim = bLine.trim();
          if (!bTrim) {
            blockLines.push("");
            j++;
            continue;
          }
          const bIndent = bLine.match(/^(\s*)/)[1].length;
          if (bIndent <= entryIndent) break;
          blockLines.push(bTrim);
          j++;
        }
        map.set(key, blockLines.join("\n").trim());
        continue;
      }
      map.set(key, unquoteYamlScalar(rawRest));
      j++;
    }
    break;
  }
  return map;
}

export const REQUIRED_FLOWY18_MANIFEST_GLOBS = [
  "flowy18_wip/Cargo.toml",
  "flowy18_wip/patches/*/Cargo.toml",
  "flowy18_wip/patches/*/src/**",
];
const FLOWY18_WORKSPACES_VALUE = "flowy18_wip -> build.noindex";

function extractHashFilesGlobs(expr) {
  const m = expr.match(/^\$\{\{\s*hashFiles\(([^)]*)\)\s*\}\}$/);
  if (!m) return null;
  const globs = new Set();
  const argsBody = m[1].trim();
  if (!argsBody) return globs;
  for (const part of argsBody.split(",")) {
    const token = part.trim();
    const q = token.match(/^(['"])([^'"]+)\1$/);
    if (!q) return null;
    globs.add(q[2]);
  }
  return globs;
}

/**
 * Audit every `Swatinem/rust-cache` step block in a workflow YAML document.
 *
 * Two rule layers:
 *   - Common repo rules (`profile: "common"` and `"flowy18"`):
 *     1. `with.save-if` restricts cache writes strictly to `refs/heads/main`.
 *     2. `with.cache-on-failure` must not be enabled (absent or `false`).
 *   - Flowy 1.8-specific rules (`profile: "flowy18"`, default for backward compat):
 *     3. `env.FLOWY18_WORKSPACE_MANIFEST_HASH` hashes all 3 required workspace
 *        and local patch globs via `hashFiles(...)`.
 *     4. `with.env-vars` includes `FLOWY18_WORKSPACE_MANIFEST_HASH`.
 *     5. `with.workspaces` equals `"flowy18_wip -> build.noindex"`.
 */
export function auditWorkflowRustCacheBlocks(workflowYmlText, { profile = "flowy18" } = {}) {
  if (profile !== "common" && profile !== "flowy18") {
    throw new Error(`Unsupported rust-cache audit profile: ${profile}`);
  }
  const lines = workflowYmlText.split(/\r?\n/);
  const blocks = [];
  for (let i = 0; i < lines.length; i++) {
    const m = lines[i].match(
      /^(\s*)(-\s+)?uses:\s*["']?Swatinem\/rust-cache@[^\s#"']+["']?\s*(?:#.*)?$/i,
    );
    if (!m) continue;
    const isListStart = Boolean(m[2]);
    let start = i;
    let stepIndent = m[1].length;
    if (!isListStart) {
      for (let j = i - 1; j >= 0; j--) {
        const trimmed = lines[j].trim();
        if (!trimmed || trimmed.startsWith("#")) continue;
        const item = lines[j].match(/^(\s*)-\s+/);
        if (item && item[1].length < m[1].length) {
          start = j;
          stepIndent = item[1].length;
          break;
        }
        const curIndent = lines[j].match(/^(\s*)/)[1].length;
        if (curIndent < m[1].length) break;
      }
    }
    let end = i + 1;
    while (end < lines.length) {
      const trimmed = lines[end].trim();
      if (!trimmed || trimmed.startsWith("#")) {
        end++;
        continue;
      }
      const curIndent = lines[end].match(/^(\s*)/)[1].length;
      if (curIndent <= stepIndent) break;
      end++;
    }
    blocks.push({ line: start + 1, stepIndent, stepLines: lines.slice(start, end) });
  }

  const sharedKeys = [];
  const errors = [];
  for (const block of blocks) {
    const envMap = parseStepYamlSection(block.stepLines, block.stepIndent, "env");
    const withMap = parseStepYamlSection(block.stepLines, block.stepIndent, "with");
    const key = withMap.get("shared-key") ?? `<line ${block.line}>`;
    if (withMap.has("shared-key")) sharedKeys.push(key);

    // Layer 1: Common repo workflow rules.
    const saveIfExpr = withMap.get("save-if") ?? "";
    const hasMainOnlySaveIf =
      /^\$\{\{\s*github\.ref\s*==\s*['"]refs\/heads\/main['"]\s*\}\}$/.test(saveIfExpr);
    if (!hasMainOnlySaveIf) {
      errors.push(`${key}: missing main-only with.save-if guard`);
    }

    const cacheOnFailure = withMap.get("cache-on-failure") ?? "";
    if (cacheOnFailure !== "" && cacheOnFailure.toLowerCase() !== "false") {
      errors.push(`${key}: with.cache-on-failure must not be enabled (got ${JSON.stringify(cacheOnFailure)})`);
    }

    // Layer 2: Flowy 1.8-specific rules.
    if (profile === "flowy18") {
      const manifestHashExpr = envMap.get("FLOWY18_WORKSPACE_MANIFEST_HASH") ?? "";
      const manifestGlobs = extractHashFilesGlobs(manifestHashExpr);
      if (!manifestGlobs) {
        errors.push(`${key}: missing env.FLOWY18_WORKSPACE_MANIFEST_HASH hashing Flowy 1.8 workspace/patch globs`);
      } else {
        const missingGlobs = REQUIRED_FLOWY18_MANIFEST_GLOBS.filter((g) => !manifestGlobs.has(g));
        if (missingGlobs.length > 0) {
          errors.push(
            `${key}: env.FLOWY18_WORKSPACE_MANIFEST_HASH missing required glob(s): ${missingGlobs.join(", ")}`,
          );
        }
      }

      const envVarsRaw = withMap.get("env-vars") ?? "";
      const envVarsTokens = envVarsRaw.split(/[\s,]+/).filter(Boolean);
      if (!envVarsTokens.includes("FLOWY18_WORKSPACE_MANIFEST_HASH")) {
        errors.push(`${key}: missing FLOWY18_WORKSPACE_MANIFEST_HASH in with.env-vars`);
      }

      const workspacesVal = withMap.get("workspaces") ?? "";
      if (workspacesVal !== FLOWY18_WORKSPACES_VALUE) {
        errors.push(`${key}: with.workspaces must be "${FLOWY18_WORKSPACES_VALUE}"`);
      }
    }
  }
  return { count: blocks.length, sharedKeys: sharedKeys.sort(), errors };
}

const ALLOWED_TAG_ONLY_PUSH_SUBKEYS = new Set(["tags", "paths", "paths-ignore"]);

function hasNonEmptyTagPattern(tagsBlock) {
  if (!tagsBlock) return false;
  if (tagsBlock.inline) {
    if (tagsBlock.items.length > 0) return false;
    const flow = tagsBlock.inline.match(/^\[(.*)\]$/);
    if (flow) {
      const inner = flow[1].trim();
      if (!inner) return false;
      const parts = inner.split(",").map((part) => unquoteYamlScalar(part.trim()));
      return parts.length > 0 && parts.every((p) => p.length > 0 && p !== "null" && p !== "~");
    }
    const scalar = unquoteYamlScalar(tagsBlock.inline);
    return Boolean(
      scalar &&
        scalar !== "null" &&
        scalar !== "~" &&
        !scalar.startsWith("{") &&
        !scalar.startsWith("["),
    );
  }
  return (
    tagsBlock.items.length > 0 &&
    tagsBlock.items.every((item) => item.length > 0 && item !== "null" && item !== "~")
  );
}

/**
 * Return true ONLY when a workflow's top-level `on:` trigger explicitly runs
 * solely on non-empty tag pushes (`push.tags` with optional `paths`/`paths-ignore`)
 * plus optional `workflow_dispatch` (e.g. `release-modelscope.yml`). Any PR/branch,
 * duplicate `on:` or event key, mis-indented key, unparseable line, unknown `push:`
 * sub-key, or empty `tags:` fails closed (returns false -> audited).
 */
export function isTagOnlyReleaseWorkflow(workflowYmlText) {
  const lines = workflowYmlText.split(/\r?\n/);
  let onLineIdx = -1;
  let onInline = "";
  let onCount = 0;
  for (let i = 0; i < lines.length; i++) {
    const m = lines[i].match(/^(?:(["'])on\1|on)\s*:\s*(.*)$/);
    if (m) {
      onCount++;
      if (onCount > 1) return false;
      onLineIdx = i;
      onInline = stripYamlInlineComment(m[2]);
    }
  }
  if (onCount !== 1 || onLineIdx === -1 || onInline) return false;

  const eventBlocks = new Map();
  let eventIndent = null;
  let currentEvent = null;
  for (let i = onLineIdx + 1; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const indent = line.match(/^(\s*)/)[1].length;
    if (indent === 0) break;
    if (eventIndent === null) eventIndent = indent;
    if (indent < eventIndent) return false;
    if (indent === eventIndent) {
      const kv = line.match(/^\s*(?:(["'])([A-Za-z0-9_-]+)\1|([A-Za-z0-9_-]+))\s*:\s*(.*)$/);
      if (!kv) return false;
      currentEvent = kv[2] ?? kv[3];
      if (eventBlocks.has(currentEvent)) return false;
      eventBlocks.set(currentEvent, { inline: stripYamlInlineComment(kv[4]), subLines: [] });
      continue;
    }
    if (!currentEvent) return false;
    eventBlocks.get(currentEvent).subLines.push(line);
  }

  if (eventBlocks.size === 0) return false;
  for (const eventName of eventBlocks.keys()) {
    if (eventName !== "push" && eventName !== "workflow_dispatch") return false;
  }
  const pushBlock = eventBlocks.get("push");
  if (!pushBlock || pushBlock.inline) return false;

  const subKeyBlocks = new Map();
  let subIndent = null;
  let currentSubKey = null;
  for (const sub of pushBlock.subLines) {
    const indent = sub.match(/^(\s*)/)[1].length;
    const seq = sub.match(/^\s*-\s*(.*)$/);
    if (seq) {
      if (!currentSubKey || subIndent === null || indent < subIndent) return false;
      subKeyBlocks.get(currentSubKey).items.push(unquoteYamlScalar(seq[1]));
      continue;
    }
    if (subIndent === null) subIndent = indent;
    if (indent !== subIndent) return false;
    const kv = sub.match(/^\s*(?:(["'])([A-Za-z0-9_-]+)\1|([A-Za-z0-9_-]+))\s*:\s*(.*)$/);
    if (!kv) return false;
    const subKey = kv[2] ?? kv[3];
    if (!ALLOWED_TAG_ONLY_PUSH_SUBKEYS.has(subKey) || subKeyBlocks.has(subKey)) return false;
    subKeyBlocks.set(subKey, { inline: stripYamlInlineComment(kv[4]), items: [] });
    currentSubKey = subKey;
  }

  return hasNonEmptyTagPattern(subKeyBlocks.get("tags"));
}

/**
 * Scan every `.github/workflows/*.yml` / `.yaml` file in `rootDir`, enforcing
 * common rust-cache rules on all non-tag-only workflows (including `ci.yml`)
 * and both common + Flowy 1.8-specific rules on `flowy18-ui.yml`.
 */
export function auditRepoWorkflowRustCaches(rootDir = repoRoot) {
  const workflowsDir = resolve(rootDir, ".github", "workflows");
  const files = readdirSync(workflowsDir)
    .filter((name) => name.endsWith(".yml") || name.endsWith(".yaml"))
    .sort();
  const audited = [];
  const skippedTagOnly = [];
  const errors = [];

  for (const file of files) {
    const text = readFileSync(resolve(workflowsDir, file), "utf8");
    const isFlowy18 = file === "flowy18-ui.yml";
    if (!isFlowy18 && isTagOnlyReleaseWorkflow(text)) {
      skippedTagOnly.push(file);
      continue;
    }
    const profile = isFlowy18 ? "flowy18" : "common";
    const result = auditWorkflowRustCacheBlocks(text, { profile });
    if (result.count === 0 && !isFlowy18) continue;
    audited.push({ file, profile, count: result.count, sharedKeys: result.sharedKeys });
    for (const err of result.errors) {
      errors.push(`${file}: ${err}`);
    }
  }
  return { audited, skippedTagOnly, errors };
}

function resolveRepoSlug() {
  if (process.env.GITHUB_REPOSITORY) return process.env.GITHUB_REPOSITORY;
  return execFileSync("gh", ["repo", "view", "--json", "nameWithOwner", "-q", ".nameWithOwner"], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();
}

function listAllCaches(repo) {
  const raw = execFileSync(
    "gh",
    ["api", "--paginate", "--slurp", `/repos/${repo}/actions/caches?per_page=100&ref=refs/heads/main`],
    { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
  );
  const pages = JSON.parse(raw);
  const all = [];
  for (const page of pages) {
    if (Array.isArray(page?.actions_caches)) {
      all.push(...page.actions_caches);
    }
  }
  return all;
}

function formatMiB(bytes) {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function runLive(apply) {
  const repo = resolveRepoSlug();
  if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) {
    throw new Error(`Invalid repository slug: ${repo}`);
  }
  const entries = listAllCaches(repo);
  const plan = planCachePrune(entries);
  const totalBefore = entries.reduce((sum, e) => sum + (e?.size_in_bytes ?? 0), 0);

  console.log(
    `[ci-cache-gc] repo=${repo} scanned=${entries.length} total=${formatMiB(totalBefore)} ` +
      `keep_flowy18=${plan.kept.length} (${formatMiB(plan.keptBytes)}) ` +
      `delete=${plan.toDelete.length} (${formatMiB(plan.freedBytes)}) untouched=${plan.untouched.length}`,
  );
  if (plan.skippedPrefixes.length > 0) {
    console.warn(`[ci-cache-gc] skipped invalid prefixes (fail-closed): ${plan.skippedPrefixes.join(", ")}`);
  }

  let deleted = 0;
  let deletedBytes = 0;
  let alreadyGone = 0;
  let errors = 0;

  for (const entry of plan.toDelete) {
    if (!apply) {
      console.log(`[ci-cache-gc][dry-run] would delete id=${entry.id} (${formatMiB(entry.sizeBytes)}) ${entry.key}`);
      continue;
    }
    try {
      execFileSync("gh", ["api", "-X", "DELETE", `/repos/${repo}/actions/caches/${entry.id}`], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
      deleted++;
      deletedBytes += entry.sizeBytes;
      console.log(`[ci-cache-gc] deleted id=${entry.id} (${formatMiB(entry.sizeBytes)}) ${entry.key}`);
    } catch (err) {
      const stderr = String(err?.stderr ?? err?.message ?? "");
      if (/\bHTTP 404\b|Not Found/.test(stderr)) {
        alreadyGone++;
        console.log(`[ci-cache-gc] already evicted id=${entry.id} ${entry.key}`);
      } else {
        errors++;
        console.error(`[ci-cache-gc] failed deleting id=${entry.id} ${entry.key}: ${stderr.trim()}`);
      }
    }
  }

  if (apply) {
    console.log(
      `[ci-cache-gc] done: deleted=${deleted} already_gone=${alreadyGone} errors=${errors} ` +
        `freed=${formatMiB(deletedBytes)}`,
    );
    if (errors > 0) {
      process.exitCode = 1;
    }
  }
}

function selfTest() {
  let assertions = 0;
  const check = (fn) => {
    fn();
    assertions++;
  };

  const MAIN = "refs/heads/main";

  // 1. Keep newest 1 per Flowy 1.8 prefix on refs/heads/main; never touch root/bun/unknown/PR refs.
  const sample = [
    { id: 100, ref: MAIN, key: "v0-rust-ci-linux-check-Linux-x64-13815b5e-3799f466", created_at: "2026-12-09T00:00:00Z", size_in_bytes: 900_000_000 },
    { id: 101, ref: MAIN, key: "bun-68bqnNjVR1ckwhD0nFe5oJmGfoU=", created_at: "2026-12-06T00:00:00Z", size_in_bytes: 36_000_000 },
    { id: 102, ref: MAIN, key: "v0-rust-flowy18-windows-ui-Windows_NT-x64-old", created_at: "2026-12-08T00:00:00Z", size_in_bytes: 2_000_000_000 },
    { id: 201, ref: MAIN, key: "v0-rust-flowy18-windows-ui-app-Windows_NT-x64-51ec7d54-c27f5df7", created_at: "2026-12-11T05:00:00Z", size_in_bytes: 1_100_000_000 },
    { id: 202, ref: MAIN, key: "v0-rust-flowy18-windows-ui-app-Windows_NT-x64-51ec7d54-539e41b2", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 1_100_000_000 },
    { id: 203, ref: MAIN, key: "v0-rust-flowy18-windows-ui-app-Windows_NT-x64-51ec7d54-bf35298e", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 1_100_000_000 },
    { id: 204, ref: "refs/pull/999/merge", key: "v0-rust-flowy18-windows-ui-app-Windows_NT-x64-51ec7d54-pr999", created_at: "2026-12-11T09:00:00Z", size_in_bytes: 1_100_000_000 },
    { id: 301, ref: MAIN, key: "v0-rust-flowy18-windows-ui-foundation-Windows_NT-x64-51ec7d54-539e41b2", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 1_200_000_000 },
    { id: 302, ref: MAIN, key: "v0-rust-flowy18-windows-ui-foundation-Windows_NT-x64-51ec7d54-bf35298e", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 1_200_000_000 },
    { id: 401, ref: MAIN, key: "v0-rust-flowy18-linux-ui-Linux-x64-96d943ea-bf35298e", created_at: "2026-12-11T08:10:00Z", size_in_bytes: 800_000_000 },
    { id: 402, key: "v0-rust-flowy18-linux-ui-Linux-x64-missing-ref", created_at: "2026-12-11T09:10:00Z", size_in_bytes: 800_000_000 },
  ];
  const p1 = planCachePrune(sample);
  check(() => assert.deepEqual(p1.toDelete.map((e) => e.id).sort((a, b) => a - b), [201, 202, 301]));
  check(() => assert.deepEqual(p1.kept.map((e) => e.id).sort((a, b) => a - b), [203, 302, 401]));
  check(() => assert.deepEqual(p1.untouched.map((e) => e.id).sort((a, b) => a - b), [100, 101, 102, 204, 402]));
  check(() => assert.equal(p1.freedBytes, 3_400_000_000));
  check(() => assert.deepEqual(p1.skippedPrefixes, []));

  // 2. Tie-break equal timestamps by higher id; camelCase support.
  const p2 = planCachePrune([
    { id: 500, ref: MAIN, key: "v0-rust-flowy18-macos-sandbox-Darwin-arm64-a", createdAt: "2026-12-11T08:00:00Z", sizeInBytes: 400 },
    { id: 505, ref: MAIN, key: "v0-rust-flowy18-macos-sandbox-Darwin-arm64-b", createdAt: "2026-12-11T08:00:00Z", sizeInBytes: 400 },
  ]);
  check(() => assert.deepEqual(p2.kept.map((e) => e.id), [505]));
  check(() => assert.deepEqual(p2.toDelete.map((e) => e.id), [500]));

  // 3. Fail-closed on invalid timestamp or non-integer/non-positive id inside a matched prefix.
  const p3 = planCachePrune([
    { id: 601, ref: MAIN, key: "v0-rust-flowy18-linux-core-a", created_at: "not-a-date", size_in_bytes: 10 },
    { id: 602, ref: MAIN, key: "v0-rust-flowy18-linux-core-b", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 10 },
    { id: "603", ref: MAIN, key: "v0-rust-flowy18-windows-core-a", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 10 },
    { id: 604, ref: MAIN, key: "v0-rust-flowy18-windows-core-b", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 10 },
    { id: 701, ref: MAIN, key: "v0-rust-flowy18-linux-sandbox-a", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 10 },
    { id: 702, ref: MAIN, key: "v0-rust-flowy18-linux-sandbox-b", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 10 },
  ]);
  check(() => assert.deepEqual(p3.skippedPrefixes.sort(), ["v0-rust-flowy18-linux-core-", "v0-rust-flowy18-windows-core-"]));
  check(() => assert.deepEqual(p3.toDelete.map((e) => e.id), [701]));

  // 4. Offset-pagination boundary drift: duplicate newest ID must never be queued for deletion; conflicting duplicate ID fails closed.
  const p4 = planCachePrune([
    { id: 801, ref: MAIN, key: "v0-rust-flowy18-linux-ui-a", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 100 },
    { id: 801, ref: MAIN, key: "v0-rust-flowy18-linux-ui-a", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 100 },
    { id: 802, ref: MAIN, key: "v0-rust-flowy18-macos-sandbox-a", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 100 },
    { id: 802, ref: MAIN, key: "v0-rust-flowy18-macos-sandbox-b", created_at: "2026-12-11T08:00:00Z", size_in_bytes: 100 },
  ]);
  check(() => assert.deepEqual(p4.kept.filter((e) => e.id === 801).map((e) => e.id), [801]));
  check(() => assert.deepEqual(p4.toDelete, []));
  check(() => assert.deepEqual(p4.skippedPrefixes, ["v0-rust-flowy18-macos-sandbox-"]));

  // 5. Empty input is safe.
  const p5 = planCachePrune([]);
  check(() => assert.equal(p5.toDelete.length, 0));
  check(() => assert.equal(p5.kept.length, 0));

  // 6. Anti-drift contract: FLOWY18_CACHE_PREFIXES must match every shared-key in flowy18-ui.yml 1-to-1 (incl. quoted/commented keys).
  check(() => assert.deepEqual(extractWorkflowFlowy18SharedKeys('  shared-key: "flowy18-a" # note\n  shared-key: \'flowy18-b\'\n'), ["flowy18-a", "flowy18-b"]));
  const workflowText = readFileSync(resolve(repoRoot, ".github", "workflows", "flowy18-ui.yml"), "utf8");
  const workflowKeys = extractWorkflowFlowy18SharedKeys(workflowText);
  const expectedPrefixes = workflowKeys.map((k) => `v0-rust-${k}-`).sort();
  const declaredPrefixes = [...FLOWY18_CACHE_PREFIXES].sort();
  check(() => assert.deepEqual(declaredPrefixes, expectedPrefixes, "FLOWY18_CACHE_PREFIXES must match flowy18-ui.yml shared-keys 1-to-1"));

  // 7. Anti-regression contract: two-layer Swatinem/rust-cache audit
  //    (common repo rules vs Flowy 1.8-specific rules) across all real repo workflows.
  const workflowAudit = auditWorkflowRustCacheBlocks(workflowText);
  check(() => assert.equal(workflowAudit.count, FLOWY18_CACHE_PREFIXES.length));
  check(() => assert.deepEqual(workflowAudit.errors, []));

  const repoAudit = auditRepoWorkflowRustCaches(repoRoot);
  check(() => assert.deepEqual(repoAudit.errors, []));
  check(() => {
    const ciEntry = repoAudit.audited.find((a) => a.file === "ci.yml");
    assert.ok(ciEntry, "real repo audit must cover .github/workflows/ci.yml");
    assert.equal(ciEntry.profile, "common");
    assert.ok(ciEntry.count >= 2, "ci.yml should have at least 2 rust-cache blocks");
  });
  check(() => {
    const flowyEntry = repoAudit.audited.find((a) => a.file === "flowy18-ui.yml");
    assert.ok(flowyEntry, "real repo audit must cover .github/workflows/flowy18-ui.yml");
    assert.equal(flowyEntry.profile, "flowy18");
    assert.equal(flowyEntry.count, FLOWY18_CACHE_PREFIXES.length);
  });
  check(() => assert.deepEqual(repoAudit.skippedTagOnly, ["release-modelscope.yml"]));

  // 7a. Common repo rules: valid root ci.yml block (WITHOUT Flowy18 manifest hash) PASSES;
  //     missing save-if: main or enabling cache-on-failure: true FAILS.
  const validRootCiAudit = auditWorkflowRustCacheBlocks(
    `
      - uses: Swatinem/rust-cache@v2
        with:
          shared-key: ci-linux-check
          workspaces: ". -> build.noindex"
          save-if: \${{ github.ref == 'refs/heads/main' }}
          cache-on-failure: false
    `,
    { profile: "common" },
  );
  check(() => assert.equal(validRootCiAudit.count, 1));
  check(() => assert.deepEqual(validRootCiAudit.errors, []));

  const badRootCiMissingSaveIf = auditWorkflowRustCacheBlocks(
    `
      - uses: Swatinem/rust-cache@v2
        with:
          shared-key: ci-no-save-if
          workspaces: ". -> build.noindex"
    `,
    { profile: "common" },
  );
  check(() => assert.equal(badRootCiMissingSaveIf.count, 1));
  check(() => assert.equal(badRootCiMissingSaveIf.errors.length, 1));
  check(() => assert.match(badRootCiMissingSaveIf.errors[0], /save-if/));

  const badRootCiCacheOnFailure = auditWorkflowRustCacheBlocks(
    `
      - uses: Swatinem/rust-cache@v2
        with:
          shared-key: ci-cof-bare
          save-if: \${{ github.ref == 'refs/heads/main' }}
          cache-on-failure: true
      - uses: Swatinem/rust-cache@v2${"   "}
        with:
          shared-key: ci-cof-quoted-val
          save-if: \${{ github.ref == 'refs/heads/main' }}
          cache-on-failure: "True"
      - uses: Swatinem/rust-cache@v2
        with:
          shared-key: ci-cof-double-quoted-key
          save-if: \${{ github.ref == 'refs/heads/main' }}
          "cache-on-failure": true
      - uses: Swatinem/rust-cache@v2
        with:
          shared-key: ci-cof-single-quoted-key
          save-if: \${{ github.ref == 'refs/heads/main' }}
          'cache-on-failure': true
    `,
    { profile: "common" },
  );
  check(() => assert.equal(badRootCiCacheOnFailure.count, 4));
  check(() => assert.equal(badRootCiCacheOnFailure.errors.length, 4));
  check(() => assert.ok(badRootCiCacheOnFailure.errors.every((e) => e.includes("cache-on-failure"))));

  // 7b. Flowy18-specific rules: valid SHA-pinned multiline block with all 3 globs + workspaces PASSES;
  //     missing patches/*/Cargo.toml, patches/*/src/**, workspaces, env-vars, save-if, or cache-on-failure: true FAILS.
  const validFancyAudit = auditWorkflowRustCacheBlocks(`
      - name: SHA-pinned multiline rust-cache
        uses: "Swatinem/rust-cache@0123456789abcdef0123456789abcdef01234567" # pinned
        env:
          FLOWY18_WORKSPACE_MANIFEST_HASH: "\${{ hashFiles('flowy18_wip/Cargo.toml', 'flowy18_wip/patches/*/Cargo.toml', 'flowy18_wip/patches/*/src/**') }}" # quoted
        with:
          shared-key: "flowy18-sha-valid"
          workspaces: "flowy18_wip -> build.noindex"
          env-vars: |
            OTHER_VAR
            FLOWY18_WORKSPACE_MANIFEST_HASH
          save-if: "\${{ github.ref == 'refs/heads/main' }}"
  `);
  check(() => assert.equal(validFancyAudit.count, 1));
  check(() => assert.deepEqual(validFancyAudit.errors, []));

  const missingPatchGlobsAudit = auditWorkflowRustCacheBlocks(`
      - uses: Swatinem/rust-cache@v2
        env:
          FLOWY18_WORKSPACE_MANIFEST_HASH: \${{ hashFiles('flowy18_wip/Cargo.toml', 'flowy18_wip/patches/*/src/**') }}
        with:
          shared-key: flowy18-missing-patch-cargo
          workspaces: "flowy18_wip -> build.noindex"
          env-vars: FLOWY18_WORKSPACE_MANIFEST_HASH
          save-if: \${{ github.ref == 'refs/heads/main' }}
      - uses: Swatinem/rust-cache@v2
        env:
          FLOWY18_WORKSPACE_MANIFEST_HASH: \${{ hashFiles('flowy18_wip/Cargo.toml', 'flowy18_wip/patches/*/Cargo.toml') }}
        with:
          shared-key: flowy18-missing-patch-src
          workspaces: "flowy18_wip -> build.noindex"
          env-vars: FLOWY18_WORKSPACE_MANIFEST_HASH
          save-if: \${{ github.ref == 'refs/heads/main' }}
  `);
  check(() => assert.equal(missingPatchGlobsAudit.count, 2));
  check(() => assert.equal(missingPatchGlobsAudit.errors.length, 2));
  check(() => assert.match(missingPatchGlobsAudit.errors[0], /patches\/\*\/Cargo\.toml/));
  check(() => assert.match(missingPatchGlobsAudit.errors[1], /patches\/\*\/src\/\*\*/));

  const brokenAudit = auditWorkflowRustCacheBlocks(`
      - uses: Swatinem/rust-cache@0123456789abcdef0123456789abcdef01234567
        with:
          shared-key: flowy18-sha-broken
          FLOWY18_WORKSPACE_MANIFEST_HASH: \${{ hashFiles('flowy18_wip/Cargo.toml') }}
          workspaces: "flowy18_wip -> build.noindex"
          cache-on-failure: true
      - name: Named rust-cache missing env-vars and workspaces
        uses: Swatinem/rust-cache@v2
        env:
          FLOWY18_WORKSPACE_MANIFEST_HASH: \${{ hashFiles('flowy18_wip/Cargo.toml', 'flowy18_wip/patches/*/Cargo.toml', 'flowy18_wip/patches/*/src/**') }}
        with:
          shared-key: flowy18-missing-envvars
          save-if: \${{ github.ref == 'refs/heads/main' }}
  `);
  check(() => assert.equal(brokenAudit.count, 2));
  check(() => assert.equal(brokenAudit.errors.length, 6));

  check(() => assert.throws(() => auditWorkflowRustCacheBlocks("", { profile: "unknown" }), /Unsupported/));

  // 7c. Tag-only release workflow trigger classification fails closed against YAML parser bypasses.
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags:\n      - 'v*'\n  workflow_dispatch:\n"), true));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags: ['v*']\n    paths:\n      - 'apps/**'\n"), true));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  workflow_dispatch:\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  pull_request:\n  push:\n    branches: [main]\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags: ['v*']\n    branches: [main]\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags: ['v*']\n    \"branches\": [main]\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags: ['v*']\n  push: { branches: [main] }\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags: ['v*']\non:\n  pull_request:\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags:\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags: []\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags: [\"\"]\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n    push:\n      tags: ['v*']\n  pull_request:\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on:\n  push:\n    tags: ['v*']\n    tags-ignore: ['v*-rc*']\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("on: [push, pull_request]\n"), false));
  check(() => assert.equal(isTagOnlyReleaseWorkflow("name: No on block\njobs: {}\n"), false));

  // 8. Two-wave GC safety: mid-run Unix GC deletes only the 4 superseded Unix caches
  //    while leaving 3 single-entry Windows caches and root ci-linux-check intact.
  const midWave = planCachePrune([
    { id: 900, ref: MAIN, key: "v0-rust-ci-linux-check-Linux-x64-root", created_at: "2026-12-10T00:00:00Z", size_in_bytes: 900_000_000 },
    { id: 901, ref: MAIN, key: "v0-rust-flowy18-linux-core-old", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 650_000_000 },
    { id: 902, ref: MAIN, key: "v0-rust-flowy18-linux-core-new", created_at: "2026-12-11T08:03:00Z", size_in_bytes: 650_000_000 },
    { id: 903, ref: MAIN, key: "v0-rust-flowy18-linux-ui-old", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 1_070_000_000 },
    { id: 904, ref: MAIN, key: "v0-rust-flowy18-linux-ui-new", created_at: "2026-12-11T08:07:00Z", size_in_bytes: 1_070_000_000 },
    { id: 905, ref: MAIN, key: "v0-rust-flowy18-linux-sandbox-old", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 380_000_000 },
    { id: 906, ref: MAIN, key: "v0-rust-flowy18-linux-sandbox-new", created_at: "2026-12-11T08:02:00Z", size_in_bytes: 380_000_000 },
    { id: 907, ref: MAIN, key: "v0-rust-flowy18-macos-sandbox-old", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 405_000_000 },
    { id: 908, ref: MAIN, key: "v0-rust-flowy18-macos-sandbox-new", created_at: "2026-12-11T08:02:00Z", size_in_bytes: 405_000_000 },
    { id: 909, ref: MAIN, key: "v0-rust-flowy18-windows-core-old", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 750_000_000 },
    { id: 910, ref: MAIN, key: "v0-rust-flowy18-windows-ui-foundation-old", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 1_090_000_000 },
    { id: 911, ref: MAIN, key: "v0-rust-flowy18-windows-ui-app-old", created_at: "2026-12-11T07:00:00Z", size_in_bytes: 1_070_000_000 },
  ]);
  check(() => assert.deepEqual(midWave.toDelete.map((e) => e.id).sort((a, b) => a - b), [901, 903, 905, 907]));
  check(() => assert.deepEqual(midWave.kept.map((e) => e.id).sort((a, b) => a - b), [902, 904, 906, 908, 909, 910, 911]));
  check(() => assert.deepEqual(midWave.untouched.map((e) => e.id), [900]));

  console.log(`Flowy 1.8 CI cache GC: ${assertions} contract assertions passed`);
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
  } else if (process.argv.includes("--apply")) {
    runLive(true);
  } else if (process.argv.includes("--dry-run")) {
    runLive(false);
  } else {
    console.error("Usage: node flowy18_wip/scripts/ci-cache-gc.mjs (--self-test | --dry-run | --apply)");
    process.exit(2);
  }
}
