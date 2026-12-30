import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { readFileSync } from "node:fs";
import { ConciergeTranscript } from "../src/chat/ConciergeTranscript";
import type { Message } from "../src/assistant-api/decode";
import "../src/i18n";

const request: Message = {
  messageId:"input", taskId:null, turnId:null, replyTo:null, origin:"user",
  createdAt:"2026-01-01T00:00:00Z", text:"<script>hi</script>\n**raw**", uploadIds:[], assets:[],
};
const answer: Message = {...request, messageId:"reply", origin:"main",
  text:"**reply**\n\n| x | y |\n|---|---|\n| 1 | 2 |\n\n```js\nalert(1)\n```"};

test("V03 sent and received Rome bubbles keep anchors, user text and inert Markdown", () => {
  const html=renderToStaticMarkup(createElement(ConciergeTranscript,{messages:[request,answer]}));
  expect(html).toContain("data-concierge-transcript");
  expect(html.match(/data-chat-bubble/g)).toHaveLength(2);
  expect(html).toContain('data-chat-card-message="input"');
  expect(html).toContain('data-chat-card-message="reply"');
  expect(html).toContain("rome-bubble-on-primary");
  expect(html).toContain("bg-surface-muted");
  expect(html).toContain("&lt;script&gt;hi&lt;/script&gt;");
  expect(html).toContain("data-user-message");
  expect(html).toContain("**raw**");
  expect(html.match(/data-bubble-toolbar/g)).toHaveLength(2);
  expect(html).toContain('data-streamdown="strong"');
  expect(html).toContain("<table");
  expect(html).toContain("<code");
  expect(html).not.toMatch(/<(script|iframe|img|a)\b/);
});

test("V03 a live preview uses the received bubble without creating a durable message anchor",()=>{
  const html=renderToStaticMarkup(createElement(ConciergeTranscript,{
    messages:[],previews:[{messageId:"live",text:"**partial** ![alt](https://example.invalid/img)"}],
  }));
  expect(html).toContain("data-chat-bubble");
  expect(html).toContain("partial");
  expect(html).not.toContain("data-chat-card-message");
  expect(html).not.toContain("data-bubble-toolbar");
  expect(html).not.toContain("<img");
});

test("V03 Rome bubble and main empty state only change the design system import",()=>{
  const read=(path:string)=>readFileSync(path,"utf8").replaceAll("\r\n","\n");
  for(const file of ["ChatBubble.tsx","ConciergeEmptyState.tsx"]) {
    expect(read("frontend/assistant-web/src/chat/"+file)).toBe(
      read("frontend/rome/packages/web/src/components/chat/"+file).replace("@/lib/utils","@flowy/design-system"));
  }
});

test("V03 time separators mark the first message, one-hour gaps and day boundaries",()=>{
  const messages=["2026-03-01T21:30:00","2026-03-01T22:00:00","2026-03-01T23:00:00","2026-03-01T23:59:00","2026-03-02T00:01:00","invalid"]
    .map((createdAt,i)=>({...request,createdAt,messageId:String(i)}));
  const html=renderToStaticMarkup(createElement(ConciergeTranscript,{messages}));
  expect(html.match(/<p [^>]*><time/g)).toHaveLength(3);
});
