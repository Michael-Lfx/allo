import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { disableRsproxyMirror } from "./ci-use-crates-io.mjs";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const SCRIPT = join(ROOT, "scripts", "ci-use-crates-io.mjs");

describe("disableRsproxyMirror", () => {
  test("removes the replace-with chain from the committed config", () => {
    const input = readFileSync(join(ROOT, ".cargo", "config.toml"), "utf8");
    const out = disableRsproxyMirror(input);
    expect(out).not.toContain("replace-with");
    expect(out).not.toContain("[source.crates-io]");
    expect(out).not.toContain("[source.rsproxy-sparse]");
    expect(out).not.toContain("sparse+https://rsproxy.cn/index/");
    expect(out).toContain("[net]");
    expect(out).toContain("build-dir");
  });

  test("fails when the committed mirror chain is missing", () => {
    expect(() => disableRsproxyMirror("[net]\ngit-fetch-with-cli = true\n")).toThrow(/rsproxy/);
  });

  test("runs directly under Node against a target config file (fail-closed)", () => {
    const sandbox = mkdtempSync(join(tmpdir(), "ci-use-crates-io-"));
    try {
      const cfgPath = join(sandbox, "config.toml");
      writeFileSync(cfgPath, readFileSync(join(ROOT, ".cargo", "config.toml"), "utf8"));

      const ok = spawnSync("node", [SCRIPT, cfgPath], { encoding: "utf8", windowsHide: true });
      expect(ok.status).toBe(0);
      expect(ok.stdout).toContain("disabled rsproxy crates-io mirror");
      const rewritten = readFileSync(cfgPath, "utf8");
      expect(rewritten).not.toContain("rsproxy-sparse");
      expect(rewritten).toContain("[net]");

      // Re-running on an already-stripped config must fail closed with non-zero exit.
      const fail = spawnSync("node", [SCRIPT, cfgPath], { encoding: "utf8", windowsHide: true });
      expect(fail.status).not.toBe(0);
      expect(fail.stderr).toMatch(/rsproxy/);
    } finally {
      rmSync(sandbox, { recursive: true, force: true });
    }
  });
});
