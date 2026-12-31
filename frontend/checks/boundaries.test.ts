import { expect, test } from "bun:test";
import { checkSource, checkWorkspace, type Layer } from "./boundaries";

test("B1-FE-01: only desktop-bridge may import Tauri", () => {
  const code = 'import { invoke } from "@tauri-apps/api/core"; export const direct = invoke;';
  expect(() => checkSource("assistant-web", "page.ts", code)).toThrow("B1-FE-01");
  expect(() => checkSource("desktop-bridge", "index.ts", code)).not.toThrow();
});

test("B1: scan every workspace source, including files outside the entry graph", async () => {
  await checkWorkspace(process.cwd());
});

const rejected: [Layer, string][] = [
  ["assistant-web", 'window.__TAURI_INTERNALS__.invoke("pa_session_get")'],
  ["assistant-web", 'window["__TAURI__"].core.invoke("pa_session_get")'],
  ["assistant-web", 'sessionStorage.getItem("access_token")'],
  ["assistant-web", 'const raw = document.cookie'],
  ["assistant-web", 'const token = import.meta.env.VITE_API_KEY'],
  ["assistant-web", 'navigator.credentials.get()'],
  ["assistant-web", 'fetch("https://example.invalid")'],
  ["assistant-web", 'const samples = import.meta.glob("./fixtures/**")'],
  ["assistant-web", 'localStorage.getItem(dynamicKey)'],
  ["assistant-web", 'new WebSocket("ws://example.invalid")'],
  ["assistant-web", 'export { invoke } from "@tauri-apps/api/core"'],
  ["assistant-web", 'void import("@tauri-apps/api/event")'],
  ["assistant-web", 'const core = require("@tauri-apps/api/core")'],
  ["assistant-web", 'type Core = typeof import("@tauri-apps/api/core")'],
  ["assistant-web", 'const module = await import(name)'],
  ["assistant-web", 'import "@bridge/private"'],
  ["assistant-web", 'import "@flowy/desktop-bridge/src/index"'],
  ["assistant-web", 'import "../../desktop-bridge/src/index"'],
  ["assistant-web", 'import "./../../../../flowy_apps/unregistered"'],
  ["assistant-web", 'import "./tests/payload.json?raw"'],
  ["assistant-web", 'import "https://example.invalid/remote.js"'],
  ["assistant-web", 'import "@rome/api-types"'],
  ["design-system", 'import "@flowy/desktop-bridge"'],
  ["desktop-bridge", 'import "@flowy/design-system"'],
];

for (const [layer, code] of rejected) {
  test(`B1: reject ${layer} → ${code}`, () => {
    expect(() => checkSource(layer, "page.ts", code)).toThrow("B1-FE-");
  });
}

test("B1: allow local lazy imports, workspace public APIs and inert text", () => {
  checkSource("assistant-web", "shell/page.tsx", `
    import { InfoDialog } from "@flowy/design-system";
    import { isDesktopEnvironment } from "@flowy/desktop-bridge";
    const page = import("../page");
    const theme = localStorage.getItem("flowy-theme");
    const sessionWords = "credentials / access_token";
    const text = 'import("@tauri-apps/api")';
  `);
});

test("F05 unimplemented offline mutations must not resolve",()=>{
  for (const source of [
    "export async function rename() {}",
    "const device={remove:async()=>undefined}",
    "const install=()=>Promise.resolve()",
    "const save=async()=>({ok:true})"
  ]) expect(()=>checkSource("assistant-web","apps/lib/apps-offline.ts",source)).toThrow();
});
