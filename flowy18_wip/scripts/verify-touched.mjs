#!/usr/bin/env bun
/**
 * Local pre-PR verification entry point for `flowy18_wip/`.
 *
 * Uses `ci-dag-plan.mjs` (`loadWorkspaceDag` + `planFromPaths`) to compute
 * touched crates vs `origin/main` (including staged, unstaged, and untracked
 * files), runs `check-fast.mjs --diff`, runs exact test targets for affected
 * crates with anti-fake-green (`running / passed > 0`) parsing, runs
 * `--all-targets` Clippy, and checks `flowy-desktop` when the UI/core chain
 * is affected.
 *
 * Usage:
 *   bun flowy18_wip/scripts/verify-touched.mjs
 *   bun flowy18_wip/scripts/verify-touched.mjs --focus flowy-agent module::case1 module::case2
 *   bun flowy18_wip/scripts/verify-touched.mjs --clippy-only
 *   bun flowy18_wip/scripts/verify-touched.mjs --crates flowy-ui,flowy-agent
 *   bun flowy18_wip/scripts/verify-touched.mjs --dry-run
 *   bun flowy18_wip/scripts/verify-touched.mjs --self-test
 */
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  assertSafeCrateName,
  loadWorkspaceDag,
  planFromPaths,
  reverseClosure,
} from "./ci-dag-plan.mjs";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const flowyRoot = resolve(scriptDir, "..");
const repoRoot = resolve(flowyRoot, "..");
const manifestPath = resolve(flowyRoot, "Cargo.toml");

export function parseCliArgs(argv) {
  let crates = null;
  let baseRef = "origin/main";
  let dryRun = false;
  let clippyOnly = false;
  let noFast = false;
  let pathsStdin = false;
  let selfTestMode = false;

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--dry-run") {
      dryRun = true;
    } else if (arg === "--clippy-only") {
      clippyOnly = true;
    } else if (arg === "--no-fast") {
      noFast = true;
    } else if (arg === "--paths-stdin") {
      pathsStdin = true;
    } else if (arg === "--self-test") {
      selfTestMode = true;
    } else if (arg === "--crates") {
      const value = argv[++i];
      if (!value) throw new Error("--crates requires a comma-separated list of crate names");
      crates = value.split(/[,\s]+/).map((s) => s.trim()).filter(Boolean).map(assertSafeCrateName);
      if (crates.length === 0) throw new Error("--crates requires at least one crate name");
    } else if (arg.startsWith("--crates=")) {
      const value = arg.slice("--crates=".length);
      if (!value) throw new Error("--crates= requires a comma-separated list of crate names");
      crates = value.split(/[,\s]+/).map((s) => s.trim()).filter(Boolean).map(assertSafeCrateName);
      if (crates.length === 0) throw new Error("--crates= requires at least one crate name");
    } else if (arg === "--base") {
      baseRef = argv[++i] ?? "";
      if (!baseRef) throw new Error("--base requires a git ref");
    } else if (arg.startsWith("--base=")) {
      baseRef = arg.slice("--base=".length);
      if (!baseRef) throw new Error("--base= requires a git ref");
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  if (crates && pathsStdin) {
    throw new Error("--crates and --paths-stdin are mutually exclusive");
  }
  return { crates, baseRef, dryRun, clippyOnly, noFast, pathsStdin, selfTestMode };
}

export function parsePathsText(text) {
  const paths = new Set();
  for (const line of String(text ?? "").split(/\r?\n/)) {
    const normalized = line.replaceAll("\\", "/").trim();
    if (normalized) paths.add(normalized);
  }
  return [...paths].sort();
}

export function selectCratesForPlan(plan, { clippyOnly = false } = {}) {
  if (
    clippyOnly &&
    !plan.fullMatrix &&
    Array.isArray(plan.directSeeds) &&
    plan.directSeeds.length > 0
  ) {
    return plan.directSeeds;
  }
  return plan.affectedCrates;
}

/**
 * Parse executed/passed test counts from `cargo test` or `cargo nextest run`
 * stdout/stderr combined output so exit-0 with 0 tests fails closed.
 * Strips ANSI color escape codes so CARGO_TERM_COLOR/NEXTEST_COLOR=always works.
 */
