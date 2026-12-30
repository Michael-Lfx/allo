import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { AgentEntry } from "../src/chat/ConciergeGroup";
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
