import "../src/i18n";
import { expect, test } from "bun:test";
import { projectOutputs } from "../src/files/outputs/chat-outputs";
import { quickOutputs } from "../src/files/outputs/quick-outputs";
import type { Asset } from "../src/assistant-api/decode";

function asset(revision:string, taskId="a", name="draft.md"): Asset {
  return {taskId, revision, name, parentId:"shared",assetId:"one", mediaType:"text/plain",sha256:"0".repeat(64)};
}

test("C5c keeps exact revisions, isolates tasks and never fabricates a date for a snapshot", () => {
  const old = asset("1"), latest = asset("2"), other = asset("2","b");
  const messages = [{createdAt:"2026-01-01T00:00:00Z",assets:[old, latest]}];
  const tasks = [latest,other].map(latest => ({taskId:latest.taskId,title:latest.taskId,latest}));
  const all = projectOutputs(messages, tasks, null);
  expect(new Set(all.map(o => o.id)).size).toBe(3);
  expect(all.find(o => o.asset === latest)?.at).toBe(messages[0].createdAt);
  expect(all.find(o => o.asset === other)?.at).toBeNull();
  expect(projectOutputs(messages, tasks, "b").map(o => o.asset)).toEqual([other]);
});

test("C5c quick picks limit images per task, omit code and cap at five", () => {
  const assets = ["a.ts","b.png","c.png","d.png","e.md","f.md","g.md","h.md"].map((name,i) =>
    ({...asset(String(i),"a",name),mediaType:name.endsWith("png")?"image/png":"text/plain"}));
  const outputs = projectOutputs([{createdAt:"2026-01-01T00:00:00Z",assets}],[],null);
  expect(quickOutputs(outputs).map(o => o.name)).toEqual(["b.png","c.png","e.md","f.md","g.md"]);
});
