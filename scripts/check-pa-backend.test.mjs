import { expect, test } from "bun:test";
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
