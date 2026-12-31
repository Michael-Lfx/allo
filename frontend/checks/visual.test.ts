import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { checkAsset } from "./production";
import { checkSource } from "./boundaries";

test("W09 production permits local fonts only", () => {
  for (const path of ["assets/x.ttf", "assets/x.svg", "assets/x.woff2.js.exe", "other/x.woff2"])
    expect(() => checkAsset(path, "", new Set([path]))).toThrow();
  expect(() => checkAsset("assets/x.css", "a{src:url(https://fonts.gstatic.com/f.woff2)}", new Set())).toThrow();
  checkAsset("assets/a.woff2", "", new Set(["assets/a.woff2"]));
});
test("W09 both palettes in both modes are local", () => {
  const css = readFileSync("frontend/design-system/src/styles.css","utf8");
  for (const family of ["Funnel Sans","Petrona","IBM Plex Mono"]) expect(css).toContain(family);
  const palettes = readFileSync("frontend/design-system/src/theme/themes.css","utf8");
  for (const theme of ["ember","slate"]) for (const mode of ["", ".dark"])
    expect(palettes).toContain('[data-theme="' + theme + '"]' + mode + ' {');
  expect(css + palettes).not.toMatch(/https?:/);
});
test("B1 visual dependencies stay scoped", () => {
  for (const layer of ["desktop-bridge","assistant-web"] as const)
    expect(() => checkSource(layer, "page.ts", 'import "lucide-react"')).toThrow();
  checkSource("design-system","icon.tsx",'import "lucide-react"');
});

test("boot restores approved preferences without executing stored CSS", () => {
  const source = readFileSync("frontend/assistant-web/src/theme-boot.js", "utf8");
  for (const name of ["slate", "url(bad)"]) {
    const root = {dataset:{theme:""},classList:{toggle: (_:string, dark:boolean) => expect(dark).toBe(true)}};
    const boot = new Function("document", "localStorage", "matchMedia", source);
    boot({documentElement:root},{getItem:(key:string)=>key==="flowy-theme"?"dark":name},()=>({matches:false}));
    expect(root.dataset.theme).toBe(name==="slate"?"slate":"ember");
  }
});

test("the unlayered shell cannot override semantic button foregrounds", () => {
  const css = readFileSync("frontend/design-system/src/styles.css","utf8");
  expect(css).not.toMatch(/^button\s*\{[^}]*\bcolor\s*:/m);
});

test("B1 Radix icons are public only through the design system", () => {
  const code = 'export { GearIcon } from "@radix-ui/react-icons"';
  for (const layer of ["desktop-bridge","assistant-web"] as const)
    expect(() => checkSource(layer,"page.ts",code)).toThrow("B1-FE-");
  checkSource("design-system","index.tsx",code);
  expect(() => checkSource("design-system","index.tsx",'import "@radix-ui/react-icons/dist"')).toThrow();
});

test("P1 no archived Tailwind sources", () => {
  for (const file of new Bun.Glob("frontend/design-system/src/**/*.css").scanSync(".")) {
    expect(readFileSync(file,"utf8").match(/@source[^;]*?\/rome\//g)).toBeNull();
  }
});

test("P1 public kit provides the reviewed icons, commands and notifications", async () => {
  const kit = await import("../design-system/src/index");
  for (const name of [
    "HamburgerMenuIcon", "ChatBubbleIcon", "Pencil2Icon", "GearIcon",
    "AlertCircle", "ArrowDown", "ArrowLeft", "ChevronDown", "ChevronRight", "Circle", "CircleAlert",
    "CircleCheck", "CircleHelp", "CirclePause", "CircleSlash", "CircleStop", "CircleX", "Clock",
    "FileCode2", "Info", "LayoutGrid", "ListTodo", "Lock", "MessageSquare", "PanelRightClose",
    "PanelRightOpen", "SearchX", "TriangleAlert", "CommandGroup", "stopEnterPropagation", "toast", "Toaster",
  ] as const) expect(kit[name]).toBeDefined();
});

test("C2 zoom uses the existing dialog, with no excluded package", () => {
  for (const layer of ["desktop-bridge", "assistant-web"] as const)
    expect(() => checkSource(layer, "page.ts", 'import "react-medium-image-zoom"')).toThrow();
  expect(()=>checkSource("design-system", "index.tsx", 'export { Controlled as ControlledZoom } from "react-medium-image-zoom"')).toThrow();
  expect(readFileSync("bun.lock","utf8")).not.toContain("react-medium-image-zoom");
});