export function parseExecutedTestCount(output) {
  const plain = output.replace(/\u001b\[[0-9;]*m/g, "");
  let passed = 0;
  let ran = 0;
  let hasSummary = false;

  for (const m of plain.matchAll(/test result: ok\.\s+(\d+)\s+passed;/g)) {
    passed += Number(m[1]);
    hasSummary = true;
  }
  for (const m of plain.matchAll(/running\s+(\d+)\s+tests?\b/g)) {
    ran += Number(m[1]);
  }
  for (const m of plain.matchAll(/Summary\s+\[[^\]]+\]\s+(\d+)\s+tests?\s+run:\s+(\d+)\s+passed/g)) {
    ran += Number(m[1]);
    passed += Number(m[2]);
    hasSummary = true;
  }
  return { ran, passed, hasSummary };
}

export function collectChangedPaths(baseRef, run = defaultGitRun) {
  let mergeBase = "";
  try {
    mergeBase = run(["merge-base", baseRef, "HEAD"]).trim();
  } catch (err) {
    const detail = String(err?.stderr ?? err?.message ?? err).trim();
    throw new Error(
      `cannot resolve git merge-base against '${baseRef}' (${detail || "git merge-base failed"}) — run 'git fetch origin' or pass a valid --base <ref>`,
    );
  }
  if (!mergeBase) {
    throw new Error(
      `empty git merge-base against '${baseRef}' — run 'git fetch origin' or pass a valid --base <ref>`,
    );
  }
  const paths = new Set();
  const addLines = (text) => {
    for (const line of text.split(/\r?\n/)) {
      const trimmed = line.trim();
      if (trimmed) paths.add(trimmed);
    }
  };
  addLines(run(["diff", "--name-only", "--no-renames", `${mergeBase}...HEAD`]));
  addLines(run(["diff", "--cached", "--name-only", "--no-renames"]));
  addLines(run(["diff", "--name-only", "--no-renames"]));
  addLines(run(["ls-files", "--others", "--exclude-standard"]));
  return [...paths].sort();
}

export function buildVerificationSteps({
  crates,
  dag,
  hasNextest,
  clippyOnly = false,
  includeFast = true,
  runtime = process.execPath,
}) {
  const uniqueCrates = [...new Set(crates)].map(assertSafeCrateName).sort();
  const steps = [];
  if (includeFast) {
    steps.push({
      label: "Fast static contracts & diff check",
      cmd: runtime,
      args: ["flowy18_wip/scripts/check-fast.mjs", "--diff"],
      cwd: repoRoot,
      assertTests: false,
    });
  }
  if (uniqueCrates.length === 0) {
    return steps;
  }

  if (!clippyOnly) {
    const regularCrates = uniqueCrates.filter((c) => c !== "flowy-automation" && c !== "flowy-agent");
    if (regularCrates.length > 0) {
      const pkgArgs = regularCrates.flatMap((c) => ["-p", c]);
      steps.push({
        label: `Tests (${regularCrates.join(", ")})`,
        cmd: "cargo",
        args: ["test", "--manifest-path", manifestPath, ...pkgArgs, "--locked"],
        cwd: repoRoot,
        assertTests: true,
      });
    }
    if (uniqueCrates.includes("flowy-automation")) {
      steps.push({
        label: "Tests (flowy-automation, single-threaded)",
        cmd: "cargo",
        args: ["test", "--manifest-path", manifestPath, "-p", "flowy-automation", "--locked", "--", "--test-threads=1"],
        cwd: repoRoot,
        assertTests: true,
      });
    }
    if (uniqueCrates.includes("flowy-agent")) {
      steps.push(
        hasNextest
          ? {
              label: "Tests (flowy-agent via nextest)",
              cmd: "cargo",
              args: ["nextest", "run", "--manifest-path", manifestPath, "-p", "flowy-agent", "--locked", "--no-tests=fail"],
              cwd: repoRoot,
              assertTests: true,
            }
          : {
              label: "Tests (flowy-agent, single-threaded fallback)",
              cmd: "cargo",
              args: ["test", "--manifest-path", manifestPath, "-p", "flowy-agent", "--locked", "--", "--test-threads=1"],
              cwd: repoRoot,
              assertTests: true,
            },
      );
    }
  }

  const clippyPkgArgs = uniqueCrates.flatMap((c) => ["-p", c]);
  steps.push({
    label: `Clippy (${uniqueCrates.length} crate(s))`,
    cmd: "cargo",
    args: ["clippy", "--manifest-path", manifestPath, ...clippyPkgArgs, "--all-targets", "--no-deps", "--locked", "--", "-D", "warnings"],
    cwd: repoRoot,
    assertTests: false,
  });

  if (!clippyOnly) {
    const needsTrailingDesktopCheck =
      !uniqueCrates.includes("flowy-desktop") &&
      reverseClosure(uniqueCrates, dag.reverseDeps).has("flowy-desktop");
    if (needsTrailingDesktopCheck) {
      steps.push({
        label: "Desktop entry check (flowy-desktop)",
        cmd: "cargo",
        args: ["check", "--manifest-path", manifestPath, "-p", "flowy-desktop", "--locked"],
        cwd: repoRoot,
        assertTests: false,
      });
    }
  }

  return steps;
}

