#!/usr/bin/env bun
/** Fast (~2s) local preflight gate for flowy18_wip. */
import { spawnSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const flowyRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repoRoot = resolve(flowyRoot, "..");

const steps = [
  { label: "UI contracts self-test", cmd: process.execPath, args: ["flowy18_wip/scripts/check-ui-contracts.mjs", "--self-test"], cwd: repoRoot },
  { label: "UI contracts", cmd: process.execPath, args: ["flowy18_wip/scripts/check-ui-contracts.mjs"], cwd: repoRoot },
  { label: "Docs & contract ledgers self-test", cmd: process.execPath, args: ["flowy18_wip/scripts/check-docs-and-scroll.mjs", "--self-test"], cwd: repoRoot },
  { label: "Docs & contract ledgers", cmd: process.execPath, args: ["flowy18_wip/scripts/check-docs-and-scroll.mjs"], cwd: repoRoot },
  { label: "CI DAG planner self-test", cmd: process.execPath, args: ["flowy18_wip/scripts/ci-dag-plan.mjs", "--self-test"], cwd: repoRoot },
  { label: "CI cache GC self-test", cmd: process.execPath, args: ["flowy18_wip/scripts/ci-cache-gc.mjs", "--self-test"], cwd: repoRoot },
  { label: "verify-touched self-test", cmd: process.execPath, args: ["flowy18_wip/scripts/verify-touched.mjs", "--self-test"], cwd: repoRoot },
  { label: "Rustfmt check", cmd: "cargo", args: ["fmt", "--manifest-path", join(flowyRoot, "Cargo.toml"), "--all", "--", "--check"], cwd: repoRoot },
];

if (process.argv.includes("--diff")) {
  steps.push({ label: "Git whitespace / conflict check", cmd: "git", args: ["diff", "--check"], cwd: repoRoot });
}

const started = performance.now();
for (const [index, step] of steps.entries()) {
  const prefix = `[flowy18 check-fast] [${index + 1}/${steps.length}] ${step.label}`;
  console.log(prefix + "...");
  const start = performance.now();
  const result = spawnSync(step.cmd, step.args, {
    cwd: step.cwd,
    stdio: "inherit",
    windowsHide: true,
  });
  const elapsed = Math.round(performance.now() - start);
  if (result.error) {
    console.error(`${prefix} failed to invoke ${step.cmd} (${elapsed} ms): ${result.error.message}`);
    process.exit(1);
  }
  if (result.status !== 0) {
    console.error(`${prefix} failed with ${result.signal ?? result.status} (${elapsed} ms)`);
    process.exit(result.status ?? 1);
  }
  console.log(`${prefix} done (${elapsed} ms)`);
}

console.log(`[flowy18 check-fast] all fast checks passed (${Math.round(performance.now() - started)} ms)`);
