import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import * as backend from "./check-pa-backend.mjs";
const { plan } = backend;

test("B1.1 host-only change selects the Windows executable even outside crates/", () => {
  expect(plan(["desktop/build.rs"], false)).toContain("flowy-pa-desktop");
});

test("root locks, renamed inputs, prompts and unclassified paths cannot skip Rust", () => {
  for (const files of [
    ["Cargo.lock"], ["crates/work/src/prompts/report.md"],
    ["desktop/src/main.rs", "docs/old.md"], ["unknown"], [],
  ]) {
    expect(plan(files, true)).toEqual(["workspace", "flowy-pa-desktop"]);
  }
  expect(plan(["docs/TDD.md", "README.md"], true)).toEqual([]);
});

test("PR template joins collaboration docs while other .github and non-doc paths still check all", () => {
  const pr899 = [
    ".github/pull_request_template.md", "AGENTS.md", "CONTRIBUTING.md",
    "README.md", "docs/TEAM.md", "docs/WORK-ORDERS.md",
  ];
  expect(plan(pr899, true, true)).toEqual([]);
  expect(plan([".github/pull_request_template.md"], false, false)).toEqual([]);
  expect(plan(pr899.slice(1), true, true)).toEqual([]);
  for (const extra of [
    [".github/other.md"], [".github/PULL_REQUEST_TEMPLATE.md"],
    [".github/pull_request_template.md.bak"], ["./.github/pull_request_template.md"],
    [".github/workflows/pa-backend.yml"], ["crates/work/src/prompts/report.md"],
    ["docs/contract-v1.examples.json"], ["Cargo.lock"],
    ["crates/work/src/renamed.rs", "docs/moved.md"],
    [".github/pull_request_template.md", "scripts/moved.md"],
    [""], ["unknown"], [".github/pull_request_template.md "],
  ]) {
    expect(plan([...pr899, ...extra], true, true)).toEqual(["frontend", "workspace", "flowy-pa-desktop"]);
    expect(plan([...pr899, ...extra], true, false)).toEqual(["workspace", "flowy-pa-desktop"]);
    expect(plan([...pr899, ...extra], false, false)).toEqual(["workspace"]);
  }
});

test("docs-only runs still pass the required GitHub summary gate", () => {
  const sha = "c".repeat(40);
  const required = plan([".github/pull_request_template.md", "README.md"], true, true);
  expect(required).toEqual([]);
  backend.assertComplete(required, sha, { outcome: "success", outputs: { sha } });
  for (const outcome of ["skipped", "cancelled", "failure"]) {
    expect(() => backend.assertComplete(required, sha, { outcome, outputs: { sha } })).toThrow();
  }
  expect(() => backend.assertComplete(required, sha, { outcome: "success", outputs: { sha: "d".repeat(40) } })).toThrow();
});

test("workflow cancels only superseded PR runs and keeps permissions and summary gate", () => {
  const yaml = readFileSync(".github/workflows/pa-backend.yml", "utf8");
  expect(yaml).toContain("permissions:\n  contents: read");
  expect(yaml).not.toContain("paths-ignore");
  expect(yaml).toContain("group: ${{ github.workflow }}-${{ github.event.pull_request.number || github.run_id }}");
  expect(yaml).toContain("cancel-in-progress: ${{ github.event_name == 'pull_request' }}");
  expect(yaml).toContain("if: always()");
  expect(yaml).toContain("--summary");
});

test("a backend-only candidate needs no placeholder desktop crate", () => {
  expect(plan(["crates/flowy-pa-client/src/lib.rs"], false)).toEqual(["workspace"]);
});

