import { expect, test } from "bun:test";
import { resolve } from "node:path";
import { checkAsset, checkModule } from "./production";

const emitted = new Set(["index.html", "assets/main.js"]);
const entry = '<script type="module" src="./assets/main.js"></script>';

test("B1: reject external scripts and missing entry assets", () => {
  checkAsset("index.html", entry, emitted);
  for (const url of ["https://example.invalid/a", "//example.invalid/a", "./assets/missing.js"]) {
    expect(() => checkAsset("index.html", entry + `<script src="${url}"></script>`, emitted)).toThrow("B1-FE-04");
  }
  expect(() => checkAsset("assets/a.css", '@import "https://example.invalid";', emitted)).toThrow("B1-FE-04");
});

test("B1: build graph rejects resolved test inputs, old SDKs and unregistered apps", () => {
  const root = process.cwd();
  for (const name of [
    "docs/contract-v1.examples.json?raw",
    "frontend/assistant-web/src/__fixtures__/sample.json",
    "node_modules/@rome/api-types/index.js",
    "flowy_apps/unregistered/index.ts",
    "../other-worktree/dist/client.js",
  ]) {
    expect(() => checkModule(resolve(name), root)).toThrow("B1-FE-04");
  }
});

test("B1: a resolved alias cannot smuggle Tauri into the page or UI library", () => {
  const root = process.cwd();
  const api = resolve("node_modules/.bun/api/node_modules/@tauri-apps/api/core.js");
  const bridge = resolve("frontend/desktop-bridge/src/index.ts");
  checkModule(api, root, [bridge]);
  for (const importer of ["assistant-web", "design-system"]) {
    expect(() => checkModule(api, root, [
      bridge, resolve("frontend", importer, "src/page.tsx"),
    ])).toThrow("B1-FE-04");
  }
});

test("B1: a resolved alias cannot invert workspace dependencies", () => {
  const root = process.cwd();
  expect(() => checkModule(resolve("frontend/desktop-bridge/src/index.ts"), root,
    [resolve("frontend/design-system/src/index.tsx")])).toThrow("B1-FE-04");
});

test("B1 blocks the synthetic login preview even if its module names disappear",()=>{
  for (const marker of ["demo@example.invalid","<synthetic-otp>","Offline contract preview"])
    expect(()=>checkAsset("assets/entry.js",marker,emitted)).toThrow("B1-FE-04");
});

test("B1: the registered brief is isolated from Tauri, host internals and test fixtures",()=>{
  const root=process.cwd();
  const app=resolve("flowy_apps/morning-brief/frontend/index.tsx");
  const shell=resolve("frontend/assistant-web/src/shell/FlowyShellLayout.tsx");
  checkModule(app,root,[shell]);
  for(const id of ["node_modules/@tauri-apps/api/core.js","frontend/desktop-bridge/src/index.ts",
    "flowy_apps/morning-brief/frontend/morning-brief-api.test.ts","flowy_apps/morning-brief/backend/lib.rs"])
    expect(()=>checkModule(resolve(id),root,[app])).toThrow("B1-FE-04");
  expect(()=>checkModule(app,root,[resolve("frontend/design-system/src/index.tsx")])).toThrow();
});