function defaultGitRun(args) {
  return execFileSync("git", ["-c", "core.quotepath=false", ...args], {
    cwd: repoRoot,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
}

function detectNextest() {
  const res = spawnSync("cargo", ["nextest", "--version"], {
    cwd: repoRoot,
    stdio: "ignore",
    windowsHide: true,
  });
  return res.status === 0;
}

function spawnStep(step, options) {
  return spawnSync(step.cmd, step.args, {
    env: process.env,
    cwd: step.cwd,
    windowsHide: true,
    ...options,
  });
}

function runStep(step) {
  console.log(`[verify-touched] ${step.label}...`);
  if (!step.assertTests) {
    const res = spawnStep(step, { stdio: "inherit" });
    if (res.error) throw new Error(`failed to invoke ${step.cmd}: ${res.error.message}`);
    if (res.status !== 0) throw Object.assign(new Error(step.label + " failed"), { exitCode: res.status ?? 1 });
    return;
  }

  const res = spawnStep(step, {
    encoding: "utf8",
    stdio: ["inherit", "pipe", "pipe"],
    maxBuffer: 64 * 1024 * 1024,
  });
  if (res.stdout) process.stdout.write(res.stdout);
  if (res.stderr) process.stderr.write(res.stderr);
  if (res.error) throw new Error(`failed to invoke ${step.cmd}: ${res.error.message}`);
  if (res.status !== 0) throw Object.assign(new Error(step.label + " failed"), { exitCode: res.status ?? 1 });

  const combined = `${res.stdout ?? ""}\n${res.stderr ?? ""}`;
  if (step.exactNames) verifyExactTests(res.stdout, step.exactNames);
  const counts = parseExecutedTestCount(combined);
  if (!counts.hasSummary || counts.passed <= 0) {
    throw new Error(
      `[verify-touched] ANTI-FAKE-GREEN FAILURE in "${step.label}": expected > 0 executed/passed tests, parsed ran=${counts.ran}, passed=${counts.passed}`,
    );
  }
  console.log(`[verify-touched] verified ${counts.passed} passed test(s) in "${step.label}"`);
}

export function selfTest() {
  let assertions = 0;
  const check = (fn) => {
    fn();
    assertions++;
  };

  const shared = resolve(tmpdir(), "shared-build");
  const a = buildDirectory(shared, "/first/worktree");
  const b = buildDirectory(shared, "/second/worktree");
  check(() => assert.notEqual(a, b, "different worktrees cannot share Cargo outputs"));
  check(() => assert.equal(a, buildDirectory(shared, "/first/worktree")));
  check(() => assert.equal(dirname(a), shared));
  check(() => assert.equal(buildDirectory("", repoRoot), undefined));
  check(() => assert.throws(() => buildDirectory("../other", repoRoot), /absolute/));

  check(() => {
    const previous = process.env.CARGO_BUILD_BUILD_DIR;
    try {
      process.env.CARGO_BUILD_BUILD_DIR = shared;
      const result = spawnStep({
        cmd: process.execPath,
        args: ["-e", "process.stdout.write(process.env.CARGO_BUILD_BUILD_DIR ?? '')"],
        cwd: repoRoot,
      }, { encoding: "utf8" });
      assert.equal(result.status, 0);
      assert.equal(result.stdout, shared, "child must receive selected build directory");
    } finally {
      if (previous === undefined) delete process.env.CARGO_BUILD_BUILD_DIR;
      else process.env.CARGO_BUILD_BUILD_DIR = previous;
    }
  });

  const temp = mkdtempSync(resolve(tmpdir(), "flowy-verify-"));
  const file = resolve(temp, "test.lock");
  try {
    check(() => assert.throws(() => withLock(file, () => {
      assert.throws(() => withLock(file, () => assert.fail("double owner"), 0), /busy/);
      throw new Error("failed command");
    }), /failed command/));
    check(() => assert.equal(withLock(file, () => 42), 42));
    check(() => {
      withLock(file, () => writeFileSync(file, "replacement"));
      assert.equal(readFileSync(file, "utf8"), "replacement");
    });
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }

  const cases = ["scope::visible", "scope::hidden"];
  const record = "running 2 tests\ntest scope::visible ... ok\ntest scope::hidden ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
  check(() => verifyExactTests(record, cases));
  check(() => assert.throws(() => verifyExactTests(record, [...cases, "scope::typo"]), /scope::typo/));
  check(() => assert.throws(() => verifyExactTests(record.replace("hidden", "visible"), cases), /hidden/));
  check(() => assert.throws(() => verifyExactTests(record.replace("2 passed", "0 passed"), cases)));
  check(() => assert.throws(() => verifyExactTests(record.replace("... ok", "... ignored"), cases)));
  check(() => assert.throws(() => verifyExactTests(record + "\n" + record, cases)));
  // 1. CLI parsing
  check(() =>
    assert.deepEqual(parseCliArgs([]), {
      crates: null,
      baseRef: "origin/main",
      dryRun: false,
      clippyOnly: false,
      noFast: false,
      pathsStdin: false,
      selfTestMode: false,
    }),
  );
  check(() =>
    assert.deepEqual(parseCliArgs(["--crates", "flowy-ui,flowy-agent", "--dry-run"]), {
      crates: ["flowy-ui", "flowy-agent"],
      baseRef: "origin/main",
      dryRun: true,
      clippyOnly: false,
      noFast: false,
      pathsStdin: false,
      selfTestMode: false,
    }),
  );
  check(() =>
    assert.deepEqual(parseCliArgs(["--clippy-only", "--no-fast", "--paths-stdin"]), {
      crates: null,
      baseRef: "origin/main",
      dryRun: false,
      clippyOnly: true,
      noFast: true,
      pathsStdin: true,
      selfTestMode: false,
    }),
  );
  check(() =>
    assert.deepEqual(parseCliArgs(["--crates", "flowy-ui flowy-library", "--clippy-only"]), {
      crates: ["flowy-ui", "flowy-library"],
      baseRef: "origin/main",
      dryRun: false,
      clippyOnly: true,
      noFast: false,
      pathsStdin: false,
      selfTestMode: false,
    }),
  );
  check(() =>
    assert.deepEqual(parseCliArgs(["--crates=flowy-core", "--base=main"]), {
      crates: ["flowy-core"],
      baseRef: "main",
      dryRun: false,
      clippyOnly: false,
      noFast: false,
      pathsStdin: false,
      selfTestMode: false,
    }),
  );
  check(() => assert.throws(() => parseCliArgs(["--crates=flowy-ui;rm"]), /unsafe or invalid/));
  check(() => assert.throws(() => parseCliArgs(["--crates", " , "]), /at least one crate name/));
  check(() => assert.throws(() => parseCliArgs(["--crates=flowy-ui", "--paths-stdin"]), /mutually exclusive/));
  check(() => assert.throws(() => parseCliArgs(["--unknown"]), /unknown argument/));
  check(() =>
    assert.deepEqual(
      parsePathsText("flowy18_wip\\crates\\flowy-agent\\src\\lib.rs\r\n\nflowy18_wip/crates/flowy-agent/src/lib.rs\nflowy18_wip/AGENTS.md\n"),
      ["flowy18_wip/AGENTS.md", "flowy18_wip/crates/flowy-agent/src/lib.rs"],
    ),
  );

  // 2. Anti-fake-green test count parser (cargo test + cargo nextest + 0-test rejection)
  check(() => assert.deepEqual(parseExecutedTestCount("running 3 tests\ntest result: ok. 3 passed; 0 failed;\nrunning 2 tests\ntest result: ok. 2 passed; 0 failed;\n"), { ran: 5, passed: 5, hasSummary: true }));
  check(() => assert.deepEqual(parseExecutedTestCount("running 0 tests\ntest result: ok. 0 passed; 0 failed;\n"), { ran: 0, passed: 0, hasSummary: true }));
  check(() => assert.deepEqual(parseExecutedTestCount("Summary [ 4.120s] 42 tests run: 42 passed, 0 skipped\n"), { ran: 42, passed: 42, hasSummary: true }));
  check(() => assert.deepEqual(parseExecutedTestCount("Summary [ 0.100s] 0 tests run: 0 passed, 0 skipped\n"), { ran: 0, passed: 0, hasSummary: true }));
  check(() => assert.deepEqual(parseExecutedTestCount("no test output"), { ran: 0, passed: 0, hasSummary: false }));
  check(() => assert.deepEqual(parseExecutedTestCount("running 4 tests\ntest result: \u001b[32mok\u001b[0m. 4 passed; 0 failed;\n"), { ran: 4, passed: 4, hasSummary: true }));
  check(() => assert.deepEqual(parseExecutedTestCount("\u001b[1;32mSummary\u001b[0m [ 1.2s] \u001b[1m12\u001b[0m tests run: \u001b[32m12\u001b[0m passed, 0 skipped\n"), { ran: 12, passed: 12, hasSummary: true }));

  // 3. Step planning against live workspace DAG
  const dag = loadWorkspaceDag(manifestPath);
  const docsOnlySteps = buildVerificationSteps({ crates: [], dag, hasNextest: true, runtime: "bun" });
  check(() => assert.equal(docsOnlySteps.length, 1));
  check(() => assert.deepEqual(docsOnlySteps[0].args, ["flowy18_wip/scripts/check-fast.mjs", "--diff"]));

  const mixedSteps = buildVerificationSteps({
    crates: ["flowy-ui", "flowy-automation", "flowy-agent"],
    dag,
    hasNextest: true,
    runtime: "node",
  });
  check(() => assert.equal(mixedSteps[0].cmd, "node"));
  check(() => assert.ok(mixedSteps.some((s) => s.cmd === "cargo" && s.args.includes("flowy-ui") && s.args[0] === "test" && !s.args.includes("--lib"))));
  check(() => assert.ok(mixedSteps.some((s) => s.args.includes("flowy-automation") && s.args.includes("--test-threads=1"))));
  check(() => assert.ok(mixedSteps.some((s) => s.args[0] === "nextest" && s.args.includes("flowy-agent") && s.args.includes("--no-tests=fail"))));
  check(() => assert.ok(mixedSteps.some((s) => s.args[0] === "clippy" && s.args.includes("--all-targets") && s.args.includes("--no-deps"))));
  check(() => assert.ok(mixedSteps.some((s) => s.args[0] === "check" && s.args.includes("flowy-desktop"))));

  // When flowy-desktop is already tested + clippy'd, skip redundant trailing cargo check -p flowy-desktop
  const withDesktopSteps = buildVerificationSteps({
    crates: ["flowy-ui", "flowy-desktop"],
    dag,
    hasNextest: true,
    runtime: "bun",
  });
  check(() => assert.equal(withDesktopSteps.some((s) => s.args[0] === "check" && s.args.includes("flowy-desktop")), false));

  const fallbackSteps = buildVerificationSteps({
    crates: ["flowy-agent"],
    dag,
    hasNextest: false,
    runtime: "bun",
  });
  check(() => assert.ok(fallbackSteps.some((s) => s.args[0] === "test" && s.args.includes("flowy-agent") && s.args.includes("--test-threads=1"))));

  // --clippy-only skips tests and trailing desktop check; --no-fast skips check-fast
  const clippyOnlySteps = buildVerificationSteps({
    crates: ["flowy-agent", "flowy-ui"],
    dag,
    hasNextest: true,
    clippyOnly: true,
    includeFast: true,
    runtime: "bun",
  });
  check(() => assert.equal(clippyOnlySteps.length, 2));
  check(() => assert.equal(clippyOnlySteps[1].args[0], "clippy"));
  check(() => assert.ok(clippyOnlySteps[1].args.includes("--all-targets") && clippyOnlySteps[1].args.includes("--no-deps")));

  const prePushClippySteps = buildVerificationSteps({
    crates: ["flowy-agent"],
    dag,
    hasNextest: true,
    clippyOnly: true,
    includeFast: false,
    runtime: "bun",
  });
  check(() => assert.equal(prePushClippySteps.length, 1));
  check(() => assert.equal(prePushClippySteps[0].args[0], "clippy"));

  const emptyNoFastSteps = buildVerificationSteps({
    crates: [],
    dag,
    hasNextest: true,
    clippyOnly: true,
    includeFast: false,
    runtime: "bun",
  });
  check(() => assert.equal(emptyNoFastSteps.length, 0));

  // selectCratesForPlan narrows --clippy-only to directSeeds on normal crate edits
  // (avoiding feature-unification thrash) while failing closed on global configs
  const agentPlan = planFromPaths(["flowy18_wip/crates/flowy-agent/src/lib.rs"], dag);
  check(() => assert.deepEqual(selectCratesForPlan(agentPlan, { clippyOnly: true }), ["flowy-agent"]));
  check(() => assert.ok(selectCratesForPlan(agentPlan, { clippyOnly: false }).length > 1));
  const clippyCfgPlan = planFromPaths(["flowy18_wip/clippy.toml"], dag);
  check(() => assert.equal(selectCratesForPlan(clippyCfgPlan, { clippyOnly: true }).length, dag.crates.length));

  // 4. Changed paths collector merges diff + staged + unstaged + untracked cleanly and fails closed on bad baseRef
  const fakeGit = (args) => {
    if (args[0] === "merge-base") return "abc123\n";
    if (args[0] === "diff" && args.includes("abc123...HEAD")) return "flowy18_wip/crates/flowy-ui/src/lib.rs\n";
    if (args[0] === "diff" && args.includes("--cached")) return "flowy18_wip/DESIGN.md\n";
    if (args[0] === "ls-files") return "flowy18_wip/scripts/verify-touched.mjs\n";
    return "flowy18_wip/crates/flowy-ui/src/lib.rs\n";
  };
  check(() =>
    assert.deepEqual(collectChangedPaths("origin/main", fakeGit), [
      "flowy18_wip/DESIGN.md",
      "flowy18_wip/crates/flowy-ui/src/lib.rs",
      "flowy18_wip/scripts/verify-touched.mjs",
    ]),
  );
  const failingGit = () => {
    throw new Error("fatal: Not a valid object name nonexistent-ref");
  };
  check(() => assert.throws(() => collectChangedPaths("nonexistent-ref", failingGit), /cannot resolve git merge-base against 'nonexistent-ref'/));

  console.log(`Flowy 1.8 verify-touched: ${assertions} contract assertions passed`);
}

function withLock(file, run, timeoutMs = 30 * 60_000) {
  const start = Date.now();
  const owner = JSON.stringify({ pid: process.pid, start, repoRoot });
  const pause = new Int32Array(new SharedArrayBuffer(4));
  let waiting = false;
  for (;;) {
    try {
      writeFileSync(file, owner, { flag: "wx" });
      break;
    } catch (error) {
      if (error.code !== "EEXIST") throw error;
      if (Date.now() - start >= timeoutMs) {
        throw new Error("Verification busy. Check the owner and Cargo processes before removing " + file);
      }
      if (!waiting) console.log("[verify-touched] waiting for " + file);
      waiting = true;
      Atomics.wait(pause, 0, 0, 250);
    }
  }
  try {
    console.log("[verify-touched] acquired after " + (Date.now() - start) + " ms, CARGO_BUILD_BUILD_DIR=" +
      (process.env.CARGO_BUILD_BUILD_DIR || "(Cargo config)"));
    return run();
  } finally {
    if (readFileSync(file, "utf8") === owner) unlinkSync(file);
  }
}

function buildDirectory(parent, workspace) {
  if (!parent) return undefined;
  if (!isAbsolute(parent)) throw new Error("flowy18.verifyBuildRoot requires an absolute path");
  const key = createHash("sha256").update(workspace).digest("hex").slice(0, 20);
  return resolve(parent, "flowy18-" + key);
}

function withCargo(run) {
  const parent = defaultGitRun(["config", "--local", "--get", "--default", "", "flowy18.verifyBuildRoot"]).trim();
  const dir = buildDirectory(parent, flowyRoot);
  if (dir) process.env.CARGO_BUILD_BUILD_DIR = dir;
  const common = defaultGitRun(["rev-parse", "--path-format=absolute", "--git-common-dir"]).trim();
  return withLock(resolve(common, "flowy18-verify.lock"), run);
}

function verifyExactTests(output, names) {
  const passed = new Set([...output.matchAll(/^test (\S+) \.\.\. ok\r?$/gm)].map((m) => m[1]));
  const missing = names.filter((name) => !passed.has(name));
  if (missing.length) throw new Error("Missing passing tests: " + missing.join(", "));
  const counts = parseExecutedTestCount(output);
  if (passed.size !== names.length || counts.passed !== names.length || counts.ran !== names.length) {
    throw new Error("Expected exactly " + names.length + " passing library tests");
  }
}

function runFocused([crate, ...requested]) {
  assertSafeCrateName(crate);
  const names = [...new Set(requested)];
  if (!names.length || names.some((name) => !/^[\p{L}\p{N}_]+(?:::[\p{L}\p{N}_]+)*$/u.test(name))) {
    throw new Error("--focus requires a crate and exact library test names from --list");
  }
  runStep({
    label: "Focused library tests (" + crate + ")",
    cmd: "cargo",
    args: ["test", "-p", crate, "--lib", "--locked", "--", "--exact", "--test-threads=1", "--color=never", ...names],
    cwd: flowyRoot,
    assertTests: true,
    exactNames: names,
  });
}

function main() {
  if (process.argv[2] === "--focus") return withCargo(() => runFocused(process.argv.slice(3)));
  const opts = parseCliArgs(process.argv.slice(2));
  if (opts.selfTestMode) {
    selfTest();
    return;
  }
  if (opts.dryRun) return verify(opts);
  return withCargo(() => verify(opts));
}

function verify(opts) {
  const dag = loadWorkspaceDag(manifestPath);
  let targetCrates;
  let reason;
  if (opts.crates) {
    for (const c of opts.crates) {
      if (!dag.crateSet.has(c)) {
        throw new Error(`unknown workspace crate: ${c}`);
      }
    }
    targetCrates = opts.crates;
    reason = `explicit --crates override (${targetCrates.join(", ")})`;
  } else {
    const changed = opts.pathsStdin
      ? parsePathsText(readFileSync(0, "utf8"))
      : collectChangedPaths(opts.baseRef);
    const emptyReason = opts.pathsStdin
      ? "no changed paths provided on stdin"
      : "no changed paths detected vs base";
    const plan = changed.length === 0
      ? { fullMatrix: false, directSeeds: [], affectedCrates: [], reason: emptyReason }
      : planFromPaths(changed, dag);
    targetCrates = selectCratesForPlan(plan, { clippyOnly: opts.clippyOnly });
    reason = plan.reason;
  }

  const hasNextest = opts.clippyOnly ? false : detectNextest();
  const steps = buildVerificationSteps({
    crates: targetCrates,
    dag,
    hasNextest,
    clippyOnly: opts.clippyOnly,
    includeFast: !opts.noFast,
  });
  console.log(`[verify-touched] ${reason}`);
  console.log(`[verify-touched] target crates (${targetCrates.length}): ${targetCrates.join(", ") || "(none)"}`);
  if (opts.dryRun) {
    for (const step of steps) {
      console.log(`  [dry-run] ${step.cmd} ${step.args.join(" ")}`);
    }
    return;
  }
  for (const step of steps) {
    runStep(step);
  }
  console.log("[verify-touched] all verification steps passed");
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
  try {
    main();
  } catch (error) {
    console.error("[verify-touched]", error.message);
    process.exitCode = error.exitCode ?? 1;
  }
}