test("a shared checkout builds web assets before verifying the host", () => {
  for (const paths of [
    ["crates/flowy-pa-client/src/ipc.rs"], ["frontend/desktop-bridge/src/index.ts"],
    ["docs/contract-v1.examples.json"], ["bun.lock"], ["desktop/build.rs"], [],
  ]) {
    expect(plan(paths, true, true)).toEqual(["frontend", "workspace", "flowy-pa-desktop"]);
  }
  expect(plan(["frontend/assistant-web/src/shell.css"], false, true)).toEqual(["frontend", "workspace"]);
  expect(plan(["docs/TDD.md"], true, true)).toEqual([]);
  expect(plan(["bun.lock"], false, false)).toEqual(["frontend", "workspace"]);
  expect(plan(["frontend/assistant-web/package.json", "old/site.txt"], true, false))
    .toEqual(["frontend", "workspace", "flowy-pa-desktop"]);
});

test("a required frontend check cannot disappear from the final receipt", () => {
  const sha = "b".repeat(40);
  const required = ["frontend", "workspace"];
  const verify = frontend => backend.assertComplete(required, sha, { outcome: "success", outputs: { sha, frontend } });
  expect(() => verify(undefined)).toThrow();
  expect(() => verify("a".repeat(40))).toThrow();
  verify(sha);
});

function cargoTree(...args) {
  const result = Bun.spawnSync(["cargo", "tree", "--locked", "--prefix", "none", ...args]);
  if (result.exitCode !== 0) throw new Error(result.stderr.toString());
  return result.stdout.toString();
}

for (const pkg of ["flowy-pa-client", "flowy-pa-harness"]) {
  test(pkg + " remains headless with default, optional, build and dev dependencies", () => {
    for (const features of [[], ["--all-features", "--target", process.env.GITHUB_ACTIONS ? "all" : "x86_64-pc-windows-msvc"]]) {
      const tree = cargoTree("-p", pkg, ...features);
      expect(tree).toMatch(/^rpi-agent /m);
      expect(tree).not.toMatch(/^(gpui\S*|flowy-ui|nomifun-app|tauri\S*|flowy-pa-desktop) /m);
      if (pkg === "flowy-pa-harness") expect(tree).not.toMatch(/^(flowy-account|flowy-pa-client) /m);
    }
  }, 120_000);
}

test("Windows production graph excludes dev-only features and old hosts", () => {
  const tree = cargoTree("--workspace", "--target", "x86_64-pc-windows-msvc",
    "--edges", "normal,build", "--format", "{p}::{f}");
  expect(tree).toMatch(/^flowy-http .*::/m);
  backend.checkProduction(tree);
}, 120_000);

test("a missing baseline forces the entire available backend, with a reason", () => {
  const diff = backend.changeSet("0".repeat(40), "HEAD");
  expect(diff.reason).toContain("baseline");
  expect(plan(diff.paths, true)).toEqual(["workspace", "flowy-pa-desktop"]);
  expect(backend.changeSet("HEAD", "HEAD").reason).toContain("unchanged");
});

test("host changes cannot pass without a successful build and matching upload", () => {
  const sha = "a".repeat(40);
  const required = plan(["desktop/build.rs"], false);
  const build = { outcome: "success", outputs: { sha, exe: "flowy-pa-desktop.exe" } };
  const upload = { outcome: "success", outputs: { "artifact-id": "72" } };
  const verify = (checks, artifact) => backend.assertComplete(required, sha, checks, artifact);
  verify(build, upload);
  for (const outcome of ["cancelled", "skipped", "failure"]) {
    expect(() => verify({ ...build, outcome }, upload)).toThrow();
    expect(() => verify(build, { ...upload, outcome })).toThrow();
  }
  expect(() => verify(build)).toThrow();
  expect(() => verify(undefined, upload)).toThrow();
  expect(() => verify({ ...build, outputs: { ...build.outputs, sha: "b".repeat(40) } }, upload)).toThrow();
  expect(() => verify({ ...build, outputs: { sha } }, upload)).toThrow();
  backend.assertComplete(["workspace"], sha, { outcome: "success", outputs: { sha } });
});

