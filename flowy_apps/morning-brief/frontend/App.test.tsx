import { test, expect } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { MorningBriefApp } from "./App";
import { Publication } from "./History";

test("first paint has a labelled surface and cannot start paid work", () => {
  let sends = 0;
  const view = renderToStaticMarkup(
    <MorningBriefApp epoch="local" port={{ async send() { sends++; throw Error(); } }}
      openSource={() => {}} />
  );
  expect(sends).toBe(0);
  expect(view).toContain("晨报");
  expect(view).toContain('aria-busy="true"');
  expect(view).not.toContain("已发布到主聊");
});

test("history keeps the original text inert and exposes one real source per item", () => {
  const prompt = "<img src=x onerror=alert(1)> 需要确认";
  let accountReads = 0;
  const view = renderToStaticMarkup(
    <Publication brief={{
      period: "2024-02-29", messageId: "entry", text: "今天有 1 项需要你处理\n1. " + prompt,
      sources: [{ taskId: "t", revision: "9007199254740993", waitId: "w", prompt }],
    }} openSource={() => {}} latest
      lookupUsage={async () => { accountReads++; throw Error(); }} onError={() => {}} />
  );
  expect(view).not.toContain("<img");
  expect(view).toContain("&lt;img");
  expect(view).toContain("2024-02-29");
  expect(view.match(/查看来源/g)).toHaveLength(1);
  expect(view).toContain("查看用量");
  expect(accountReads).toBe(0);
  expect(view).not.toContain("0 积分");
  expect(view).toContain("查看来源");
  expect(view).toContain('data-message-id="entry"');
  expect(view).toContain("最新");
});
