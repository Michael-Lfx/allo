import { expect, test } from "bun:test";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { resolve } from "node:path";

const manifest = (file: string) =>
  existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : {};

test("B1: the root owns exactly the three PA packages and registered morning brief", () => {
  const root = manifest("package.json");
  expect(root.workspaces ?? []).toEqual([
    "frontend/design-system",
    "frontend/desktop-bridge",
    "frontend/assistant-web",
    "flowy_apps/morning-brief/frontend",
  ]);
  expect(root.private).toBe(true);
  for (const dir of root.workspaces) {
    expect(manifest(dir + "/package.json")).toMatchObject({
      name: "@flowy/" + dir.split("/")[1],
      private: true,
    });
  }
});

test("B1: app resolves both local package entry points and one pinned Dialog", () => {
  const app = resolve("frontend/assistant-web");
  for (const [pkg, entry] of [["design-system", "index.tsx"], ["desktop-bridge", "index.ts"]]) {
    const resolved = Bun.resolveSync("@flowy/" + pkg, app);
    expect(realpathSync(resolved)).toBe(resolve("frontend", pkg, "src", entry));
  }
  const dialog = "@radix-ui/react-dialog";
  const pin = manifest("package.json").overrides[dialog];
  expect(pin).toMatch(/^\d+\.\d+\.\d+$/);
  expect(manifest("frontend/design-system/package.json").dependencies[dialog]).toBe(pin);
  const lock = Bun.JSONC.parse(readFileSync("bun.lock", "utf8")) as { packages: Record<string, string[]> };
  expect(Object.values(lock.packages).map(([id]) => id).filter(id => id.startsWith(dialog + "@")))
    .toEqual([dialog + "@" + pin]);
});
