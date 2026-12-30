import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { readFileSync } from "node:fs";
import { AgentEntry } from "../src/chat/ConciergeGroup";
import { ChatCodeBlockStateContext } from "../src/chat/ChatCodeBlock";
import { CollapsibleCard, CollapsibleSection } from "../src/chat/CollapsibleCard";
import { ProviderOutageNotice } from "../src/chat/ProviderOutageNotice";
import "../src/i18n";

function render(text: string, live = false) {
  return renderToStaticMarkup(createElement(AgentEntry, {
    messageId: live ? undefined : "answer", text,
  }));
}

test("V03 message typography and color swatches apply only to literal hex values", () => {
  const html = render("`#123` `#aBc123` `#1234` `#fff;url(https://example.invalid)`");
  expect(html).toContain("rome-markdown-message");
  expect(html.match(/data-chat-color-preview=/g)).toHaveLength(2);
  expect(html).toContain('data-chat-color-preview="#aBc123"');
});

test("V03 fences have separate disclosures, including plain and inert Mermaid source", () => {
  const html = render(["```js", "const n = 3;", "```", "", "```", "plain", "```", "",
    "```mermaid", "graph LR", "A --> B", "```"].join("\n"));
  expect(html.match(/data-chat-code-block="code"/g)).toHaveLength(2);
  expect(html.match(/data-chat-code-block="mermaid"/g)).toHaveLength(1);
  expect(html.match(/aria-expanded="true"/g)).toHaveLength(3);
  expect(html.match(/data-copy-code/g)).toHaveLength(3);
  expect(html).toContain("plain");
  expect(html).toContain("graph LR");
  expect(html).not.toMatch(/<(iframe|script|img|a)\b/);
});

test("V03 a live fence stays readable without offering a partial copy", () => {
  const html = render("```js\nlet partial", true);
  expect(html).toContain("partial");
  expect(html).toContain("data-chat-code-block");
  expect(html).not.toContain("data-copy-code");
});

test("V03 preserves code fence disclosure state across streaming-to-finalized transition per message and offset", () => {
  const disclosure = new Map<string, boolean>([["m-stream:0", false]]);
  const md = ["```js", "const a = 1;", "```", "", "```ts", "const b = 2;", "```"].join("\n");
  const liveHtml = renderToStaticMarkup(createElement(
    ChatCodeBlockStateContext.Provider,
    { value: disclosure },
    createElement(AgentEntry, { messageId: "m-stream", text: md, streaming: true }),
  ));
  expect(liveHtml).toContain("data-chat-streaming");
  expect(liveHtml).not.toContain("data-bubble-toolbar");
  expect(liveHtml.match(/aria-expanded="false"/g)).toHaveLength(1);
  expect(liveHtml.match(/aria-expanded="true"/g)).toHaveLength(1);
  expect(liveHtml).not.toContain("data-copy-code");

  const finalHtml = renderToStaticMarkup(createElement(
    ChatCodeBlockStateContext.Provider,
    { value: disclosure },
    createElement(AgentEntry, { messageId: "m-stream", createdAt: "2026-03-01T10:00:00Z", text: md }),
  ));
  expect(finalHtml).not.toContain("data-chat-streaming");
  expect(finalHtml).toContain("data-bubble-toolbar");
  expect(finalHtml.match(/aria-expanded="false"/g)).toHaveLength(1);
  expect(finalHtml.match(/aria-expanded="true"/g)).toHaveLength(1);
  expect(finalHtml.match(/data-copy-code/g)).toHaveLength(1);
});

test("V03 CollapsibleCard rotates chevron 90deg clockwise and mounts action outside the toggle button", () => {
  const html = renderToStaticMarkup(createElement(
    CollapsibleCard,
    null,
    createElement(CollapsibleSection, {
      open: true,
      onOpenChange: () => {},
      title: "js",
      action: createElement("button", { type: "button", "data-test-action": "" }, "Copy"),
    }, "code body"),
  ));
  expect(html).toContain("data-test-action");
  expect(html).not.toContain("-rotate-90");
  // The action button sits outside the disclosure toggle button.
  const toggleMatch = html.match(/<button[^>]*aria-expanded="true"[^>]*>[\s\S]*?<\/button>/);
  expect(toggleMatch).not.toBeNull();
  expect(toggleMatch![0]).not.toContain("data-test-action");
});

test("V03 ProviderOutageNotice and CopyMessageButton preserve alert styling and text-scoped copy isolation", () => {
  const html = renderToStaticMarkup(createElement(ProviderOutageNotice, { retry: () => {} }));
  expect(html).toContain('role="alert"');
  expect(html).toContain("data-provider-outage");
  expect(html).toContain("text-muted-foreground");
  const copySource = readFileSync("frontend/assistant-web/src/chat/CopyMessageButton.tsx", "utf8");
  expect(copySource).toContain("copiedText === text");
});
