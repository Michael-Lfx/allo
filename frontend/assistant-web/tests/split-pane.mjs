import assert from "node:assert/strict";
import { createServer as createHttpServer } from "node:http";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import tailwind from "@tailwindcss/postcss";
import { build } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT || "playwright-core");

const rootDir = resolve("frontend/assistant-web").replaceAll("\\", "/");
const VIRTUAL_ID = rootDir + "/tests/__split-pane-virtual-entry.tsx";
const examplesPath = resolve("docs/contract-v1.examples.json").replaceAll("\\", "/");

const entryCode = `
import "@flowy/design-system/styles.css";
import "${rootDir}/src/workspace.css";
import "${rootDir}/src/i18n";
import i18n from "i18next";
import { createElement, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { TimestampProvider, TooltipProvider } from "@flowy/design-system";
import { SessionController } from "${rootDir}/src/assistant-api/session";
import { FileContext } from "${rootDir}/src/files/OutputsPanel";
import { FreeGrid } from "${rootDir}/src/shell/FreeGrid";
import { TaskList } from "${rootDir}/src/tasks/TaskList";
import examples from "${examplesPath}";

const cases = examples.cases;
const pick = (id) => structuredClone(cases.find((c) => c.caseId === id).response.data);

const [d2a, d2b] = pick("D2").tasks;
const h1 = pick("H1").tasks[0];

const taskA = {
  ...d2a,
  taskId: "task-a",
  sourceId: "m-a1",
  title: "SQLite FTS5 入门",
  revision: "1",
  received: "1",
  state: "running",
  progress: "正在整理建表与查询示例",
  waiting: null,
  latest: null,
};

const taskB = {
  ...d2b,
  taskId: "task-b",
  sourceId: "m-b1",
  title: "深圳三日攻略",
  revision: "2",
  received: "1",
  state: "waiting",
  progress: "等待确认第三天饮食偏好",
  waiting: h1.waiting,
  latest: null,
};

const extraEnded = {
  ...d2a,
  taskId: "task-c",
  sourceId: "m-c1",
  title: "已完成归档任务",
  revision: "1",
  received: "1",
  state: "finished",
  progress: null,
  waiting: null,
  latest: null,
};

const mainMessages = [];
for (let i = 0; i < 24; i++) {
  mainMessages.push({
    messageId: "m-hist-" + i,
    taskId: null,
    turnId: null,
    replyTo: null,
    origin: i % 2 === 0 ? "user" : "main",
    text: "主聊历史消息 #" + i + "：用于验证滚动位置保持与窄屏返回不跳底。".repeat(3),
    uploadIds: [],
    assets: [],
    createdAt: new Date(Date.UTC(2026, 0, 1, 0, i, 0)).toISOString(),
  });
}
mainMessages.push({
  messageId: "m-a1",
  taskId: null,
  turnId: null,
  replyTo: null,
  origin: "user",
  text: "请帮我写一份 SQLite FTS5 检索入门文档",
  uploadIds: [],
  assets: [],
  createdAt: new Date(Date.UTC(2026, 0, 1, 1, 0, 0)).toISOString(),
});
mainMessages.push({
  messageId: "m-b1",
  taskId: null,
  turnId: null,
  replyTo: null,
  origin: "user",
  text: "请帮我规划一份深圳三日行程攻略",
  uploadIds: [],
  assets: [],
  createdAt: new Date(Date.UTC(2026, 0, 1, 1, 5, 0)).toISOString(),
});

const taskMessages = {
  "task-a": [
    {
      messageId: "ta-1",
      taskId: "task-a",
      turnId: null,
      replyTo: null,
      origin: "work",
      text: "已开始撰写 SQLite FTS5 检索示例。",
      uploadIds: [],
      assets: [],
      createdAt: new Date(Date.UTC(2026, 0, 1, 1, 1, 0)).toISOString(),
    },
  ],
  "task-b": [
    {
      messageId: "tb-1",
      taskId: "task-b",
      turnId: null,
      replyTo: null,
      origin: "work",
      text: "第三天晚餐偏好待确认。",
      uploadIds: [],
      assets: [],
      createdAt: new Date(Date.UTC(2026, 0, 1, 1, 6, 0)).toISOString(),
    },
  ],
};

const port = {
  async listen() {
    return () => {};
  },
  async send(name, { v, requestId, epoch, body }) {
    const header = { v, requestId, epoch };
    let data;
    switch (name) {
      case "pa_session_get":
        data = pick("A1");
        break;
      case "pa_capabilities_get":
        data = { ...pick("M1"), taskId: body.taskId };
        break;
      case "pa_usage_get":
        data = pick("U1");
        break;
      case "pa_snapshot_get":
        data = { mainChatId: "main", seq: "30", tasks: [taskA, taskB], nextCursor: null };
        break;
      case "pa_messages_get": {
        const list = body.taskId === null ? mainMessages : (taskMessages[body.taskId] ?? []);
        data = { items: [...list].reverse(), nextCursor: null };
        break;
      }
      default:
        throw new Error("Unexpected command: " + name);
    }
    return { ...header, ok: true, data };
  },
};

const app = new SessionController(port);
const rootEl = document.getElementById("root");
const root = createRoot(rootEl);

function Harness() {
  useSyncExternalStore(app.subscribe, () => app.view, () => app.view);
  const [panelOpen, setPanelOpen] = useState(false);
  const [allClicked, setAllClicked] = useState(0);
  window.__setPanelCheck = setPanelOpen;
  window.__allClicked = () => allClicked;
  const content = panelOpen
    ? createElement(
        "div",
        { style: { width: "360px", padding: "8px" }, "data-panel-harness": "" },
        ...[undefined, []].map(tasks => createElement(TaskList, {tasks, selected:null, open:()=>{}})),
        createElement(TaskList, {
          tasks: [taskA, taskB, extraEnded],
          selected: app.targetTask ?? null,
          variant: "panel",
          open: (id) => {
            window.__panelOpened = id;
            app.selectTask(id);
          },
        }),
        createElement(
          "div",
          { "data-quick-harness": "" },
          createElement(TaskList, {
            tasks: [taskA, taskB],
            selected: app.targetTask ?? null,
            variant: "quick",
            open: (id) => {
              window.__quickOpened = id;
            },
            onOpenAll: () => setAllClicked((n) => n + 1),
          }),
        ),
      )
    : createElement(
        FileContext.Provider,
        { value: app },
        createElement(
          "div",
          { className: "pa-route", style: { height: "100vh", width: "100vw", overflow: "hidden" } },
          createElement(FreeGrid, { app }),
        ),
      );
  return createElement(
    TimestampProvider,
    { locale: "zh-CN" },
    createElement(TooltipProvider, null, content),
  );
}

window.__app = app;
void (async () => {
  await i18n.changeLanguage("zh-CN");
  await app.start();
  root.render(createElement(Harness));
})();
`;

