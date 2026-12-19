import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { join } from "node:path";

export async function selfTest(runChecks) {
  let cases = 0;
  async function scenario({ diff = true, ui = 0, fmt = 0, ready = true, cancel, first, missing, expected }) {
    const signals = new EventEmitter();
    const log = [];
    const output = { log: (s) => log.push(s), error: (s) => log.push(s) };
    let scan;
    let format;
    let hasDiff = false;
    let finished = false;
    const calls = [];
    const spawnChild = (cmd, args, opts) => {
      const child = new EventEmitter();
      assert.equal(opts.windowsHide, true);
      calls.push([cmd, ...args]);
      if (cmd === "cargo") {
        assert.equal(scan?.ready, true);
        assert.equal(scan.closed, undefined);
        assert.equal(format, undefined);
        assert.deepEqual(args, ["fmt", "--manifest-path", join(opts.cwd, "flowy18_wip", "Cargo.toml"), "--all", "--", "--check"]);
        if (missing === "fmt") throw new Error("fmt missing");
        format = child;
      } else if (args[0].endsWith("check-ui-contracts.mjs") && !args.includes("--self-test")) {
        assert.ok(opts.stdio.includes("ipc"));
        scan = child;
      } else {
        if (cmd === "git") {
          assert.ok(scan.closed && format.closed);
          assert.deepEqual(args, ["diff", "--check"]);
          hasDiff = true;
        }
        queueMicrotask(() => child.emit("close", 0));
      }
      return child;
    };
    const result = runChecks({ diff, spawnChild, signals, output }).then((code) => {
      finished = true;
      return code;
    });
    const tick = () => new Promise((resolve) => setImmediate(resolve));
    await tick();
    assert.ok(scan);
    assert.equal(format, undefined);
    assert.deepEqual(calls.map(([cmd, ...args]) => {
      assert.equal(cmd, process.execPath);
      return args.join(" ").replace("flowy18_wip/scripts/", "");
    }), [
      "check-fast.mjs --self-test",
      "check-ui-contracts.mjs --self-test",
      "check-docs-and-scroll.mjs --self-test",
      "check-docs-and-scroll.mjs",
      "ci-dag-plan.mjs --self-test",
      "ci-cache-gc.mjs --self-test",
      "verify-touched.mjs --self-test",
      "check-ui-contracts.mjs",
    ]);
    if (cancel === "before") signals.emit("SIGINT");
    if (ready && missing !== "ui") {
      scan.ready = true;
      scan.emit("message", "ui-dag-ok");
      scan.emit("message", "ui-dag-ok");
    }
    if (cancel === "during") signals.emit("SIGTERM");
    const close = (child, code) => {
      child.closed = true;
      if (child === scan && missing === "ui") child.emit("error", new Error("ui missing"));
      child.emit("close", code, code === null ? "SIGTERM" : null);
    };
    if (format) {
      if (first === "fmt") close(format, fmt);
      else close(scan, ui);
      await tick();
      assert.equal(finished, false);
      if (first === "fmt") close(scan, ui);
      else close(format, fmt);
    } else {
      close(scan, ui);
    }
    assert.equal(await result, expected, log.join("\n"));
    const formatExpected = ready && missing !== "ui" && cancel !== "before";
    assert.equal(calls.filter(([cmd]) => cmd === "cargo").length, Number(formatExpected));
    assert.equal(hasDiff, diff && expected === 0);
    if (ui !== 0 || missing === "ui") assert.ok(log.some((s) => s.includes("UI contracts failed")));
    if (fmt !== 0 || missing === "fmt") assert.ok(log.some((s) => s.includes("Rustfmt check failed")));
    assert.equal(signals.listenerCount("SIGINT") + signals.listenerCount("SIGTERM"), 0);
    cases++;
  }
  await scenario({ expected: 0 });
  await scenario({ first: "fmt", diff: false, expected: 0 });
  await scenario({ ui: 7, expected: 7 });
  await scenario({ fmt: 8, first: "fmt", expected: 8 });
  await scenario({ ui: 7, fmt: 8, first: "fmt", expected: 7 });
  await scenario({ ui: 7, fmt: 8, expected: 7 });
  await scenario({ ready: false, ui: 9, expected: 9 });
  await scenario({ ready: false, expected: 1 });
  await scenario({ cancel: "before", expected: 130 });
  await scenario({ cancel: "during", expected: 143 });
  await scenario({ missing: "ui", expected: 1 });
  await scenario({ missing: "fmt", expected: 1 });
  await scenario({ fmt: null, expected: 1 });
  await scenario({ ui: null, expected: 1 });
  console.log("Flowy 1.8 fast runner: " + cases + " scenarios passed");
}
