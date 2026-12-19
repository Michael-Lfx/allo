import { describe, expect, test } from "bun:test";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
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

  test("triggers for flowy18_wip, workflow, .cargo, and shared CI helper changes", () => {
    expect(touchesFlowy18Paths(["scripts/prune-build.mjs", "README.md"])).toBe(false);
    expect(touchesFlowy18Paths(["flowy18_wip/crates/flowy-app/src/lib.rs"])).toBe(true);
    expect(touchesFlowy18Paths([".github/workflows/flowy18-ui.yml"])).toBe(true);
    expect(touchesFlowy18Paths([".cargo/config.toml"])).toBe(true);
    expect(touchesFlowy18Paths(["scripts/ci-apt-install.mjs"])).toBe(true);
    expect(touchesFlowy18Paths(["scripts/ci-use-crates-io.mjs"])).toBe(true);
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

  test("passes bundled skill Markdown to verify-touched while excluding ordinary docs", () => {
    const repoRoot = resolve(fileURLToPath(new URL("../", import.meta.url)));
    const skillRoot = "flowy18_wip/crates/flowy-skills";
    const scripts = join(repoRoot, "flowy18_wip", "scripts");
    const fastScript = join(scripts, "check-fast.mjs");
    const verifyScript = join(scripts, "verify-touched.mjs");
    const source = readFileSync(join(repoRoot, skillRoot, "src/official.rs"), "utf8");
    const assets = [...source.matchAll(/include_str!\(\s*"\.\.\/(assets\/official\/[^"]+\.md)"/g)]
      .map(([, file]) => skillRoot + "/" + file);
    expect(assets.length).toBeGreaterThanOrEqual(6);

    const pushLine = "refs/heads/topic 111 refs/heads/topic 000\n";
    for (const path of assets) {
      const winPath = path.replaceAll("/", "\\");
      expect(filterFlowy18RustPaths([path, winPath, skillRoot + "/README.md"])).toEqual([path]);

      const calls = [];
      const status = runPrePushCheck({
        repoRoot,
        remoteName: "origin",
        env: {},
        stdinText: pushLine,
        listChangedFiles: () => [path, winPath, skillRoot + "/README.md"],
        runner: (file, args, opts) => {
          calls.push([file, args, opts.input]);
          return 0;
        },
      });
      expect(status).toBe(0);
      expect(calls).toEqual([
        [fastScript, [], undefined],
        [verifyScript, ["--clippy-only", "--no-fast", "--paths-stdin"], path + "\n"],
      ]);
    }

    // Ordinary README.md (outside assets/official/) triggers check-fast only.
    const readmeCalls = [];
    const readmeStatus = runPrePushCheck({
      repoRoot,
      remoteName: "origin",
      env: {},
      stdinText: pushLine,
      listChangedFiles: () => [skillRoot + "/README.md", skillRoot + "/assets/README.md"],
      runner: (file, args, opts) => {
        readmeCalls.push([file, args, opts.input]);
        return 0;
      },
    });
    expect(readmeStatus).toBe(0);
    expect(readmeCalls).toEqual([[fastScript, [], undefined]]);

    // Adjacent official-skills.json is also a compiled include_str! input.
    const catalogPath = skillRoot + "/assets/official-skills.json";
    expect(filterFlowy18RustPaths([catalogPath, catalogPath.replaceAll("/", "\\")])).toEqual([catalogPath]);
    const catalogCalls = [];
    const catalogStatus = runPrePushCheck({
      repoRoot,
      remoteName: "origin",
      env: {},
      stdinText: pushLine,
      listChangedFiles: () => [catalogPath, catalogPath.replaceAll("/", "\\")],
      runner: (file, args, opts) => {
        catalogCalls.push([file, args, opts.input]);
        return 0;
      },
    });
    expect(catalogStatus).toBe(0);
    expect(catalogCalls).toEqual([
      [fastScript, [], undefined],
      [verifyScript, ["--clippy-only", "--no-fast", "--paths-stdin"], catalogPath + "\n"],
    ]);

    // check-fast failure short-circuits verify-touched and propagates exact exit code.
    const failCalls = [];
    const failStatus = runPrePushCheck({
      repoRoot,
      remoteName: "origin",
      env: {},
      stdinText: pushLine,
      listChangedFiles: () => [assets[0]],
      runner: (file) => {
        failCalls.push(file);
        return 7;
      },
    });
    expect(failStatus).toBe(7);
    expect(failCalls).toEqual([fastScript]);
  });

  test("filters only Rust/Cargo/embedded-asset inputs and normalizes Windows separators", () => {
    expect(touchesFlowy18Paths(["flowy18_wip\\crates\\flowy-ui\\src\\lib.rs"])).toBe(true);
    expect(touchesFlowy18Paths([".cargo\\config.toml"])).toBe(true);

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

  test("triggers verify-touched clippy for .cargo/config.toml and fast-only for shared CI helpers", () => {
    const sandbox = mkdtempSync(join(tmpdir(), "pre-push-flowy18-cargo-"));
    try {
      const scriptsDir = join(sandbox, "flowy18_wip", "scripts");
      const fastPath = join(scriptsDir, "check-fast.mjs");
      const verifyPath = join(scriptsDir, "verify-touched.mjs");
      mkdirSync(scriptsDir, { recursive: true });
      writeFileSync(fastPath, "console.log('fast')\n");
      writeFileSync(verifyPath, "console.log('verify')\n");

      const pushLine = `refs/heads/feat ${"a".repeat(40)} refs/heads/feat ${"1".repeat(40)}\n`;

      const cargoCalls = [];
      const cargoCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
        listChangedFiles: () => [".cargo/config.toml"],
        runner: (scriptPath, args = [], opts = {}) => {
          cargoCalls.push({ scriptPath, args, input: opts.input ?? null });
          return 0;
        },
      });
      expect(cargoCode).toBe(0);
      expect(cargoCalls).toEqual([
        { scriptPath: fastPath, args: [], input: null },
        {
          scriptPath: verifyPath,
          args: ["--clippy-only", "--no-fast", "--paths-stdin"],
          input: ".cargo/config.toml\n",
        },
      ]);

      const helperCalls = [];
      const helperCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
        listChangedFiles: () => ["scripts/ci-apt-install.mjs", "scripts/ci-use-crates-io.mjs"],
        runner: (scriptPath, args = []) => {
          helperCalls.push({ scriptPath, args });
          return 0;
        },
      });
      expect(helperCode).toBe(0);
      expect(helperCalls).toEqual([{ scriptPath: fastPath, args: [] }]);
    } finally {
      rmSync(sandbox, { recursive: true, force: true });
    }
  });

  test("reads a shared commit once per push, checks every new ref and fails on a bad later ref", () => {
    const repo = mkdtempSync(join(tmpdir(), "pre-push refs "));
    try {
      const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^GIT_/i.test(key)));
      env.GIT_CONFIG_NOSYSTEM = "1";
      env.GIT_CONFIG_GLOBAL = join(repo, "empty.gitconfig");
      env.GIT_AUTHOR_NAME = env.GIT_COMMITTER_NAME = "Test User";
      env.GIT_AUTHOR_EMAIL = env.GIT_COMMITTER_EMAIL = "test@example.com";
      const git = (...args) => execFileSync("git", args, { cwd: repo, env, encoding: "utf8", windowsHide: true }).trim();
      git("init", "-q");
      const scripts = join(repo, "flowy18_wip", "scripts");
      mkdirSync(scripts, { recursive: true });
      const hook = join(repo, "scripts", "pre-push-flowy18.mjs");
      mkdirSync(join(repo, "scripts"));
      writeFileSync(hook, readFileSync(new URL("./pre-push-flowy18.mjs", import.meta.url)));
      writeFileSync(join(scripts, "check-fast.mjs"), 'console.log("fast");');
      writeFileSync(join(scripts, "verify-touched.mjs"), 'import { readFileSync } from "node:fs"; process.stdout.write(readFileSync(0));');

      function commit(path) {
        writeFileSync(join(repo, path), "input");
        git("add", path);
        git("commit", "-qm", "test: add " + path);
        return git("rev-parse", "HEAD");
      }
      const first = commit("flowy18_wip/Cargo.toml");
      const second = commit("flowy18_wip/Cargo.lock");
      const trace = join(repo, "git.trace");
      const zero = "0".repeat(first.length);
      const run = (tip) => spawnSync(process.execPath, [hook, "origin"], {
        cwd: repo,
        input: "refs/heads/a " + first + " refs/heads/a " + zero + "\nrefs/heads/b " + tip + " refs/heads/b " + zero + "\n",
        env: { ...env, GIT_TRACE2_EVENT: trace, FLOWY_SKIP_PREPUSH_CHECK: "", FLOWY_SKIP_PREPUSH_CLIPPY: "" },
        encoding: "utf8",
        windowsHide: true,
      });
      for (let n = 0; n < 2; n++) {
        writeFileSync(trace, "");
        const result = run(second);
        expect(result.status).toBe(0);
        expect(result.stdout.trim().split(/\r?\n/)).toEqual(["fast", "flowy18_wip/Cargo.toml", "flowy18_wip/Cargo.lock"]);
        const starts = readFileSync(trace, "utf8").trim().split(/\r?\n/).map((line) => JSON.parse(line))
          .filter((event) => event.event === "start").map((event) => event.argv);
        expect(starts.filter((args) => args.includes("rev-list"))).toHaveLength(2);
        expect(starts.filter((args) => args.includes("diff-tree")).map((args) => args.at(-1))).toEqual([first, second]);
      }
      const failed = run("f".repeat(first.length));
      expect(failed.status).toBe(1);
      expect(failed.stderr).toContain("[pre-push] ERROR:");
      expect(failed.stdout).toBe("");
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  }, 60_000);

  test("fails closed when git rev-list fails unless FLOWY_SKIP_PREPUSH_CHECK=1", () => {
    const sandbox = mkdtempSync(join(tmpdir(), "pre-push-flowy18-gitfail-"));
    try {
      const scriptsDir = join(sandbox, "flowy18_wip", "scripts");
      mkdirSync(scriptsDir, { recursive: true });
      writeFileSync(join(scriptsDir, "check-fast.mjs"), "process.exit(0);\n");

      const pushLine = `refs/heads/feat ${"deadbeef".repeat(5)} refs/heads/feat ${"0".repeat(40)}\n`;
      const failCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: {},
      });
      expect(failCode).toBe(1);

      const skipCode = runPrePushCheck({
        repoRoot: sandbox,
        remoteName: "origin",
        stdinText: pushLine,
        env: { FLOWY_SKIP_PREPUSH_CHECK: "1" },
      });
      expect(skipCode).toBe(0);
    } finally {
      rmSync(sandbox, { recursive: true, force: true });
    }
  });

  test("executes direct CLI entrypoint under Node even with alternate Windows drive-letter casing", () => {
    const rawScriptPath = resolve(fileURLToPath(new URL("./pre-push-flowy18.mjs", import.meta.url)));
    const invokedScriptPath =
      process.platform === "win32" && /^[A-Z]:/.test(rawScriptPath)
        ? `${rawScriptPath[0].toLowerCase()}${rawScriptPath.slice(1)}`
        : rawScriptPath;
    const badPushLine = `refs/heads/feat ${"deadbeef".repeat(5)} refs/heads/feat ${"0".repeat(40)}\n`;
    const res = spawnSync("node", [invokedScriptPath, "origin"], {
      input: badPushLine,
      env: { ...process.env, FLOWY_SKIP_PREPUSH_CHECK: "" },
      encoding: "utf8",
      windowsHide: true,
    });
    expect(res.error).toBeUndefined();
    expect(res.status).toBe(1);
    expect(res.stderr).toContain("[pre-push] ERROR:");
  });
});
