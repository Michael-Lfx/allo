import { describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  filterFlowy18RustPaths,
  parsePushLines,
  runPrePushCheck,
  shouldTriggerFlowy18Check,
  touchesFlowy18Paths,
} from "./pre-push-flowy18.mjs";

describe("pre-push flowy18 trigger logic", () => {
  test("ignores branch deletions (zero local oid)", () => {
    const parsed = parsePushLines(
      `refs/heads/old 0000000000000000000000000000000000000000 refs/heads/old abcdef1234567890abcdef1234567890abcdef12\n` +
      `refs/heads/feat abcdef1234567890abcdef1234567890abcdef12 refs/heads/feat 0000000000000000000000000000000000000000\n`,
    );
    expect(parsed.length).toBe(1);
    expect(parsed[0].localRef).toBe("refs/heads/feat");
  });

  test("triggers only for flowy18_wip or flowy18-ui workflow changes", () => {
    expect(touchesFlowy18Paths(["scripts/prune-build.mjs", "README.md"])).toBe(false);
    expect(touchesFlowy18Paths(["flowy18_wip/crates/flowy-app/src/lib.rs"])).toBe(true);
    expect(touchesFlowy18Paths([".github/workflows/flowy18-ui.yml"])).toBe(true);
    expect(
      shouldTriggerFlowy18Check({
        updates: [{ localRef: "a", localOid: "111", remoteRef: "b", remoteOid: "000" }],
        listChangedFiles: () => ["crates/backend/foo.rs"],
      }),
    ).toBe(false);
  });

  test("invokes runner and propagates exit code unless FLOWY_SKIP_PREPUSH_CHECK=1", () => {
    const sandbox = mkdtempSync(join(tmpdir(), "pre-push-flowy18-"));
    try {
      const fastPath = join(sandbox, "flowy18_wip", "scripts", "check-fast.mjs");
      mkdirSync(join(sandbox, "flowy18_wip", "scripts"), { recursive: true });
      writeFileSync(fastPath, "console.log('ok')\n");

      const pushLine = `refs/heads/feat ${"a".repeat(40)} refs/heads/feat ${"1".repeat(40)}\n`;
      const flowy18Files = () => ["flowy18_wip/crates/flowy-app/src/lib.rs"];

      let invokedScript = null;
      const failCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
        listChangedFiles: flowy18Files,
        runner: (scriptPath) => {
          invokedScript = scriptPath;
          return 2;
        },
      });
      expect(invokedScript).toBe(fastPath);
      expect(failCode).toBe(2);

      let skippedCalled = false;
      const skipCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: { FLOWY_SKIP_PREPUSH_CHECK: "1" },
        listChangedFiles: flowy18Files,
        runner: () => {
          skippedCalled = true;
          return 1;
        },
      });
      expect(skipCode).toBe(0);
      expect(skippedCalled).toBe(false);

      let unrelatedCalled = false;
      const unrelatedCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
        listChangedFiles: () => ["README.md"],
        runner: () => {
          unrelatedCalled = true;
          return 1;
        },
      });
      expect(unrelatedCode).toBe(0);
      expect(unrelatedCalled).toBe(false);
    } finally {
      rmSync(sandbox, { recursive: true, force: true });
    }
  });

  test("filters only Rust/Cargo/embedded-asset inputs and normalizes Windows separators", () => {
    expect(touchesFlowy18Paths(["flowy18_wip\\crates\\flowy-ui\\src\\lib.rs"])).toBe(true);
    expect(touchesFlowy18Paths([".cargo/config.toml"])).toBe(false);

    const mixed = [
      "flowy18_wip/AGENTS.md",
      "flowy18_wip/crates/flowy-agent/README.md",
      "flowy18_wip/scripts/check-fast.mjs",
      ".github/workflows/flowy18-ui.yml",
      "flowy18_wip/.config/nextest.toml",
      "flowy18_wip\\crates\\flowy-agent\\src\\lib.rs",
      "flowy18_wip/crates/flowy-agent/Cargo.toml",
      "flowy18_wip/crates/flowy-i18n/locales/zh-CN.json",
      "flowy18_wip/crates/flowy-studio/examples/fixtures/a.json",
      "flowy18_wip/crates/flowy-agent-store/src/schema/v1_initial.sql",
      "flowy18_wip/Cargo.lock",
      "flowy18_wip/clippy.toml",
      "flowy18_wip/rust-toolchain.toml",
      "flowy18_wip/.cargo/config.toml",
      ".cargo/config.toml",
      "flowy18_wip/patches/gpui/Cargo.toml",
      "flowy18_wip/brands/flowy/brand.json",
      "crates/backend/other/src/lib.rs",
    ];
    expect(filterFlowy18RustPaths(mixed)).toEqual([
      "flowy18_wip/crates/flowy-agent/src/lib.rs",
      "flowy18_wip/crates/flowy-agent/Cargo.toml",
      "flowy18_wip/crates/flowy-i18n/locales/zh-CN.json",
      "flowy18_wip/crates/flowy-studio/examples/fixtures/a.json",
      "flowy18_wip/crates/flowy-agent-store/src/schema/v1_initial.sql",
      "flowy18_wip/Cargo.lock",
      "flowy18_wip/clippy.toml",
      "flowy18_wip/rust-toolchain.toml",
      "flowy18_wip/.cargo/config.toml",
      ".cargo/config.toml",
      "flowy18_wip/patches/gpui/Cargo.toml",
      "flowy18_wip/brands/flowy/brand.json",
    ]);
    expect(filterFlowy18RustPaths(["flowy18_wip/AGENTS.md", ".github/workflows/flowy18-ui.yml"])).toEqual([]);
  });

  test("runs verify-touched --clippy-only after check-fast for Rust pushes and honors opt-outs", () => {
    const sandbox = mkdtempSync(join(tmpdir(), "pre-push-flowy18-clippy-"));
    try {
      const scriptsDir = join(sandbox, "flowy18_wip", "scripts");
      const fastPath = join(scriptsDir, "check-fast.mjs");
      const verifyPath = join(scriptsDir, "verify-touched.mjs");
      mkdirSync(scriptsDir, { recursive: true });
      writeFileSync(fastPath, "console.log('fast')\n");
      writeFileSync(verifyPath, "console.log('verify')\n");

      const pushLine = `refs/heads/feat ${"a".repeat(40)} refs/heads/feat ${"1".repeat(40)}\n`;

      // 1. Mixed Rust + workflow push: runs check-fast, then verify-touched --clippy-only with ONLY Rust paths on stdin
      const calls = [];
      const okCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
        listChangedFiles: () => [
          ".github/workflows/flowy18-ui.yml",
          "flowy18_wip/crates/flowy-agent/src/handle/mod.rs",
        ],
        runner: (scriptPath, args = [], opts = {}) => {
          calls.push({ scriptPath, args, input: opts.input ?? null });
          return 0;
        },
      });
      expect(okCode).toBe(0);
      expect(calls).toEqual([
        { scriptPath: fastPath, args: [], input: null },
        {
          scriptPath: verifyPath,
          args: ["--clippy-only", "--no-fast", "--paths-stdin"],
          input: "flowy18_wip/crates/flowy-agent/src/handle/mod.rs\n",
        },
      ]);

      // 2. Docs-only push: runs check-fast ONLY, 0 clippy calls
      const docsCalls = [];
      const docsCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
        listChangedFiles: () => ["flowy18_wip/AGENTS.md", ".github/workflows/flowy18-ui.yml"],
        runner: (scriptPath, args = []) => {
          docsCalls.push({ scriptPath, args });
          return 0;
        },
      });
      expect(docsCode).toBe(0);
      expect(docsCalls).toEqual([{ scriptPath: fastPath, args: [] }]);

      // 3. check-fast failure short-circuits clippy
      const shortCircuitCalls = [];
      const fastFail = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
        listChangedFiles: () => ["flowy18_wip/crates/flowy-agent/src/lib.rs"],
        runner: (scriptPath) => {
          shortCircuitCalls.push(scriptPath);
          return 3;
        },
      });
      expect(fastFail).toBe(3);
      expect(shortCircuitCalls).toEqual([fastPath]);

      // 4. clippy failure propagates non-zero exit code
      const clippyFail = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
        listChangedFiles: () => ["flowy18_wip/crates/flowy-agent/src/lib.rs"],
        runner: (scriptPath) => (scriptPath === verifyPath ? 101 : 0),
      });
      expect(clippyFail).toBe(101);

      // 5. FLOWY_SKIP_PREPUSH_CLIPPY=1 skips clippy while still running check-fast
      const skipClippyCalls = [];
      const skipClippyCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: { FLOWY_SKIP_PREPUSH_CLIPPY: "1" },
        listChangedFiles: () => ["flowy18_wip/crates/flowy-agent/src/lib.rs"],
        runner: (scriptPath) => {
          skipClippyCalls.push(scriptPath);
          return 0;
        },
      });
      expect(skipClippyCode).toBe(0);
      expect(skipClippyCalls).toEqual([fastPath]);
    } finally {
      rmSync(sandbox, { recursive: true, force: true });
    }
  });

  test("real subprocess invocation pipes stdin paths, forwards env, and propagates exit codes", () => {
    const sandbox = mkdtempSync(join(tmpdir(), "pre-push-flowy18-real-"));
    try {
      const scriptsDir = join(sandbox, "flowy18_wip", "scripts");
      const fastPath = join(scriptsDir, "check-fast.mjs");
      const verifyPath = join(scriptsDir, "verify-touched.mjs");
      const recordPath = join(sandbox, "verify-record.json");
      mkdirSync(scriptsDir, { recursive: true });
      writeFileSync(fastPath, "process.exit(0);\n");
      writeFileSync(
        verifyPath,
        `import { readFileSync, writeFileSync } from "node:fs";\n` +
          `const stdin = readFileSync(0, "utf8");\n` +
          `writeFileSync(${JSON.stringify(recordPath)}, JSON.stringify({ argv: process.argv.slice(2), stdin, marker: process.env.FLOWY_TEST_ENV_MARKER }));\n` +
          `process.exit(Number(process.env.FLOWY_TEST_EXIT_CODE ?? 0));\n`,
      );

      const pushLine = `refs/heads/feat ${"a".repeat(40)} refs/heads/feat ${"1".repeat(40)}\n`;
      const okCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: { ...process.env, FLOWY_TEST_ENV_MARKER: "propagated-ok", FLOWY_TEST_EXIT_CODE: "0" },
        listChangedFiles: () => [
          "flowy18_wip/AGENTS.md",
          "flowy18_wip/crates/flowy-agent/src/lib.rs",
        ],
      });
      expect(okCode).toBe(0);
      const rec = JSON.parse(readFileSync(recordPath, "utf8"));
      expect(rec).toEqual({
        argv: ["--clippy-only", "--no-fast", "--paths-stdin"],
        stdin: "flowy18_wip/crates/flowy-agent/src/lib.rs\n",
        marker: "propagated-ok",
      });

      const failCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: { ...process.env, FLOWY_TEST_ENV_MARKER: "fail-case", FLOWY_TEST_EXIT_CODE: "101" },
        listChangedFiles: () => ["flowy18_wip/crates/flowy-agent/src/lib.rs"],
      });
      expect(failCode).toBe(101);
    } finally {
      rmSync(sandbox, { recursive: true, force: true });
    }
  });
});
