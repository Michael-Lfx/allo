import { test, expect } from "bun:test";
import { readFileSync, existsSync } from "node:fs";
import { buildThemeCss } from "../rome/packages/web/src/lib/theme";
import { BUILTIN_THEMES } from "../rome/packages/web/src/lib/themes";

const kit = "frontend/design-system/src/";
const rome = "frontend/rome/packages/";
const read = (path: string) => readFileSync(path, "utf8");

test("B1 Rome dashboard CSS and original component entry are active", () => {
  const css = read(kit + "styles.css");
  expect(css).toContain('@import "./theme/globals.css"');
  expect(read(kit + "theme/globals.css").split('@plugin "@tailwindcss/typography";')[1])
    .toEqual(read(rome + "web/src/globals.css").split('@plugin "@tailwindcss/typography";')[1]);
  const canonical = (path: string) => read(path).slice(read(path).indexOf("@custom-variant dark"));
  expect(canonical(kit + "theme/styles.css")).toBe(canonical(rome + "ui/src/styles.css"));
  expect(read(kit + "theme/news.css")).toBe(read(rome + "web-content/src/news-item/styles.css"));
  const pendingCss = (path: string) =>
    read(path).replaceAll("\r\n", "\n").replace(/^@import "react-medium-image-zoom\/dist\/styles\.css";\n\n/, "");
  expect(pendingCss("frontend/assistant-web/src/chat/composer/pending-image-preview.css"))
    .toBe(pendingCss(rome + "web/src/components/chat/composer/pending-image-preview.css"));
  expect(read("frontend/assistant-web/src/workspace.css"))
    .toContain('@import "./chat/composer/pending-image-preview.css"');
  expect(read(kit + "index.tsx")).toContain('export * from "./components/index"');
  for (const file of ["button.tsx","input.tsx","calendar.tsx","index.ts","sheet.tsx","shadow-scroll.ts","dialog.tsx"]) {
    expect(read(kit + "components/" + file)).toEqual(read(rome + "ui/src/" + file));
  }
});

test("Ember and Slate use Rome's full resolved theme output", () => {
  const themes = BUILTIN_THEMES.filter(t => ["ember","slate"].includes(t.id));
  expect(themes).toHaveLength(2);
  expect(read(kit + "theme/themes.css").trim()).toEqual(buildThemeCss(themes));
});

test("all Rome font weights and styles have local WOFF2 assets", () => {
  const css = read(kit + "styles.css");
  const files = JSON.parse(read("frontend/provenance/fonts.json"));
  expect(files).toHaveLength(14);
  for (const {file,sha256} of files) {
    const path = kit + "fonts/" + file;
    expect(existsSync(path)).toBe(true);
    expect(css).toContain('./fonts/' + file);
    expect(Bun.SHA256.hash(readFileSync(path), "hex")).toBe(sha256);
  }
});
