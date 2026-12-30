import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { scrollTopAfterPrepend } from "../src/chat/MessageList";

const original = (path: string) => readFileSync("frontend/rome/packages/web/src/" + path, "utf8").replaceAll("\r\n", "\n");
const chat = (path: string) => readFileSync("frontend/assistant-web/src/chat/" + path, "utf8").replaceAll("\r\n", "\n");

test("V03 uses the pinned Rome scroll policy, including the hold for source navigation", () => {
  expect(chat("MessageList.tsx")).toContain("useStickToBottom(");
  expect(chat("MessageList.tsx")).toContain("new CustomEvent(HOLD_STICK_EVENT");
  expect(chat("use-stick-to-bottom.ts")).toBe(original("hooks/use-stick-to-bottom.ts")
    .replace("@/lib/scroll-container", "./scroll-container"));
  expect(chat("scroll-container.ts")).toBe(original("lib/scroll-container.ts"));
});

test("V03 scrollTopAfterPrepend keeps reading position on older history prepend without double-shifting", () => {
  expect(scrollTopAfterPrepend(
    { scrollTop: 120, scrollHeight: 1000 },
    { scrollTop: 120, scrollHeight: 1600 },
  )).toBe(720);
  expect(scrollTopAfterPrepend(
    { scrollTop: 120, scrollHeight: 1000 },
    { scrollTop: 720, scrollHeight: 1600 },
  )).toBe(720);
  expect(scrollTopAfterPrepend(
    { scrollTop: 40, scrollHeight: 1000 },
    { scrollTop: 40, scrollHeight: 900 },
  )).toBe(40);
});

test("V03 wires jump-to-latest recovery, per-chat isolation and scroller header clearance", () => {
  const messageList = chat("MessageList.tsx");
  const chatSource = chat("Chat.tsx");
  expect(messageList).toContain("data-jump-to-latest");
  expect(messageList).toContain('scrollToBottom("auto")');
  expect(messageList).not.toContain('scrollToBottom("smooth")');
  expect(messageList).toContain("concierge-header-clear");
  expect(messageList).toContain("ChatCodeBlockStateContext");
  expect(chatSource).toContain("key={JSON.stringify(taskId)}");
  expect(chatSource).toContain("blankPage && \"concierge-header-clear");
});
