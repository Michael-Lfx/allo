import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

const source = (dir: string, file: string) =>
  readFileSync("frontend/" + dir + "/" + file, "utf8").replaceAll("\r\n", "\n");
const original = "rome/packages/web/src/pages";
const shell = "assistant-web/src/shell";

test("V09 retains Rome flat rows and breakpoints in the settings dialog", () => {
  expect(source(shell, "settings-flat.css")).toBe(source(original, "settings-flat.css"));
  const dialog = source(shell, "SettingsDialog.tsx");
  const layout = source(original, "SettingsDialog.tsx").match(/className="flex h-\[min\(760px,[^"]+"/);
  expect(layout).not.toBeNull();
  expect(dialog).toContain(layout![0]);
  expect(dialog).toContain('import "./settings-flat.css"');
  expect(dialog).toContain("data-settings-flat");
});
