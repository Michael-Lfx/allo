#!/usr/bin/env bun
import { spawn } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const flowyRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repoRoot = resolve(flowyRoot, "..");

function script(label, name, ...args) {
  return { label, cmd: process.execPath, args: [`flowy18_wip/scripts/${name}.mjs`, ...args] };
}

const before = [
  script("Fast check runner self-test", "check-fast", "--self-test"),
  script("UI contracts self-test", "check-ui-contracts", "--self-test"),
  script("Docs & contract ledgers self-test", "check-docs-and-scroll", "--self-test"),
  script("Docs & contract ledgers", "check-docs-and-scroll"),
  script("CI DAG planner self-test", "ci-dag-plan", "--self-test"),
  script("CI cache GC self-test", "ci-cache-gc", "--self-test"),
  script("verify-touched self-test", "verify-touched", "--self-test"),
];
const ui = script("UI contracts", "check-ui-contracts");
const fmt = { label: "Rustfmt check", cmd: "cargo", args: ["fmt", "--manifest-path", join(flowyRoot, "Cargo.toml"), "--all", "--", "--check"] };
const git = { label: "Git whitespace / conflict check", cmd: "git", args: ["diff", "--check"] };

async function runChecks({ diff, spawnChild = spawn, signals = process, output = console }) {
  const total = before.length + 2 + Number(diff);
  let index = 0;
  let cancelled = 0;
  const cancel = (code) => {
    cancelled ||= code;
    output.error("[flowy18 check-fast] cancelled, waiting for active checks");
  };
  const interrupt = () => cancel(130);
  const terminate = () => cancel(143);

  async function run(step, onReady) {
    const prefix = `[flowy18 check-fast] [${++index}/${total}] ${step.label}`;
    output.log(prefix + "...");
    const start = performance.now();
    const elapsed = () => Math.round(performance.now() - start);
    try {
      const child = spawnChild(step.cmd, step.args, {
        cwd: repoRoot,
        stdio: onReady ? ["inherit", "inherit", "inherit", "ipc"] : "inherit",
        windowsHide: true,
      });
      if (onReady) child.once("message", onReady);
      let failure;
      child.on("error", (err) => { failure = err; });
      const [code, signal] = await new Promise((resolve) => {
        child.once("close", (code, signal) => resolve([code, signal]));
      });
      if (onReady) child.off("message", onReady);
      if (failure) throw failure;
      if (code !== 0) {
        output.error(`${prefix} failed with ${signal ?? code} (${elapsed()} ms)`);
        return code ?? 1;
      }
      output.log(`${prefix} done (${elapsed()} ms)`);
      return 0;
    } catch (error) {
      output.error(`${prefix} failed to invoke ${step.cmd} (${elapsed()} ms): ${error.message}`);
      return 1;
    }
  }

  signals.on("SIGINT", interrupt);
  signals.on("SIGTERM", terminate);
  try {
    for (const step of before) {
      const code = await run(step);
      if (cancelled || code) return cancelled || code;
    }

    let formatting;
    const uiCode = await run(ui, (message) => {
      if (!cancelled && message === "ui-dag-ok") formatting = run(fmt);
    });
    const fmtCode = await formatting;
    if (cancelled || uiCode || fmtCode) return cancelled || uiCode || fmtCode;
    if (!formatting) {
      output.error("[flowy18 check-fast] UI did not confirm Cargo metadata completion");
      return 1;
    }
    const diffCode = diff ? await run(git) : 0;
    return cancelled || diffCode;
  } finally {
    signals.off("SIGINT", interrupt);
    signals.off("SIGTERM", terminate);
  }
}

if (process.argv.includes("--self-test")) {
  const { selfTest } = await import("./lib/fast-checks-tests.mjs");
  await selfTest(runChecks);
} else {
  const started = performance.now();
  process.exitCode = await runChecks({ diff: process.argv.includes("--diff") });
  if (!process.exitCode) {
    console.log(`[flowy18 check-fast] all fast checks passed (${Math.round(performance.now() - started)} ms)`);
  }
}
