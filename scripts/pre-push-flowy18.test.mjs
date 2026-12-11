import { describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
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
});
