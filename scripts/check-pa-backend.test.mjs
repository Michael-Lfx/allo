import { expect, test } from "bun:test";
import { plan } from "./check-pa-backend.mjs";

test("B1.1 host-only change selects the Windows executable even outside crates/", () => {
  expect(plan(["desktop/build.rs"], false)).toContain("flowy-pa-desktop");
});

test("root locks, renamed inputs, prompts and unclassified paths cannot skip Rust", () => {
  for (const files of [
    ["Cargo.lock"], ["bun.lock"], ["crates/work/src/prompts/report.md"],
    ["desktop/src/main.rs", "docs/old.md"], ["unknown"], [],
  ]) {
    expect(plan(files, true)).toEqual(["workspace", "flowy-pa-desktop"]);
  }
  expect(plan(["docs/TDD.md", "README.md"], true)).toEqual([]);
});

test("a backend-only candidate needs no placeholder desktop crate", () => {
  expect(plan(["crates/flowy-pa-client/src/lib.rs"], false)).toEqual(["workspace"]);
});

test("Cargo resolves the headless Client without the legacy desktop stack", () => {
  const result = Bun.spawnSync(["cargo", "tree", "--locked", "-p", "flowy-pa-client", "--prefix", "none"]);
  expect(result.exitCode).toBe(0);
  const tree = result.stdout.toString();
  expect(tree).toMatch(/^rpi-agent /m);
  expect(tree).not.toMatch(/^(gpui\S*|flowy-ui|nomifun-app|tauri) /m);
});
