#!/usr/bin/env bun
/**
 * Run flowy18_wip fast static checks (and touched-crate `--all-targets` Clippy
 * when Rust/Cargo build inputs changed) automatically on pre-push.
 */
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ZERO_OID_RE = /^0+$/;
const FLOWY18_RUST_PATH_PATTERNS = [
  // official.rs compiles skill Markdown and its references with include_str!.
  /^flowy18_wip\/crates\/flowy-skills\/assets\/official\//,
  /^flowy18_wip\/crates\/(?!.*\.md$).+$/,
  /^flowy18_wip\/(?:Cargo\.toml|Cargo\.lock|clippy\.toml|rust-toolchain\.toml)$/,
  /^flowy18_wip\/(?:\.cargo|patches|brands)\//,
  /^\.cargo\//,
];

function normalizePath(raw) {
  return String(raw ?? "").replaceAll("\\", "/").trim();
}

export function parsePushLines(stdinText) {
  const updates = [];
  for (const line of stdinText.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const [localRef, localOid, remoteRef, remoteOid] = trimmed.split(/\s+/);
    if (!localOid || !remoteOid || ZERO_OID_RE.test(localOid)) continue;
    updates.push({ localRef, localOid, remoteRef, remoteOid });
  }
  return updates;
}

const FLOWY18_EXTRA_TRIGGER_FILES = new Set([
  ".github/workflows/flowy18-ui.yml",
  "scripts/ci-apt-install.mjs",
  "scripts/ci-use-crates-io.mjs",
]);

export function touchesFlowy18Paths(paths) {
  return paths.some((raw) => {
    const p = normalizePath(raw);
    return (
      p.startsWith("flowy18_wip/") ||
      p.startsWith(".cargo/") ||
      FLOWY18_EXTRA_TRIGGER_FILES.has(p)
    );
  });
}

export function filterFlowy18RustPaths(paths) {
  const matched = new Set();
  for (const raw of paths) {
    const normalized = normalizePath(raw);
    if (FLOWY18_RUST_PATH_PATTERNS.some((re) => re.test(normalized))) {
      matched.add(normalized);
    }
  }
  return [...matched];
}

