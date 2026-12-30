import tailwind from "@tailwindcss/postcss";
import { build } from "vite";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import assert from "node:assert/strict";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT || "playwright-core");
const srcRoot = resolve("frontend/assistant-web/src").replaceAll("\\", "/");
const anchorFile = resolve("frontend/assistant-web/src/main.tsx");
const virtualId = "\0task-cards-harness.mjs";

const harnessCode = `
import "@flowy/design-system/styles.css";
import { createElement } from "react";
import { createRoot } from "react-dom/client";
import i18n from "i18next";
import "${srcRoot}/i18n";
import { InputQueue } from "${srcRoot}/assistant-api/inputs";
import { TaskChatCard } from "${srcRoot}/tasks/TaskChatCard";
import { ErrorEventView } from "${srcRoot}/chat/ErrorEventView";

const calls = [];
let mode = "accept";
let refreshed = 0;

const port = {
  async listen() { return () => {}; },
  async send(command, { requestId, epoch, body }) {
    calls.push({ command, body });
    if (mode === "drop") throw Error("simulated transport drop");
    if (mode === "stale_revision") {
      return {
        v: 1, requestId, epoch, ok: false,
        error: {
          code: "STALE_REVISION", messageKey: "pa.error.stale_revision", scope: "task",
          inputId: String(body.inputId), taskId: body.taskId ?? null, revision: "2",
          intake: "notAccepted", action: "refresh",
        },
      };
    }
    return {
      v: 1, requestId, epoch, ok: true,
      data: {
        inputId: String(body.inputId), intake: "accepted",
        messageId: "m-" + calls.length, turnId: null, disposition: "queued",
        links: body.taskId ? [{ taskId: String(body.taskId), revision: "2", received: "1" }] : [],
      },
    };
  },
};

let queue = new InputQueue(port, "e1", () => {}, () => true, () => { refreshed++; });
let root = null;
let opened = [];

function mountState(state) {
  if (!root) root = createRoot(document.getElementById("root"));
  root.render(
    createElement(
      "main",
      { className: "min-h-screen w-full bg-chat-canvas p-3 text-foreground" },
      createElement(
        "div",
        { className: "mx-auto flex w-full max-w-2xl flex-col gap-4" },
        createElement(TaskChatCard, {
          task: state.task,
          queue,
          variant: state.variant ?? "header",
          errorCode: state.errorCode,
          onOpenTask: state.withOpen ? (id) => opened.push(id) : undefined,
        }),
        state.statusError
          ? createElement(ErrorEventView, {
              code: state.statusError,
              presentation: "status",
              onAction: () => void queue.lookup(state.task.taskId),
            })
          : null,
      ),
    ),
  );
}

window.__cards = {
  calls,
  opened,
  refreshed: () => refreshed,
  setMode: (next) => { mode = next; },
  async setLocale(locale) {
    await i18n.changeLanguage(locale);
    document.documentElement.lang = locale;
  },
  setTheme(theme, dark) {
    document.documentElement.dataset.theme = theme;
    document.documentElement.classList.toggle("dark", dark);
  },
  render: mountState,
  reattach(state) {
    const saved = queue.checkpoint();
    if (root) {
      root.unmount();
      root = null;
    }
    queue.close();
    queue = new InputQueue(port, "e1", () => {}, () => true, () => { refreshed++; });
    queue.restore(saved);
    mountState(state);
  },
  resetQueue() {
    queue.close();
    queue = new InputQueue(port, "e1", () => {}, () => true, () => { refreshed++; });
  },
};
`;

const { output } = await build({
  configFile: false,
  root: resolve("frontend/assistant-web"),
  css: { postcss: { plugins: [tailwind()] } },
  logLevel: "error",
  esbuild: { jsx: "automatic" },
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  plugins: [
    {
      name: "virtual-task-cards-harness",
      resolveId(id, importer) {
        if (id === virtualId) return virtualId;
        if (importer === virtualId) return this.resolve(id, anchorFile, { skipSelf: true });
      },
      load(id) {
        if (id === virtualId) return harnessCode;
      },
    },
  ],
  build: {
    write: false,
    rollupOptions: {
      input: virtualId,
      output: { format: "iife" },
    },
  },
});

const jsAsset = output.find((item) => item.type === "chunk" && item.isEntry);
const cssAssets = output.filter((item) => item.type === "asset" && item.fileName.endsWith(".css"));
assert(jsAsset, "missing entry bundle");

