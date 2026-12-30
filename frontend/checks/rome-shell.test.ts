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
  const source = active("shell/SettingsDialog.tsx");
  expect(
    source.includes(
      upstream("pages/SettingsTabPage.tsx")
        .split("function AppearanceRows()")[1]
        .split("<FormRows>")[1]
        .split("<ChatListLayoutRow")[0]
        .trim(),
    ),
  ).toBe(true);
  expect(source).not.toMatch(/fetchJson|desktopMacPermissions/);
});