test("a Windows host must identify its own embedded assets before upload", () => {
  const host = { identifier: "com.flowy.pa", icon: true, frontend: false, entry: null, assets: {} };
  backend.checkHost(host, null);
  for (const report of [
    { ...host, identifier: "com.flowy.desktop" },
    { ...host, icon: false },
    { ...host, frontend: true },
    { ...host, frontend: "true" },
    { ...host, entry: "<html></html>" },
    { ...host, assets: { "assets/app.js": "unexpected" } },
  ]) {
    expect(() => backend.checkHost(report, null)).toThrow();
  }
  expect(() => backend.checkHost(host, { assets: {}, entry: "<html></html>" })).toThrow();
});

test("normal and build dependencies must not enable test-only features", () => {
  backend.checkProduction("flowy-http v0.1.0::\n");
  expect(() => backend.checkProduction("flowy-http v0.1.0::test-support (*)\n")).toThrow("test-support");
});

test("a previous web build cannot pass with the current product identifier", () => {
  const entry = '<!doctype html><html><head><title>Flowy</title><script src="./assets/app.js"></script></head><body></body></html>';
  const dist = { entry, assets: { "index.html": Bun.SHA256.hash(entry, "hex"), "assets/app.js": "1".repeat(64) } };
  const report = html => ({
    identifier: "com.flowy.pa", icon: true, frontend: true, entry: html,
    assets: { ...dist.assets, "index.html": Bun.SHA256.hash(html, "hex") },
  });
  backend.checkHost(report(entry.replace("doctype", "DOCTYPE").replace("<script ", '<script nonce="local" ')), dist);
  for (const stale of [
    report(entry.replace("<!doctype html>", "")),
    report(entry.replace("app.js", "old.js")),
    report(entry.replace("Flowy", "Previous")),
    { ...report(entry), assets: { ...dist.assets, "assets/app.js": "2".repeat(64) } },
    { ...report(entry), assets: { "index.html": dist.assets["index.html"] } },
    { ...report(entry), assets: { ...dist.assets, "assets/old.css": "3".repeat(64) } },
    { ...report(entry), entry: null },
  ]) expect(() => backend.checkHost(stale, dist)).toThrow();
});

test("the desktop package must belong to the root workspace at its own manifest", () => {
  const host = { id: "host", name: "flowy-pa-desktop", manifest_path: "/pa/desktop/Cargo.toml" };
  const workspace = { workspace_root: "/pa", packages: [host], workspace_members: ["host"] };
  expect(backend.hasDesktop(workspace)).toBe(true);
  expect(backend.hasDesktop({ ...workspace, workspace_members: [] })).toBe(false);
  expect(backend.hasDesktop({ ...workspace, packages: [{ ...host, manifest_path: "/pa/crates/ui/Cargo.toml" }] })).toBe(false);
});

test("CI test concurrency keeps one workspace and isolates Client and new packages", () => {
  expect(backend.workspaceTest.slice(0, 4)).toEqual(["test", "--workspace", "--locked", "--all-targets"]);
  expect(backend.workspaceTest).not.toContain("--test-threads=3");
  expect(backend.workspaceTest[4]).toBe("--config");
  const { runner } = Bun.TOML.parse(backend.workspaceTest[5]).target["cfg(all())"];
  for (const [cwd, threads] of [
    ["crates/flowy-pa-harness", "3"], ["crates/flowy-pa-client", "1"], ["desktop", "1"], [".", "1"],
  ]) {
    const result = Bun.spawnSync([...runner, process.execPath, "-e",
      "console.log(process.env.RUST_TEST_THREADS)"], { cwd });
    expect(result.exitCode).toBe(0);
    expect(result.stdout.toString().trim()).toBe(threads);
  }
  expect(Bun.spawnSync([...runner, process.execPath, "-e", "process.exit(19)"]).exitCode).toBe(19);
}, 30_000);

test("CI web digest binds file names and contents, not directory enumeration order", () => {
  const assets = { "index.html": "a", "assets/main.js": "b" };
  const digest = backend.webDigest({ assets });
  expect(digest).toMatch(/^[a-f0-9]{64}$/);
  expect(backend.webDigest({ assets: { "assets/main.js": "b", "index.html": "a" } })).toBe(digest);
  for (const other of [{ "index.html": "a" }, { ...assets, extra: "b" },
    { "index.html": "a", "old.js": "b" }, { ...assets, "assets/main.js": "c" }]) {
    expect(() => backend.requireWeb({ assets: other }, digest)).toThrow();
  }
  expect(() => backend.requireWeb({ assets }, undefined)).toThrow();
  backend.requireWeb({ assets }, digest);
});

