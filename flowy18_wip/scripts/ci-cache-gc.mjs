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
import { readFileSync } from "node:fs";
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
    const secMatch = line.match(new RegExp(`^\\s*${sectionName}:\\s*(?:#.*)?$`));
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
      const kv = cur.match(/^\s*([A-Za-z0-9_.-]+)\s*:\s*(.*)$/);
      if (!kv) {
        j++;
        continue;
      }
      const key = kv[1];
      const rawRest = stripYamlInlineComment(kv[2]);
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

/**
 * Audit every `Swatinem/rust-cache` step block in `flowy18-ui.yml` to enforce:
 *   1. `env.FLOWY18_WORKSPACE_MANIFEST_HASH` hashes virtual root `flowy18_wip/Cargo.toml`
 *      (Swatinem/rust-cache omits virtual workspace root Cargo.toml from its key).
 *   2. `with.env-vars` includes `FLOWY18_WORKSPACE_MANIFEST_HASH` (single-line or block scalar).
 *   3. `with.save-if` restricts cache writes strictly to `refs/heads/main`.
 */
export function auditWorkflowRustCacheBlocks(workflowYmlText) {
  const lines = workflowYmlText.split(/\r?\n/);
  const blocks = [];
  for (let i = 0; i < lines.length; i++) {
    const m = lines[i].match(
      /^(\s*)(-\s+)?uses:\s*["']?Swatinem\/rust-cache@[^\s#"']+["']?(?:\s*#.*)?$/i,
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

    const manifestHashExpr = envMap.get("FLOWY18_WORKSPACE_MANIFEST_HASH") ?? "";
    const hasManifestHashEnv =
      /^\$\{\{\s*hashFiles\([^)]*['"]flowy18_wip\/Cargo\.toml['"][^)]*\)\s*\}\}$/.test(manifestHashExpr);
    if (!hasManifestHashEnv) {
      errors.push(`${key}: missing env.FLOWY18_WORKSPACE_MANIFEST_HASH hashing flowy18_wip/Cargo.toml`);
    }

    const envVarsRaw = withMap.get("env-vars") ?? "";
    const envVarsTokens = envVarsRaw.split(/[\s,]+/).filter(Boolean);
    if (!envVarsTokens.includes("FLOWY18_WORKSPACE_MANIFEST_HASH")) {
      errors.push(`${key}: missing FLOWY18_WORKSPACE_MANIFEST_HASH in with.env-vars`);
    }

    const saveIfExpr = withMap.get("save-if") ?? "";
    const hasMainOnlySaveIf =
      /^\$\{\{\s*github\.ref\s*==\s*['"]refs\/heads\/main['"]\s*\}\}$/.test(saveIfExpr);
    if (!hasMainOnlySaveIf) {
      errors.push(`${key}: missing main-only with.save-if guard`);
    }
  }
  return { count: blocks.length, sharedKeys: sharedKeys.sort(), errors };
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

  // 7. Anti-regression contract: every Swatinem/rust-cache block in flowy18-ui.yml
  //    must bind env.FLOWY18_WORKSPACE_MANIFEST_HASH (virtual workspace root),
  //    with.env-vars, and main-only with.save-if (covering SHA pins, quotes,
  //    multiline block scalars, and env-vs-with section confusion).
  const workflowAudit = auditWorkflowRustCacheBlocks(workflowText);
  check(() => assert.equal(workflowAudit.count, FLOWY18_CACHE_PREFIXES.length));
  check(() => assert.deepEqual(workflowAudit.errors, []));
  const validFancyAudit = auditWorkflowRustCacheBlocks(`
      - name: SHA-pinned multiline rust-cache
        uses: "Swatinem/rust-cache@0123456789abcdef0123456789abcdef01234567" # pinned
        env:
          FLOWY18_WORKSPACE_MANIFEST_HASH: "\${{ hashFiles('flowy18_wip/Cargo.toml') }}" # quoted
        with:
          shared-key: "flowy18-sha-valid"
          env-vars: |
            OTHER_VAR
            FLOWY18_WORKSPACE_MANIFEST_HASH
          save-if: "\${{ github.ref == 'refs/heads/main' }}"
  `);
  check(() => assert.equal(validFancyAudit.count, 1));
  check(() => assert.deepEqual(validFancyAudit.errors, []));
  const brokenAudit = auditWorkflowRustCacheBlocks(`
      - uses: Swatinem/rust-cache@0123456789abcdef0123456789abcdef01234567
        with:
          shared-key: flowy18-sha-broken
          FLOWY18_WORKSPACE_MANIFEST_HASH: \${{ hashFiles('flowy18_wip/Cargo.toml') }}
          workspaces: "flowy18_wip -> build.noindex"
      - name: Named rust-cache missing env-vars
        uses: Swatinem/rust-cache@v2
        env:
          FLOWY18_WORKSPACE_MANIFEST_HASH: \${{ hashFiles('flowy18_wip/Cargo.toml') }}
        with:
          shared-key: flowy18-missing-envvars
          save-if: \${{ github.ref == 'refs/heads/main' }}
  `);
  check(() => assert.equal(brokenAudit.count, 2));
  check(() => assert.equal(brokenAudit.errors.length, 4));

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
