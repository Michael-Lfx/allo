import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

const original = (path: string) => readFileSync("frontend/rome/packages/web/src/" + path, "utf8").replaceAll("\r\n", "\n");
const chat = (path: string) => readFileSync("frontend/assistant-web/src/chat/" + path, "utf8").replaceAll("\r\n", "\n");

test("V03 uses the pinned Rome scroll policy, including the hold for source navigation", () => {
  expect(chat("MessageList.tsx")).toContain("useStickToBottom(");
  expect(chat("MessageList.tsx")).toContain("new CustomEvent(HOLD_STICK_EVENT");
  expect(chat("use-stick-to-bottom.ts")).toBe(original("hooks/use-stick-to-bottom.ts")
    .replace("@/lib/scroll-container", "./scroll-container"));
  expect(chat("scroll-container.ts")).toBe(original("lib/scroll-container.ts"));
});