test("CI lane requires its own successful receipt for this revision and planned work", () => {
  const sha = "a".repeat(40);
  const digest = "9".repeat(64);
  const required = ["frontend", "workspace", "flowy-pa-desktop"];
  const uploaded = { outcome: "success", outputs: { "artifact-id": "42" } };
  for (const lane of ["web", "workspace", "harness", "package"]) {
    const outputs = { sha, lane, frontend: sha, digest, workspace: sha, harness: sha, ipc: sha, exe: "host.exe" };
    const verify = (o, upload, outcome = "success") =>
      backend.assertComplete(required, sha, { outcome, outputs: o }, upload, lane, digest);
    verify(outputs, uploaded);
    for (const outcome of ["failure", "cancelled", "skipped"]) {
      expect(() => verify(outputs, uploaded, outcome)).toThrow();
    }
    for (const change of [{ sha: "b".repeat(40) }, { lane: "local" }, { digest: "" }]) {
      expect(() => verify({ ...outputs, ...change }, uploaded)).toThrow();
    }
    if (lane !== "web") expect(() => verify({ ...outputs, digest: "e".repeat(64) }, uploaded)).toThrow();
    if (lane === "web" || lane === "package") {
      expect(() => verify(outputs)).toThrow();
      expect(() => verify(outputs, { ...uploaded, outcome: "skipped" })).toThrow();
      expect(() => verify(outputs, { outcome: "success", outputs: {} })).toThrow();
    }
    if (lane === "workspace" || lane === "harness") {
      expect(() => verify({ ...outputs, [lane]: "" }, uploaded)).toThrow();
      expect(() => verify({ ...outputs, [lane]: "b".repeat(40) }, uploaded)).toThrow();
    }
    if (lane === "package") {
      expect(() => verify({ ...outputs, exe: "" }, uploaded)).toThrow();
      expect(() => verify({ ...outputs, ipc: "" }, uploaded)).toThrow();
    }
    backend.assertComplete([], sha, { outcome: "success", outputs: { sha, lane } }, undefined, lane);
  }
});

test("CI partitions all Rust targets without filtering local checks", () => {
  const common = backend.workspaceTest.slice(2);
  expect(backend.testCommand("local")).toEqual(backend.workspaceTest);
  expect(backend.testCommand("workspace")).toEqual([
    "test", "--workspace", "--exclude", "flowy-pa-harness", ...common,
  ]);
  expect(backend.testCommand("harness")).toEqual(["test", "-p", "flowy-pa-harness", ...common]);
  expect(() => backend.testCommand("package")).toThrow();
});

test("CI workflow requires every worker and a matching verified web build", () => {
  const { jobs } = Bun.YAML.parse(readFileSync(".github/workflows/pa-backend.yml", "utf8"));
  expect(jobs.workers.needs).toBe("web");
  expect(jobs.workers.env.WEB_DIGEST).toContain("needs.web.outputs.digest");
  const download = jobs.workers.steps.find(step => step.uses?.startsWith("actions/download-artifact@"));
  expect(download.with["artifact-ids"]).toContain("needs.web.outputs.artifact");
  expect(jobs.workers.strategy.matrix.lane).toEqual(["workspace", "harness", "package"]);
  expect(jobs.backend.needs).toEqual(["web", "workers"]);
  expect(jobs.backend.if).toBe("always()");
  expect(jobs.backend.steps[0].run).toContain("needs.workers.result");
  expect(jobs.backend.steps[0].run).toContain("needs.web.result");
  for (const job of [jobs.web, jobs.workers]) {
    const summary = job.steps.at(-1);
    expect(summary.if).toBe("always()");
    expect(summary.run).toContain("--summary");
    expect(summary.env.CHECKS).toContain("steps.verify");
  }
});
