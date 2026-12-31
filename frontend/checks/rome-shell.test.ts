import { test, expect } from "bun:test";
import { readFileSync } from "node:fs";
const get = (path: string) => readFileSync("frontend/" + path, "utf8");
const upstream = (file: string) => get("rome/packages/web/src/" + file);
const active = (file: string) => get("assistant-web/src/" + file);
test("V01 original auth frame and PA challenge", () => {
  expect(active("auth/LoginPage.tsx").includes("<AuthScreen")).toBe(true);
  expect(active("components/auth-screen.tsx").split("export function AuthScreen")[1]).toBe(
    upstream("components/auth-screen.tsx").split("export function AuthScreen")[1],
  );
  expect(active("auth/LoginPage.tsx")).toContain("app.finish(code)");
});
test("V02 original gestures and rail", () => {
  expect(active("shell/FlowyShellLayout.tsx").includes("<RomeShellLayout")).toBe(true);
  for (const f of ["shell/use-chat-peek.ts", "hooks/use-pane-resize.ts", "hooks/use-desktop.ts"])
    expect(active(f)).toBe(upstream(f));
  expect(active("shell/RomeShellLayout.tsx")).toContain("data-rail-edge");
});
test("V09 original selectors without cloud settings writes", () => {
  const snippet = upstream("pages/SettingsTabPage.tsx")
    .split("function AppearanceRows()")[1]
    .split("<FormRows>")[1]
    .split("<ChatListLayoutRow")[0]
    .trim();
  const dialog = active("shell/SettingsDialog.tsx");
  const bridge = active("shell/settings/SettingsPaBridge.tsx");
  const tabPage = active("shell/settings/SettingsTabPage.tsx");
  expect(bridge).not.toContain("function AppearanceRows");
  expect(dialog).toContain("<SettingsTabPage app={app}");
  expect(tabPage.includes(snippet)).toBe(true);
  expect(dialog).not.toMatch(/fetchJson|desktopMacPermissions/);
  expect(bridge).not.toMatch(/fetchJson|desktopMacPermissions/);
});

test("P3 reuses the Rome page frame and highlight renderer with local navigation only", () => {
  for (const [file, start, end] of [
    ["shell/PageShell.tsx", "export function PageShell", "export function PageHeader"],
    ["shell/ChatSearchDialog.tsx", "interface MatchRange", "return <>{parts}</>;"],
  ] as const) {
    const section = (value: string) => value.split(start)[1].split(end)[0];
    expect(section(active(file))).toBe(section(upstream(file)));
  }
  const nav = active("shell/builtin-nav.ts") + active("shell/app-tile-icon.tsx");
  expect(nav).not.toMatch(/iconUrl|<img|InstalledAppCard|fetchJson/);
  expect(active("shell/AppGrid.tsx")).toContain("app.briefPort");
});