function runGit(cwd, args, { allowFailure = false } = {}) {
  const result = spawnSync("git", ["-c", "core.quotepath=false", ...args], {
    cwd,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  if (result.error) throw result.error;
  if (result.status !== 0 && !allowFailure) {
    throw new Error(`git ${args.join(" ")} failed: ${result.stderr.trim() || result.stdout.trim()}`);
  }
  return { ok: result.status === 0, stdout: result.stdout };
}

function changedFilesForPushUpdate(repoRoot, remoteName, update, inspectedCommits) {
  if (!ZERO_OID_RE.test(update.remoteOid)) {
    const diff = runGit(
      repoRoot,
      ["diff", "--name-only", "--no-renames", `${update.remoteOid}..${update.localOid}`],
      { allowFailure: true },
    );
    if (diff.ok) {
      return diff.stdout.split(/\r?\n/).filter(Boolean);
    }
  }
  const remoteSel = remoteName && !remoteName.includes("://")
    ? `--remotes=${remoteName}`
    : "--remotes";
  const revList = runGit(repoRoot, ["rev-list", update.localOid, "--not", remoteSel]);
  const files = new Set();
  for (const sha of revList.stdout.split(/\r?\n/).filter(Boolean)) {
    if (inspectedCommits.has(sha)) continue;
    const show = runGit(repoRoot, [
      "diff-tree",
      "--no-commit-id",
      "--name-only",
      "--no-renames",
      "-m",
      "--root",
      "-r",
      sha,
    ]);
    for (const f of show.stdout.split(/\r?\n/).filter(Boolean)) files.add(f);
    inspectedCommits.add(sha);
  }
  return [...files];
}

function collectPushedPaths({ updates, listChangedFiles }) {
  const all = new Set();
  for (const update of updates) {
    for (const file of listChangedFiles(update)) {
      if (file) all.add(file);
    }
  }
  return [...all];
}

export function shouldTriggerFlowy18Check({ updates, listChangedFiles }) {
  return touchesFlowy18Paths(collectPushedPaths({ updates, listChangedFiles }));
}

function invokeNodeScript({ repoRoot, scriptPath, args = [], input, env, runner }) {
  if (runner) {
    return runner(scriptPath, args, input !== undefined ? { input } : {});
  }
  const hasInput = input !== undefined;
  const res = spawnSync(process.execPath, [scriptPath, ...args], {
    cwd: repoRoot,
    env,
    input,
    stdio: hasInput ? ["pipe", "inherit", "inherit"] : "inherit",
    windowsHide: true,
  });
  if (res.error) {
    console.error(`[pre-push] FAILED to invoke ${scriptPath}: ${res.error.message}`);
    return 1;
  }
  if (res.signal) {
    console.error(`[pre-push] ${scriptPath} terminated by signal ${res.signal}`);
    return 1;
  }
  return res.status ?? 1;
}

export function runPrePushCheck({
  repoRoot,
  remoteName,
  stdinText,
  env = process.env,
  listChangedFiles,
  runner,
}) {
  const updates = parsePushLines(stdinText);
  if (!updates.length) return 0;

  const fastScript = join(repoRoot, "flowy18_wip", "scripts", "check-fast.mjs");
  if (!existsSync(fastScript)) return 0;

  let pushedPaths;
  try {
    // Overlapping new refs share commits, but each ref still needs its own range lookup.
    const inspectedCommits = new Set();
    pushedPaths = collectPushedPaths({
      updates,
      listChangedFiles:
        listChangedFiles ?? ((u) => changedFilesForPushUpdate(repoRoot, remoteName, u, inspectedCommits)),
    });
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    if (env.FLOWY_SKIP_PREPUSH_CHECK === "1") {
      console.warn(
        `[pre-push] WARN: failed to inspect pushed paths (${detail}); continuing because FLOWY_SKIP_PREPUSH_CHECK=1`,
      );
      return 0;
    }
    console.error(`[pre-push] ERROR: failed to inspect pushed paths (failing closed): ${detail}`);
    return 1;
  }
  if (!touchesFlowy18Paths(pushedPaths)) return 0;

  if (env.FLOWY_SKIP_PREPUSH_CHECK === "1") {
    console.warn(
      "[pre-push] WARN: skipped flowy18 fast check and clippy because FLOWY_SKIP_PREPUSH_CHECK=1",
    );
    return 0;
  }

  const fastStatus = invokeNodeScript({ repoRoot, scriptPath: fastScript, env, runner });
  if (fastStatus !== 0) return fastStatus;

  const rustPaths = filterFlowy18RustPaths(pushedPaths);
  if (rustPaths.length === 0) return 0;

  if (env.FLOWY_SKIP_PREPUSH_CLIPPY === "1") {
    console.warn("[pre-push] WARN: skipped flowy18 touched-crate clippy because FLOWY_SKIP_PREPUSH_CLIPPY=1");
    return 0;
  }

  const verifyScript = join(repoRoot, "flowy18_wip", "scripts", "verify-touched.mjs");
  if (!existsSync(verifyScript)) {
    console.warn("[pre-push] WARN: verify-touched.mjs not found; skipping touched-crate clippy");
    return 0;
  }

  return invokeNodeScript({
    repoRoot,
    scriptPath: verifyScript,
    args: ["--clippy-only", "--no-fast", "--paths-stdin"],
    input: `${rustPaths.join("\n")}\n`,
    env,
    runner,
  });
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
  const repoRoot = resolve(dirname(scriptPath), "..");
  const remoteName = process.argv[2] ?? "origin";
  const stdinText = readFileSync(0, "utf8");
  process.exitCode = runPrePushCheck({ repoRoot, remoteName, stdinText });
}
