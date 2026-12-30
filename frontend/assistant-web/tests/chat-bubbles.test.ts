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

test("V03 groups consecutive same-sender messages within 5 minutes while preserving anchors and origin labels",()=>{
  const messages: Message[] = [
    {...request, messageId:"u1", origin:"user", createdAt:"2026-03-01T10:00:00Z", text:"First"},
    {...request, messageId:"u2", origin:"user", createdAt:"2026-03-01T10:02:00Z", text:"Second"},
    {...request, messageId:"u3", origin:"user", createdAt:"2026-03-01T10:08:00Z", text:"Later"},
    {...request, messageId:"a1", origin:"main", createdAt:"2026-03-01T10:08:10Z", text:"Reply 1"},
    {...request, messageId:"a2", origin:"main", createdAt:"2026-03-01T10:09:00Z", text:"Reply 2"},
    {...request, messageId:"r1", origin:"report", createdAt:"2026-03-01T10:09:30Z", text:"Task report"},
  ];
  const html=renderToStaticMarkup(createElement(ConciergeTranscript,{messages}));
  expect(html.match(/data-concierge-group=/g)).toHaveLength(4);
  expect(html.match(/data-concierge-group="user"/g)).toHaveLength(2);
  expect(html.match(/data-concierge-group="main"/g)).toHaveLength(1);
  expect(html.match(/data-concierge-group="report"/g)).toHaveLength(1);
  expect(html.match(/data-chat-card-message=/g)).toHaveLength(6);
  expect(html).toContain('data-origin="report"');
});

test("V03 streaming preview carries data-chat-streaming, deduplicates finalized messages, and keeps raw HTML/Markdown inert",()=>{
  const rawUser: Message = {
    ...request,
    messageId:"u-raw",
    origin:"user",
    text:"<script>alert(1)</script><img src=x onerror=alert(2)>\n[click](javascript:alert(3))\n  keep spaces  ",
  };
  const settled: Message = {
    ...request,
    messageId:"m-done",
    origin:"main",
    text:"Final answer",
  };
  const html=renderToStaticMarkup(createElement(ConciergeTranscript,{
    messages:[rawUser, settled],
    previews:[
      {messageId:"m-done", text:"stale duplicate preview"},
      {messageId:"m-empty", text:""},
      {messageId:"m-live", text:"**Live** <svg onload=alert(4)></svg> [bad](javascript:alert(5)) <details open ontoggle=alert(6)>x</details>"},
    ],
  }));
  expect(html.match(/data-chat-streaming/g)).toHaveLength(1);
  expect(html).not.toContain("stale duplicate preview");
  expect(html).toContain("Final answer");
  expect(html).toContain("Live");
  expect(html).toContain("&lt;script&gt;alert(1)&lt;/script&gt;");
  expect(html).toContain("[click](javascript:alert(3))");
  expect(html).toContain("  keep spaces  ");
  expect(html).toContain("break-words");
  expect(html).not.toMatch(/<(script|iframe|img|a|svg[^>]*onload|details|object|embed)\b/i);
});
