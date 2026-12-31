import { afterEach, expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { readFileSync } from "node:fs";
import type { Port } from "@flowy/desktop-bridge";
import i18n from "i18next";
import "../src/i18n";
import { checkSource } from "../../checks/boundaries";
import { checkTokens } from "../../checks/tokens";
import { InputQueue } from "../src/assistant-api/inputs";
import { bindTask, type Task } from "../src/assistant-api/task";
import { TaskChatCard } from "../src/tasks/TaskChatCard";
import { QuestionCard } from "../src/chat/entries/QuestionCard";
import { ApprovalCard } from "../src/tasks/approval/ApprovalCard";
import { SettledCard } from "../src/chat/entries/SettledCard";
import { ErrorEventView } from "../src/chat/ErrorEventView";
import { ProviderFailureCard } from "../src/chat/ProviderFailureCard";

const examples = JSON.parse(readFileSync("docs/contract-v1.examples.json", "utf8")).cases;
const h1Task: Task = examples.find((item: { caseId: string }) => item.caseId === "H1").response.data.tasks[0];
const d2Tasks: Task[] = examples.find((item: { caseId: string }) => item.caseId === "D2").response.data.tasks;

const idlePort: Port = {
  async listen() {
    return () => {};
  },
  async send(_command, { requestId, epoch, body }) {
    return {
      v: 1,
      requestId,
      epoch,
      ok: true,
      data: {
        inputId: String(body.inputId),
        intake: "accepted",
        messageId: "m-ok",
        turnId: null,
        disposition: "queued",
        links: [],
      },
    };
  },
};

afterEach(async () => {
  await i18n.changeLanguage("en");
});

test("V06 all six card and error modules obey semantic tokens, import boundaries and drop legacy CSS classes", () => {
  const files = [
    "tasks/TaskChatCard.tsx",
    "chat/entries/QuestionCard.tsx",
    "tasks/approval/ApprovalCard.tsx",
    "chat/entries/SettledCard.tsx",
    "chat/ErrorEventView.tsx",
    "chat/ProviderFailureCard.tsx",
  ];
  for (const rel of files) {
    const source = readFileSync("frontend/assistant-web/src/" + rel, "utf8");
    checkSource("assistant-web", rel, source);
    checkTokens(source);
    expect(source).not.toContain("lucide-react");
    expect(source).not.toMatch(/(?<!data-)\b(?:task-facts|question-card)\b/);
    expect(source).not.toMatch(/\b(?:openai|anthropic|chatgpt|claude|rome_credits|SwitchConfirmDialog)\b/i);
  }
});

test("V06 TaskChatCard renders all 8 authoritative states with read-only hooks and never spins for queued", async () => {
  await i18n.changeLanguage("zh-CN");
  const queue = new InputQueue(idlePort, "e1", () => {});
  const states: Task["state"][] = [
    "queued",
    "running",
    "waiting",
    "paused",
    "stopped",
    "failed",
    "finished",
    "unknown",
  ];
  for (const state of states) {
    const row: Task = {
      ...h1Task,
      state,
      waiting: state === "waiting" ? h1Task.waiting : null,
      latest: null,
    };
    const html = renderToStaticMarkup(createElement(TaskChatCard, { task: row, queue }));
    expect(html).toContain(`data-task-card="${row.taskId}"`);
    expect(html).toContain(`data-task-state="${state}"`);
    expect(html).toContain("rounded-16");
    if (state === "running") {
      expect(html).toContain("rome-status-spin");
    } else {
      expect(html).not.toContain("rome-status-spin");
    }
    if (state === "queued" || state === "running") {
      expect(html).toContain("暂停");
      expect(html).toContain("停止");
      expect(html).not.toContain("恢复");
    } else if (state === "paused") {
      expect(html).toContain("恢复");
      expect(html).toContain("停止");
      expect(html).not.toContain(">暂停</button>");
    } else if (state === "finished" || state === "stopped" || state === "failed" || state === "unknown") {
      expect(html).not.toContain("<button");
    }
  }
});

test("V06 TaskChatCard distinguishes revision accepted, task received, run ended and latest delivery", async () => {
  await i18n.changeLanguage("zh-CN");
  const queue = new InputQueue(idlePort, "e1", () => {});

  // Accepted revision ahead of task receipt
  const awaitingReceipt: Task = {
    ...h1Task,
    state: "paused",
    revision: "2",
    received: "1",
    waiting: null,
    latest: null,
  };
  const awaitingHtml = renderToStaticMarkup(createElement(TaskChatCard, { task: awaitingReceipt, queue }));
  expect(awaitingHtml).toContain("data-task-await-receipt");
  expect(awaitingHtml).toContain("修改已受理，等待任务实收。");
  expect(awaitingHtml).toContain("版本 2 · 实收版本 1");
  expect(awaitingHtml).not.toContain("data-task-latest");

  // Finished without published latest must not imply delivery
  const endedNoDelivery: Task = {
    ...d2Tasks[1],
    state: "finished",
    latest: null,
  };
  const endedHtml = renderToStaticMarkup(createElement(TaskChatCard, { task: endedNoDelivery, queue }));
  expect(endedHtml).toContain("运行结束");
  expect(endedHtml).not.toContain("data-task-await-receipt");
  expect(endedHtml).not.toContain("data-task-latest");

  // Finished with matching latest delivery shows read-only published asset badge
  const deliveredHtml = renderToStaticMarkup(createElement(TaskChatCard, { task: d2Tasks[1], queue }));
  expect(deliveredHtml).toContain(`data-task-latest="${d2Tasks[1].latest!.assetId}"`);
  expect(deliveredHtml).toContain("shenzhen.html");
  expect(deliveredHtml).toContain("v2");
});

test("V06 TaskChatCard supports Rome embedded variant with open link and waiting card expansion", async () => {
  await i18n.changeLanguage("en");
  const queue = new InputQueue(idlePort, "e1", () => {});
  const approvalTask: Task = {
    ...h1Task,
    waiting: { waitId: "q1", kind: "approval", prompt: "Publish the draft externally?" },
  };
  const html = renderToStaticMarkup(
    createElement(TaskChatCard, {
      task: approvalTask,
      queue,
      variant: "embedded",
      onOpenTask: () => {},
    }),
  );
  expect(html).toContain("data-task-card=\"task-b\"");
  expect(html).toContain("max-w-md");
  expect(html).toContain("data-chat-task-open");
  expect(html).toContain("Open task");
  expect(html).toContain("data-approval-card");
  expect(html).toContain("Publish the draft externally?");
  expect(html).toContain("Approve");
  expect(html).toContain("Decline");
});

test("V06 QuestionCard, ApprovalCard and SettledCard match Rome card framing and keep content inert", async () => {
  await i18n.changeLanguage("en");

  const questionHtml = renderToStaticMarkup(
    createElement(QuestionCard, {
      prompt: "<script>alert(1)</script>Prefer seafood?",
      waitId: "q1",
    }),
  );
  expect(questionHtml).toContain("data-question-card");
  expect(questionHtml).toContain("data-structured-unavailable");
  expect(questionHtml).toContain("rounded-12");
  expect(questionHtml).toContain("More information needed");
  expect(questionHtml).toContain("&lt;script&gt;alert(1)&lt;/script&gt;Prefer seafood?");
  expect(questionHtml).not.toContain("<script>");

  const approvalHtml = renderToStaticMarkup(
    createElement(ApprovalCard, {
      prompt: "Send email to recipient?",
      disabled: false,
      answer: () => {},
      waitId: "a1",
    }),
  );
  expect(approvalHtml).toContain("data-approval-card");
  expect(approvalHtml).toContain("border-warning-border");
  expect(approvalHtml).toContain("bg-warning-bg");
  expect(approvalHtml).toContain("Review this request");
  expect(approvalHtml).toContain("Send email to recipient?");
  expect(approvalHtml).toContain("data-approval-preview");
  expect(approvalHtml).toContain("Approve");
  expect(approvalHtml).toContain("Decline");

  const readOnlyApprovalHtml = renderToStaticMarkup(
    createElement(ApprovalCard, {
      prompt: "Send email to recipient?",
      disabled: true,
      readOnly: true,
      answer: () => {},
    }),
  );
  expect(readOnlyApprovalHtml).toContain("data-approval-card");
  expect(readOnlyApprovalHtml).not.toContain("<button");

  // Zero-prop backward compatibility for SettledCard
  const settledDefaultHtml = renderToStaticMarkup(createElement(SettledCard));
  expect(settledDefaultHtml).toContain("data-settled-card");
  expect(settledDefaultHtml).toContain('role="status"');
  expect(settledDefaultHtml).toContain("Response accepted. Waiting for an update.");
  expect(settledDefaultHtml).toContain("rounded-12");

  // Foldable SettledCard hides original details until expanded
  const settledFoldedHtml = renderToStaticMarkup(
    createElement(SettledCard, {
      title: "Send email to recipient?",
      outcome: "Response accepted. Waiting for an update.",
      full: createElement("div", null, "FULL_READONLY_BODY"),
    }),
  );
  expect(settledFoldedHtml).toContain("data-settled-card");
  expect(settledFoldedHtml).toContain('aria-expanded="false"');
  expect(settledFoldedHtml).toContain("Send email to recipient?");
  expect(settledFoldedHtml).not.toContain("FULL_READONLY_BODY");
});

test("V06 answered waiting task renders SettledCard instead of active ApprovalCard or QuestionCard", async () => {
  await i18n.changeLanguage("en");
  const queue = new InputQueue(idlePort, "e1", () => {});
  const approvalTask: Task = {
    ...h1Task,
    waiting: { waitId: "q1", kind: "approval", prompt: "Confirm external transfer?" },
  };
  await queue.submit(bindTask(approvalTask, "approve"));

  const html = renderToStaticMarkup(createElement(TaskChatCard, { task: approvalTask, queue }));
  expect(html).toContain("data-settled-card");
  expect(html).toContain("Response accepted. Waiting for an update.");
  expect(html).not.toContain("data-approval-card");
  expect(html).not.toContain(">Approve<");
  expect(html).not.toContain(">Decline<");

  // Malformed/unknown wait stays read-only with no QuestionCard or ApprovalCard
  const unknownWait: Task = {
    ...h1Task,
    waiting: { waitId: "q9", kind: "unknown", prompt: "Unknown prompt" },
  };
  const unknownHtml = renderToStaticMarkup(createElement(TaskChatCard, { task: unknownWait, queue }));
  expect(unknownHtml).not.toContain("data-approval-card");
  expect(unknownHtml).not.toContain("data-question-card");
  expect(unknownHtml).not.toContain("<button");
});

test("V06 ErrorEventView keeps A-D inline contract and supports Rome block and status presentations", async () => {
  await i18n.changeLanguage("zh-CN");

  // Default inline contract: INPUT_CONFLICT and UNCONFIRMED return null (compatible with ChatComposer)
  expect(renderToStaticMarkup(createElement(ErrorEventView, { code: "INPUT_CONFLICT" }))).toBe("");
  expect(renderToStaticMarkup(createElement(ErrorEventView, { code: "UNCONFIRMED" }))).toBe("");
  expect(renderToStaticMarkup(createElement(ErrorEventView, { code: "UNKNOWN_FUTURE" }))).toBe("");

  // Default inline known codes render localized span and NEVER leak raw "unavailable" key
  const inlineStale = renderToStaticMarkup(createElement(ErrorEventView, { code: "STALE_REVISION" }));
  expect(inlineStale).toContain('data-error-event="STALE_REVISION"');
  expect(inlineStale).toContain("任务版本有变化，请核对草稿。");
  expect(inlineStale).toMatch(/^<span\b/);

  const inlineUnavailable = renderToStaticMarkup(createElement(ErrorEventView, { code: "UNAVAILABLE" }));
  expect(inlineUnavailable).toContain('data-error-event="UNAVAILABLE"');
  expect(inlineUnavailable).not.toContain(">unavailable<");
  expect(inlineUnavailable).not.toContain(" · unavailable");

  // Block presentation renders Rome ProviderFailureCard frame for all structured E codes including conflict/unconfirmed
  const blockUnconfirmed = renderToStaticMarkup(
    createElement(ErrorEventView, {
      code: "UNCONFIRMED",
      presentation: "block",
      onAction: () => {},
    }),
  );
  expect(blockUnconfirmed).toContain('role="alert"');
  expect(blockUnconfirmed).toContain('data-error-event="UNCONFIRMED"');
  expect(blockUnconfirmed).toContain("data-provider-failure");
  expect(blockUnconfirmed).toContain("rounded-12");
  expect(blockUnconfirmed).toContain("border-l-warning");
  expect(blockUnconfirmed).toContain("查询原请求");

  const blockForbidden = renderToStaticMarkup(
    createElement(ErrorEventView, {
      code: "FORBIDDEN",
      presentation: "block",
      onAction: () => {},
    }),
  );
  expect(blockForbidden).toContain("border-l-destructive");
  expect(blockForbidden).toContain("暂不可用");
  // FORBIDDEN must not expose an unauthorized retry/lookup button
  expect(blockForbidden).not.toContain("<button");

  // Status presentation renders Rome frosted alert bar
  const statusConflict = renderToStaticMarkup(
    createElement(ErrorEventView, {
      code: "INPUT_CONFLICT",
      presentation: "status",
    }),
  );
  expect(statusConflict).toContain('role="alert"');
  expect(statusConflict).toContain('data-error-event="INPUT_CONFLICT"');
  expect(statusConflict).toContain("backdrop-blur-md");
  expect(statusConflict).toContain("请求冲突，已保留草稿。");

  // Direct ProviderFailureCard keeps inline default and supports block mode
  const directInline = renderToStaticMarkup(createElement(ProviderFailureCard, { code: "STALE_WAIT" }));
  expect(directInline).toContain("问题已更新，请核对后再答复。");
  const directBlock = renderToStaticMarkup(
    createElement(ProviderFailureCard, { code: "STALE_REVISION", presentation: "block" }),
  );
  expect(directBlock).toContain("data-provider-failure");
  expect(directBlock).toContain("rounded-12");
  expect(directBlock).toContain("任务版本有变化，请核对草稿。");
});

test("V06 PV07 header TaskChatCard avoids duplicating ChatComposer attempt alerts unless errorCode is passed", async () => {
  await i18n.changeLanguage("zh-CN");
  const failPort: Port = {
    async listen() {
      return () => {};
    },
    async send() {
      throw Error("lost response");
    },
  };
  const queue = new InputQueue(failPort, "e1", () => {});
  const running: Task = { ...h1Task, state: "running", waiting: null };
  await queue.submit(bindTask(running, "pause"));
  expect(queue.get("task-b")?.status).toBe("unknown");

  // Header mode (used inside Chat.tsx next to ChatComposer): disables controls, does not duplicate lookup button
  const headerHtml = renderToStaticMarkup(createElement(TaskChatCard, { task: running, queue }));
  expect(headerHtml).toContain('aria-busy="true"');
  expect(headerHtml).toContain("disabled");
  expect(headerHtml).not.toContain("查询原请求");

  // Embedded mode (standalone without ChatComposer): shows block ErrorEventView with original-key lookup
  const embeddedHtml = renderToStaticMarkup(
    createElement(TaskChatCard, { task: running, queue, variant: "embedded" }),
  );
  expect(embeddedHtml).toContain('data-error-event="UNCONFIRMED"');
  expect(embeddedHtml).toContain("查询原请求");

  // Explicit errorCode in header mode renders block error cleanly
  const explicitHtml = renderToStaticMarkup(
    createElement(TaskChatCard, { task: running, queue, errorCode: "STALE_REVISION" }),
  );
  expect(explicitHtml).toContain('data-error-event="STALE_REVISION"');
  expect(explicitHtml).toContain("任务版本有变化，请核对草稿。");
});

test("P4 structured failure cards use Rome status icons and keep PA codes", () => {
  for (const [code, icon] of [["STALE_WAIT", "circle-pause"], ["INVALID_INPUT", "triangle-alert"]] as const) {
    const html = renderToStaticMarkup(createElement(ProviderFailureCard, { code, presentation: "block" }));
    expect(html).toContain('data-provider-failure="' + code + '"');
    expect(html).toContain("lucide-" + icon);
    expect(html).not.toContain("<button");
  }
});

import { TraceBody, renderInlineBlock, renderRunBlocks, traceSnapshot } from "../src/chat/trace/AgentTrace";

test("W2 public trace steps remain inert and do not expose internal identifiers", () => {
  const html = renderToStaticMarkup(createElement(TraceBody, { renderInlineBlock, renderRunBlocks, ...traceSnapshot({
    turnId: "hidden-turn", traceId: "hidden-trace", status: "running", summary: "Public summary",
    steps: (["thinking", "tool", "subagent"] as const).map(kind => ({
      stepId: "hidden-" + kind, kind, title: kind, status: "done" as const, detail: "<img src=x>",
    })),
  }) }));
  expect(html.match(/<details/g)).toHaveLength(3);
  expect(html).toContain("&lt;img src=x&gt;");
  expect(html).not.toContain("<img");
  expect(html).not.toContain("hidden-turn");
  expect(html).not.toContain("hidden-trace");
});

test("C3 no PIN entry or secret grant, and no active controls on historical requests", () => {
  const props = {
    waitId: "q2", disabled: false, prompt: "Preview", actionName: "system:vault_apply",
    preview: {kind: "secret_access" as const, title: "Protected", summary: "", name: "example", ttlMinutes: 2, reason: "Example"},
    answer: () => { throw Error("not supported"); },
  };
  const html = renderToStaticMarkup(createElement(ApprovalCard, props));
  expect(html).not.toContain("<input");
  expect(html.match(/<button[^>]*disabled/g)?.length).toBe(2);
  const historical = renderToStaticMarkup(createElement(ApprovalCard, {...props, readOnly: true}));
  expect(historical).not.toContain("<button");
  expect(historical).not.toContain("data-chat-pending-card");
  const missing = renderToStaticMarkup(createElement(ApprovalCard, {prompt: "unknown", disabled: false, answer: props.answer}));
  expect(missing.match(/<button[^>]*disabled/g)?.length).toBe(2);
  expect(missing).not.toContain("data-chat-pending-card");
});

test("C4 task panel scopes its action menu to PA controls across all eight states", async () => {
  const {TaskList} = await import("../src/tasks/TaskList");
  const queue = new InputQueue(idlePort, "epoch", () => {});
  for (const state of ["queued","running","waiting","paused","failed","stopped","finished","unknown"] as const) {
    const task = {...d2Tasks[0], state, waiting: state === "waiting" ? h1Task.waiting : null};
    const html = renderToStaticMarkup(createElement(TaskList, {
      tasks:[task], variant:"panel", selected:null, open:()=>{}, queue,
    }));
    expect(html).toContain('data-task-list-row="'+task.taskId+'"');
    expect(html.includes('aria-haspopup="menu"')).toBe(
      ["queued","running","paused"].includes(state) ||
      (state === "waiting" && task.waiting?.kind === "information")
    );
  }
});