const baseTask = {
  taskId: "task-b",
  sourceId: "m-b1",
  title: "深圳三日游静态网页攻略",
  revision: "1",
  received: "1",
  state: "running",
  progress: "正在核对第三天路线与餐食",
  waiting: null,
  latest: null,
};

const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS, headless: true });
try {
  const matrix = [
    { theme: "ember", dark: false, locale: "zh-CN", width: 1280 },
    { theme: "slate", dark: true, locale: "en", width: 360 },
  ];

  for (const env of matrix) {
    const page = await browser.newPage({
      locale: env.locale,
      colorScheme: env.dark ? "dark" : "light",
      viewport: { width: env.width, height: 800 },
    });
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await page.route("http://127.0.0.1/**", route => route.fulfill({
      contentType: "text/html",
      body: "<!doctype html><html><head></head><body><div id='root'></div></body></html>",
    }));
    await page.goto("http://127.0.0.1/");
    page.setDefaultTimeout(5000);
    for (const css of cssAssets) {
      await page.addStyleTag({ content: String(css.source) });
    }
    await page.addScriptTag({ content: jsAsset.code });
    await page.evaluate(
      async ({ theme, dark, locale }) => {
        window.__cards.setTheme(theme, dark);
        await window.__cards.setLocale(locale);
      },
      env,
    );

    const assertNoOverflow = async (label) => {
      const overflow = await page.evaluate(
        () => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
      );
      assert.equal(overflow, false, `${JSON.stringify(env)} ${label} horizontal overflow`);
    };

    // 1. Running -> Pause -> Paused (revision > received) -> Resume
    await page.evaluate((task) => window.__cards.render({ task, variant: "header" }), baseTask);
    await page.locator('[data-task-card="task-b"][data-task-state="running"]').waitFor();
    const cardRadius = await page
      .locator('[data-task-card="task-b"]')
      .evaluate((el) => parseFloat(getComputedStyle(el).borderTopLeftRadius));
    assert.ok(cardRadius >= 12, `expected Rome card radius >= 12, got ${cardRadius}`);
    await assertNoOverflow("running");

    await page.getByRole("button", { name: env.locale === "zh-CN" ? "暂停" : "Pause" }).click();
    const pauseCall = await page.evaluate(() => window.__cards.calls.at(-1));
    assert.equal(pauseCall.command, "pa_input_submit");
    assert.equal(pauseCall.body.kind, "pause");
    assert.equal(pauseCall.body.expectedRevision, "1");
    assert.equal(pauseCall.body.waitId, null);

    await page.evaluate(
      (task) => window.__cards.render({ task, variant: "header" }),
      { ...baseTask, state: "paused", revision: "2", received: "1" },
    );
    await page.locator('[data-task-card="task-b"][data-task-state="paused"]').waitFor();
    await page.locator("[data-task-await-receipt]").waitFor();
    await assertNoOverflow("paused-revision");

    await page.getByRole("button", { name: env.locale === "zh-CN" ? "恢复" : "Resume" }).click();
    const resumeCall = await page.evaluate(() => window.__cards.calls.at(-1));
    assert.equal(resumeCall.body.kind, "resume");
    assert.equal(resumeCall.body.expectedRevision, "2");

    // 2. Waiting approval -> Approve -> SettledCard fold & read-only expand -> Reattach keeps settled -> New waitId re-opens
    const approvalTask = {
      ...baseTask,
      state: "waiting",
      revision: "2",
      received: "2",
      waiting: { waitId: "q1", kind: "approval", prompt: "确认发送最终日程给团队成员？" },
    };
    await page.evaluate(
      (task) => window.__cards.render({ task, variant: "embedded", withOpen: true }),
      approvalTask,
    );
    await page.locator("[data-approval-card]").waitFor();
    await page.locator("[data-chat-task-open]").waitFor();
    await assertNoOverflow("waiting-approval");

    const openBtn = page.getByRole("button", { name: env.locale === "zh-CN" ? "打开任务" : "Open task" });
    await openBtn.click();
    assert.deepEqual(await page.evaluate(() => window.__cards.opened.slice(-1)), ["task-b"]);

    const countBeforeApprove = await page.evaluate(() => window.__cards.calls.length);
    await page.getByRole("button", { name: env.locale === "zh-CN" ? "批准" : "Approve" }).click();
    await page.locator("[data-settled-card]").waitFor();
    const approveCall = await page.evaluate(() => window.__cards.calls.at(-1));
    assert.equal(approveCall.body.kind, "approve");
    assert.equal(approveCall.body.waitId, "q1");
    assert.equal(approveCall.body.expectedRevision, "2");
    assert.equal(await page.locator("[data-approval-card]").count(), 0);

    // Click folded SettledCard -> expands original approval in strictly read-only mode (no active buttons)
    const foldButton = page.locator("[data-settled-card] > button");
    assert.equal(await foldButton.getAttribute("aria-expanded"), "false");
    await foldButton.click();
    assert.equal(await foldButton.getAttribute("aria-expanded"), "true");
    await page.locator("[data-settled-card] [data-approval-card]").waitFor();
    assert.equal(await page.locator("[data-settled-card] [data-approval-card] button").count(), 0);
    await assertNoOverflow("settled-expanded");

    // Reattach with same snapshot -> stays settled, zero new IPC writes
    await page.evaluate((task) => window.__cards.reattach({ task, variant: "embedded" }), approvalTask);
    await page.locator("[data-settled-card]").waitFor();
    assert.equal(await page.locator("[data-approval-card]").count(), 0);
    assert.equal(await page.evaluate(() => window.__cards.calls.length), countBeforeApprove + 1);

    // Newer waitId q2 -> fresh approval card appears (old acceptance never carries over)
    const newerApproval = { ...approvalTask, waiting: { ...approvalTask.waiting, waitId: "q2" } };
    await page.evaluate((task) => window.__cards.render({ task, variant: "embedded" }), newerApproval);
    await page.locator("[data-approval-card]").waitFor();

    // 3. Stale revision rejection -> shows localized ErrorEventView and refreshes without auto-retry
    await page.evaluate(() => window.__cards.setMode("stale_revision"));
    const beforeStale = await page.evaluate(() => window.__cards.calls.length);
    const refreshedBefore = await page.evaluate(() => window.__cards.refreshed());
    await page.getByRole("button", { name: env.locale === "zh-CN" ? "批准" : "Approve" }).click();
    await page.locator('[data-error-event="STALE_REVISION"]').waitFor();
    assert.equal(await page.evaluate(() => window.__cards.calls.length), beforeStale + 1);
    assert.equal(await page.evaluate(() => window.__cards.refreshed()), refreshedBefore + 1);
    await assertNoOverflow("stale-revision");

    // 4. Transport drop (UNCONFIRMED) -> disables controls, reattach keeps unknown, lookup checks original key
    await page.evaluate(() => {
      window.__cards.resetQueue();
      window.__cards.setMode("drop");
    });
    const infoTask = {
      ...baseTask,
      state: "waiting",
      waiting: { waitId: "q3", kind: "information", prompt: "第三天有哪些饮食偏好？" },
    };
    await page.evaluate((task) => window.__cards.render({ task, variant: "embedded" }), infoTask);
    await page.locator("[data-question-card]").waitFor();
    const beforeDrop = await page.evaluate(() => window.__cards.calls.length);
    await page.getByRole("button", { name: env.locale === "zh-CN" ? "暂停" : "Pause" }).click();
    await page.locator('[data-error-event="UNCONFIRMED"]').waitFor();
    const droppedInputId = await page.evaluate(() => window.__cards.calls.at(-1).body.inputId);
    assert.equal(
      await page.getByRole("button", { name: env.locale === "zh-CN" ? "暂停" : "Pause" }).isDisabled(),
      true,
    );

    // Reattach while unknown, then recover via original-key lookup
    await page.evaluate((task) => {
      window.__cards.setMode("accept");
      window.__cards.reattach({ task, variant: "embedded", statusError: "INPUT_CONFLICT" });
    }, infoTask);
    await page.locator('[data-error-event="INPUT_CONFLICT"][data-error-presentation="status"]').waitFor();
    await page.locator('[data-error-event="UNCONFIRMED"]').getByRole("button").click();
    await page.locator('[data-error-event="UNCONFIRMED"]').waitFor({ state: "detached" });
    const lookupCall = await page.evaluate(() => window.__cards.calls.at(-1));
    assert.equal(lookupCall.command, "pa_input_get");
    assert.equal(lookupCall.body.inputId, droppedInputId);
    assert.equal(await page.evaluate(() => window.__cards.calls.length), beforeDrop + 2);
    await assertNoOverflow("unconfirmed-recovered");

    assert.deepEqual(errors, [], `unexpected page errors: ${errors.join("; ")}`);
    console.log("V06 task-cards browser check PASS", env);
    await page.close();
  }
} finally {
  await browser.close();
}