const virtualPlugin = {
  name: "split-pane-virtual-entry",
  resolveId(id) {
    if (id.replaceAll("\\", "/") === VIRTUAL_ID) return VIRTUAL_ID;
  },
  load(id) {
    if (id.replaceAll("\\", "/") === VIRTUAL_ID) return entryCode;
  },
};

const { output } = await build({
  configFile: false,
  root: rootDir,
  worker: { format: "es" },
  plugins: [virtualPlugin],
  css: { postcss: { plugins: [tailwind()] } },
  logLevel: "error",
  esbuild: { jsx: "automatic" },
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  build: {
    write: false,
    cssCodeSplit: false,
    rollupOptions: {
      input: VIRTUAL_ID,
      output: { format: "iife", inlineDynamicImports: true },
    },
  },
});

const jsCode = output.find((item) => item.type === "chunk" && item.isEntry)?.code;
const cssCode = output
  .filter((item) => item.type === "asset" && item.fileName.endsWith(".css"))
  .map((item) => String(item.source))
  .join("\n");
assert.ok(jsCode, "bundle JS entry produced");
assert.ok(cssCode.length > 0, "bundle CSS produced");

const httpServer = createHttpServer((req, res) => {
  if (req.url === "/app.js") {
    res.writeHead(200, { "content-type": "application/javascript; charset=utf-8" });
    res.end(jsCode);
    return;
  }
  if (req.url === "/app.css") {
    res.writeHead(200, { "content-type": "text/css; charset=utf-8" });
    res.end(cssCode);
    return;
  }
  res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
  res.end('<!doctype html><html data-theme="ember"><head><link rel="stylesheet" href="/app.css"></head><body style="margin:0"><div id="root"></div><script src="/app.js"></script></body></html>');
});
await new Promise((done) => httpServer.listen(0, "127.0.0.1", done));
const origin = `http://127.0.0.1:${httpServer.address().port}`;

const browser = await chromium.launch({
  executablePath: process.env.B1_HEADLESS,
  headless: true,
});

async function mountPage(width, height) {
  const ctx = await browser.newContext({ locale: "zh-CN", viewport: { width, height } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on("pageerror", (error) => {
    errors.push(error.message);
    console.error("PAGEERROR:", error.message);
  });
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (url.origin === origin) return route.continue();
    errors.push("external: " + route.request().url());
    return route.abort();
  });
  await page.goto(origin + "/");
  await page.locator(".free-grid").waitFor();
  await page.locator(".chat-page [data-chat-scroller]").waitFor();
  await page.locator(".chat-page [data-chat-card-message='m-b1']").waitFor();
  return { ctx, page, errors };
}

const settle = (page) =>
  page.evaluate(
    () =>
      new Promise((resolveFrame) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolveFrame())),
      ),
  );

try {
  // ── 1. Desktop 1280×800: dual-pane open/close, dual-task switch, drag & keyboard resize ──
  {
    const { ctx, page, errors } = await mountPage(1280, 800);
    const grid = page.locator(".free-grid");
    const main = page.locator(".chat-page");
    const scroller = main.locator("[data-chat-scroller]");
    const side = page.locator("aside.task-workspace");

    assert.equal(await grid.getAttribute("data-open"), "false");
    assert.equal(await side.count(), 0);
    assert.equal(await page.locator('[role="separator"]').count(), 0);

    // Scroll main chat up to mid-history & type a main draft
    await settle(page);
    await scroller.hover();
    await page.mouse.wheel(0, -600);
    await settle(page);
    const savedMainTop = await scroller.evaluate((el) => {
      if (el.scrollHeight <= el.clientHeight + 200) throw new Error("main chat did not overflow");
      return el.scrollTop;
    });
    assert.ok(savedMainTop > 0 && savedMainTop < (await scroller.evaluate((el) => el.scrollHeight - el.clientHeight - 50)),
      `expected mid-history scroll position, got ${savedMainTop}`);

    await main.locator("textarea").fill("主聊未发送草稿");

    // Open Task A via quick tasks popover
    const quickBtn = main.locator("[data-quick-tasks]");
    await quickBtn.click();
    assert.equal(await page.locator(".task-list button").count(), 2, "quick task list keeps 1 button per task");
    await page.locator('[data-task-list-row="task-a"] button').click();

    assert.equal(await grid.getAttribute("data-open"), "true");
    await side.waitFor();
    assert.equal(await side.getAttribute("aria-label"), "SQLite FTS5 入门");
    assert.equal(await main.isVisible(), true);
    assert.equal(await side.isVisible(), true);

    const tabA = side.locator('[data-tool-tab="task-a"] [role="tab"]');
    assert.equal(await tabA.getAttribute("aria-selected"), "true");
    assert.equal(await main.locator("textarea").inputValue(), "主聊未发送草稿");
    assert.ok(Math.abs((await scroller.evaluate((el) => el.scrollTop)) - savedMainTop) <= 2,
      `opening split pane must preserve main chat scroll position ${savedMainTop} -> ${await scroller.evaluate(el=>el.scrollTop)}`);

    // Enter draft in Task A
    assert.equal(await side.locator("[data-horizontal-scroll]").count(), 1);
    const originalField = await side.locator("textarea:visible").elementHandle();
    await side.locator("textarea:visible").fill("任务 A 草稿");

    // Open Task B and verify dual-task tab strip + authoritative title/draft isolation
    await quickBtn.click();
    await page.locator('[data-task-list-row="task-b"] button').click();
    assert.equal(await side.getAttribute("aria-label"), "深圳三日攻略");
    const tabB = side.locator('[data-tool-tab="task-b"] [role="tab"]');
    assert.equal(await tabB.getAttribute("aria-selected"), "true");
    assert.equal(await tabA.getAttribute("aria-selected"), "false");
    assert.equal(await side.locator("textarea:visible").inputValue(), "", "switching to task B must not leak task A draft");
    await side.locator("textarea:visible").fill("任务 B 草稿");

    // Switch back to Task A via workspace tab strip
    await tabA.click();
    assert.equal(await side.getAttribute("aria-label"), "SQLite FTS5 入门");
    assert.equal(await tabA.getAttribute("aria-selected"), "true");
    assert.equal(await tabB.getAttribute("aria-selected"), "false");
    assert.ok(await originalField.evaluate(node => node.isConnected), "inactive task stays mounted");
    assert.equal(await side.locator("textarea:visible").inputValue(), "任务 A 草稿");
    assert.equal(await main.locator("textarea").inputValue(), "主聊未发送草稿");
    assert.ok(Math.abs((await scroller.evaluate((el) => el.scrollTop)) - savedMainTop) <= 2,
      "switching tasks must preserve main chat scroll position");

    // Drag-resize separator & enforce min/max/viewport bounds
    const separator = page.locator('[role="separator"][data-pane-resizer]');
    await separator.waitFor();
    const initialVal = Number(await separator.getAttribute("aria-valuenow"));
    const minVal = Number(await separator.getAttribute("aria-valuemin"));
    const maxVal = Number(await separator.getAttribute("aria-valuemax"));
    assert.ok(minVal >= 360, `min width must be >= 360, got ${minVal}`);
    assert.ok(maxVal <= 1280 - 360, `max width must leave >= 360 for task pane, got ${maxVal}`);

    const sepBox = await separator.boundingBox();
    const chatBefore = await main.boundingBox();
    await page.mouse.move(sepBox.x + sepBox.width / 2, sepBox.y + sepBox.height / 2);
    const shield=grid.locator("[data-pane-drag-shield]");
    await page.mouse.down();
    await shield.waitFor({timeout:2000});
    assert.equal(await shield.evaluate(el=>getComputedStyle(el).cursor),"col-resize");
    await page.mouse.move(sepBox.x + sepBox.width / 2 + 120, sepBox.y + sepBox.height / 2, { steps: 6 });
    await page.mouse.up();
    await shield.waitFor({state:"detached"});
    await settle(page);

    const chatAfterDrag = await main.boundingBox();
    const sideAfterDrag = await side.boundingBox();
    const gridBox = await grid.boundingBox();
    assert.ok(chatAfterDrag.width - chatBefore.width >= 100,
      `drag +120px should widen chat pane (${chatBefore.width} -> ${chatAfterDrag.width})`);
    assert.ok(Math.abs(chatAfterDrag.width + sideAfterDrag.width + 1 - gridBox.width) <= 2,
      "split panes plus separator must fit grid width");

    // Drag far right: clamps to max and preserves >= 360px side pane
    const sepBox2 = await separator.boundingBox();
    await page.mouse.move(sepBox2.x + sepBox2.width / 2, sepBox2.y + sepBox2.height / 2);
    await page.mouse.down();
    await page.mouse.move(2500, sepBox2.y + sepBox2.height / 2, { steps: 4 });
    await page.mouse.up();
    await settle(page);
    assert.ok((await side.boundingBox()).width >= 359, "task workspace never shrinks below 360px");

    const checkInsets = async (pane, expected) => {
      const values = await pane.locator(".chat-panel:visible").evaluate(panel => {
        const padding = el => parseFloat(getComputedStyle(el).paddingLeft);
        const floor = panel.querySelector("[data-chat-floor]");
        const transcript = panel.querySelector("[data-chat-transcript]").parentElement;
        return [padding(floor), padding(transcript)];
      });
      assert.deepEqual(values, [expected, expected], "chat insets must follow pane resize");
    };
    await checkInsets(side, 12);
    await checkInsets(main, 24);

    // Drag far left: clamps to min >= 360px chat pane
    const sepBox3 = await separator.boundingBox();
    await page.mouse.move(sepBox3.x + sepBox3.width / 2, sepBox3.y + sepBox3.height / 2);
    await page.mouse.down();
    await page.mouse.move(-500, sepBox3.y + sepBox3.height / 2, { steps: 4 });
    await page.mouse.up();
    await settle(page);
    assert.ok((await main.boundingBox()).width >= 359, "main chat never shrinks below 360px");

    await checkInsets(main, 12);
    await checkInsets(side, 24);

    // Keyboard resize & Home reset & double-click reset
    await separator.focus();
    const atMin = Number(await separator.getAttribute("aria-valuenow"));
    await page.keyboard.press("ArrowRight");
    assert.equal(Number(await separator.getAttribute("aria-valuenow")), atMin + 24);
    await page.keyboard.press("ArrowLeft");
    assert.equal(Number(await separator.getAttribute("aria-valuenow")), atMin);
    await page.keyboard.press("Home");
    assert.equal(Number(await separator.getAttribute("aria-valuenow")), initialVal);

    await page.keyboard.press("ArrowRight");
    assert.notEqual(Number(await separator.getAttribute("aria-valuenow")), initialVal);
    await separator.dblclick();
    assert.equal(Number(await separator.getAttribute("aria-valuenow")), initialVal);

    // No unauthorized localStorage keys (B1-FE-03)
    const storedKeys = await page.evaluate(() => Object.keys(localStorage));
    assert.deepEqual(storedKeys, [], "must not write unauthorized localStorage keys");

    // Close active Tab A -> falls back to open neighbour Tab B
    await side.locator('[data-tool-tab="task-a"] [data-tool-tab-close]').click();
    assert.equal(await side.getAttribute("aria-label"), "深圳三日攻略");
    assert.equal(await side.locator("textarea:visible").inputValue(), "任务 B 草稿");

    // Collapse workspace via direct `aside > button` (existing suite hook)
    await side.locator(":scope > button").click();
    assert.equal(await grid.getAttribute("data-open"), "false");
    assert.equal(await side.count(), 0);
    assert.equal(await main.locator("textarea").inputValue(), "主聊未发送草稿");
    assert.ok(Math.abs((await scroller.evaluate((el) => el.scrollTop)) - savedMainTop) <= 2,
      "closing desktop split pane preserves main scroll");
    const focusInMain = await page.evaluate(() => {
      const chat = document.querySelector(".chat-page");
      return Boolean(chat && document.activeElement && chat.contains(document.activeElement));
    });
    assert.equal(focusInMain, true, "closing split pane returns keyboard focus inside main chat");

    // Verify B↔C TaskList panel variant + Ended fold + quick variant onOpenAll
    await page.evaluate(() => window.__setPanelCheck(true));
    const panel = page.locator("[data-panel-harness]");
    await panel.waitFor();
    const statusInsets = await panel.locator(":scope > p").evaluateAll(nodes =>
      nodes.map(node => parseFloat(getComputedStyle(node).paddingLeft)));
    assert.deepEqual(statusInsets, [12, 12], "pending and empty states align with list rows");
    assert.equal(await panel.locator('[data-task-list-group="needs_you"] [data-task-list-row="task-b"]').count(), 1);
    assert.equal(await panel.locator('[data-task-list-group="active"] [data-task-list-row="task-a"]').count(), 1);
    assert.equal(await panel.locator('[data-task-list-group="ended"] [data-task-list-row="task-c"]').count(), 1);
    const endedToggle = panel.locator('[data-task-list-group="ended"] > button');
    assert.equal(await endedToggle.getAttribute("aria-expanded"), "true");
    await endedToggle.click();
    assert.equal(await endedToggle.getAttribute("aria-expanded"), "false");
    assert.equal(await panel.locator('[data-task-list-group="ended"] [data-task-list-row="task-c"]').count(), 0);
    await endedToggle.click();
    assert.equal(await panel.locator('[data-task-list-group="ended"] [data-task-list-row="task-c"]').count(), 1);

    const quickHarness = panel.locator("[data-quick-harness]");
    assert.equal(await quickHarness.locator(".task-list button").count(), 2, "quick variant keeps 2 task buttons inside .task-list");
    await quickHarness.locator("[data-task-list-open-all]").click();
    assert.equal(await page.evaluate(() => window.__allClicked()), 1);

    assert.deepEqual(errors, []);
    console.log("V05 desktop 1280x800 split/switch/resize/panel PASS");
    await ctx.close();
  }

  // ── 2. Narrow viewports (360×840 and 767×800): fullscreen switch, back to main, scroll & focus restore ──
  for (const [width, height, triggerSelector] of [
    [360, 840, "[data-quick-tasks]"],
    [767, 800, '[data-chat-card-message="m-a1"] .open-source-task'],
  ]) {
    const { ctx, page, errors } = await mountPage(width, height);
    const grid = page.locator(".free-grid");
    const main = page.locator(".chat-page");
    const scroller = main.locator("[data-chat-scroller]");
    const side = page.locator("aside.task-workspace");

    await settle(page);
    await scroller.hover();
    await page.mouse.wheel(0, -500);
    await settle(page);
    // Move to the source before recording the user's reading position. Browser
    // focus and Playwright clicks scroll off-screen buttons into view.
    await main.locator(triggerSelector).first().scrollIntoViewIfNeeded();
    await settle(page);
    const savedTop = await scroller.evaluate((el) => el.scrollTop);
    assert.ok(savedTop > 50, `${width}px: expected non-zero mid-history scrollTop, got ${savedTop}`);

    // Focus trigger inside main chat and open Task A
    const trigger = main.locator(triggerSelector).first();
    await trigger.focus();
    const expectedTriggerAttr = await trigger.evaluate((el) =>
      el.hasAttribute("data-quick-tasks") ? "quick" : "source",
    );

    if (expectedTriggerAttr === "quick") {
      await trigger.click();
      await page.locator('[data-task-list-row="task-a"] button').click();
    } else {
      await trigger.click();
    }
    await settle(page);

    assert.equal(await grid.getAttribute("data-open"), "true");
    await side.waitFor();
    assert.equal(await side.getAttribute("aria-label"), "SQLite FTS5 入门");
    assert.equal(await main.isVisible(), false, `${width}px: main chat must be hidden while task workspace is open`);
    assert.equal(await page.locator('[role="separator"]').count(), 0, `${width}px: no desktop resizer in compact mode`);

    const sideBox = await side.boundingBox();
    assert.ok(sideBox.width >= width - 2, `${width}px: task workspace fills viewport width (${sideBox.width})`);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1);
    assert.equal(overflow, false, `${width}px: no horizontal overflow while task pane open`);

    // Switch to Task B from inside compact workspace header dropdown
    await side.locator("[data-tool-all-tabs]").click();
    await page.getByRole("menuitem", { name: /深圳三日攻略/ }).click();
    assert.equal(await side.getAttribute("aria-label"), "深圳三日攻略");

    // Return to main chat via `aside > button`
    await side.locator(":scope > button").click();
    await settle(page);

    assert.equal(await grid.getAttribute("data-open"), "false");
    assert.equal(await side.count(), 0);
    assert.equal(await main.isVisible(), true);

    const restoredTop = await scroller.evaluate((el) => el.scrollTop);
    assert.ok(
      Math.abs(restoredTop - savedTop) <= 2,
      `${width}px: returning to main chat must preserve scrollTop (${savedTop} -> ${restoredTop})`,
    );

    const restoredFocus = await page.evaluate((kind) => {
      const el = document.activeElement;
      const chat = document.querySelector(".chat-page");
      if (!el || !chat || !chat.contains(el)) return { inMain: false, matched: false, tag: el?.tagName ?? null };
      const matched =
        kind === "quick"
          ? el.hasAttribute("data-quick-tasks")
          : el.classList.contains("open-source-task");
      return { inMain: true, matched, tag: el.tagName };
    }, expectedTriggerAttr);
    assert.deepEqual(
      restoredFocus,
      { inMain: true, matched: true, tag: "BUTTON" },
      `${width}px: keyboard focus must return to exact trigger inside .chat-page`,
    );

    assert.deepEqual(errors, []);
    console.log(`V05 narrow ${width}x${height} fullscreen switch, scroll & focus restore PASS`);
    await ctx.close();
  }
} finally {
  await browser.close();
  httpServer.close();
}
