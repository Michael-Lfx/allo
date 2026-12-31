import { build } from "vite";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT || "playwright-core");

const result = await build({
  configFile: false, worker: { format: "es" }, logLevel: "error", esbuild: { jsx: "automatic" },
  define: { "process.env.NODE_ENV": '"production"' },
  build: {
    write: false, minify: false,
    lib: { entry: "frontend/assistant-web/tests/scroll-fixture.mjs", formats: ["iife"], name: "ScrollFixture" },
    rollupOptions: { output: { inlineDynamicImports: true } },
  },
});
const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  page.on("pageerror", error => console.error(error));
  await page.route("**/*", route => route.abort());
  await page.setContent(`<!doctype html><style>
    [data-message-list] {position: relative; height: 400px; display: flex; flex-direction: column;}
    .message-list {height: 400px; overflow: auto; position: relative;}
    .message[data-origin=user] {min-height: 80px;}
    .sr-only, [data-bubble-toolbar] {position: absolute; top: 0; width: 1px; height: 1px; overflow: hidden;}
    [data-chat-bubble] {display: flow-root;}
    [data-timeline-track] { position:absolute; top:64px; bottom:128px; width:32px; }
    [data-timeline-track] button { position:absolute; }
    [data-jump-to-latest] {position:absolute; bottom:12px; left:50%;}
    </style><div id="root"></div>`);
  await page.addScriptTag({content: result[0].output[0].code});
  const log = page.getByRole("log");
  const jump = page.locator("[data-jump-to-latest]");
  const distance = () => log.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop);
  const settle = () => page.evaluate(() => new Promise(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => resolve())))));
  await log.waitFor();
  await settle();
  assert.equal(await distance(), 0, "opens on newest message");
  assert.equal(await jump.isVisible(), false, "jump-to-latest stays hidden at bottom");

  // Scroll up to read history: jump button appears and streaming never hijacks scroll.
  await log.hover();
  await page.mouse.wheel(0, -400);
  await page.waitForFunction(() => {
    const el = document.querySelector(".message-list");
    return el.scrollHeight - el.clientHeight - el.scrollTop > 200;
  });
  await settle();
  assert.equal(await jump.isVisible(), true, "jump-to-latest appears when scrolled up");
  const position = await log.evaluate(el => el.scrollTop);
  await page.evaluate(() => window.stream(25));
  await log.getByText("line 24", { exact: true }).waitFor();
  await settle();
  assert.equal(await log.evaluate(el => el.scrollTop), position, "stream preserves history position");
  assert.equal(await jump.isVisible(), true, "jump-to-latest stays visible during stream");

  // Loading older messages while reading history preserves the visible anchor message.
  const anchorMsg = log.locator('[data-chat-card-message="10"]');
  await log.evaluate(el => {
    const target = el.querySelector('[data-chat-card-message="10"]');
    el.scrollTop = Math.max(0, target.offsetTop - 40);
  });
  await settle();
  const anchorTopBefore = await anchorMsg.evaluate(el => el.getBoundingClientRect().top);
  const scrollHeightBefore = await log.evaluate(el => el.scrollHeight);
  // Trigger without Playwright moving the viewport to the button first.
  await page.getByRole("button", { name: /Earlier messages|查看更早的消息/ }).evaluate(button => button.click());
  await log.locator('[data-chat-card-message="old-0"]').waitFor();
  await settle();
  const anchorTopAfter = await anchorMsg.evaluate(el => el.getBoundingClientRect().top);
  const scrollHeightAfter = await log.evaluate(el => el.scrollHeight);
  assert.ok(scrollHeightAfter > scrollHeightBefore, "older history grew transcript height");
  assert.ok(Math.abs(anchorTopAfter - anchorTopBefore) <= 1,
    `older prepend preserved reading anchor (${anchorTopBefore} -> ${anchorTopAfter})`);
  assert.equal(await jump.isVisible(), true, "older prepend never forces jump to bottom");

  const readingTop = await anchorMsg.evaluate(el => el.getBoundingClientRect().top);
  await page.evaluate(() => window.finalizePreview("preview", "Finalized while reading"));
  await log.locator('[data-chat-card-message="preview"]').waitFor();
  await settle();
  assert.ok(Math.abs(await anchorMsg.evaluate(el => el.getBoundingClientRect().top) - readingTop) <= 1);
  assert.equal(await jump.isVisible(), true, "finalization preserves reading mode");

  assert.equal(await log.locator("[data-arrival]").count(), 0, "history and finalized previews do not animate");

  // Incoming assistant message while scrolled up must not hijack reading position.
  const readingScrollTop = await log.evaluate(el => el.scrollTop);
  await page.evaluate(() => window.appendMessage("bg-main", "main", "background reply"));
  await log.locator('[data-chat-card-message="bg-main"]').waitFor();
  await settle();
  assert.equal(await log.evaluate(el => el.scrollTop), readingScrollTop, "assistant reply preserves history position");

  assert.equal(await log.locator('[data-chat-card-message="bg-main"] [data-arrival="0"]').count(), 1);

  assert.equal(await log.locator("[data-concierge-unread-divider][role=separator]").count(), 1);
  assert.equal(await jump.getAttribute("data-unread-count"), "2");
  // Clicking jump-to-latest recovers stick-to-bottom immediately and follows new streams.
  await jump.click();
  await settle();
  assert.equal(await distance(), 0, "jump-to-latest scrolls to bottom immediately");
  assert.equal(await jump.isVisible(), false, "jump-to-latest hides after reaching bottom");
  assert.equal(await log.locator("[data-concierge-unread-divider][role=separator]").count(), 0);
  await page.evaluate(() => window.stream(30, "after-jump"));
  await log.getByText("line 29", { exact: true }).waitFor();
  await settle();
  assert.equal(await distance(), 0, "stick-to-bottom resumes after jump-to-latest");

  // Shrinking viewport keeps the latest line visible.
  await log.evaluate(el => el.style.height = "200px");
  await settle();
  assert.equal(await distance(), 0, "a shrinking viewport keeps the latest line visible");
  await log.evaluate(el => el.style.height = "400px");
  await settle();

  // Submitting a new user message while scrolled up returns to bottom.
  await log.hover();
  await page.mouse.wheel(0, -500);
  await settle();
  assert.equal(await jump.isVisible(), true, "scrolled up before user send");
  await page.evaluate(() => window.appendMessage("user-send", "user", "new user question"));
  await log.locator('[data-chat-card-message="user-send"]').waitFor();
  await settle();
  assert.equal(await distance(), 0, "new user message re-engages bottom");
  assert.equal(await jump.isVisible(), false, "jump-to-latest hides after user send");

  assert.equal(await log.locator('[data-chat-card-message="user-send"] [data-arrival="0"]').count(), 1);

  // Streaming -> finalized transition keeps geometry steady and preserves collapsed code blocks.
  await page.evaluate(() => window.streamText("live-plain", "Seamless transition check"));
  const liveBubble = log.locator("[data-chat-streaming]");
  await liveBubble.waitFor();
  await settle();
  assert.equal(await log.getAttribute("aria-busy"), "true", "log marks aria-busy during streaming");
  const liveRect = await liveBubble.boundingBox();
  await page.evaluate(() => window.finalizePreview("live-plain", "Seamless transition check"));
  const finalMsg = log.locator('[data-chat-card-message="live-plain"]');
  await finalMsg.waitFor();
  await settle();
  assert.equal(await log.locator("[data-chat-streaming]").count(), 0, "streaming hook clears after finalize");
  assert.equal(await log.getAttribute("aria-busy"), null, "aria-busy clears after finalize");
  const finalRect = await finalMsg.locator("[data-chat-bubble]").boundingBox();
  assert.ok(
    Math.abs(finalRect.x - liveRect.x) <= 0.5 &&
    Math.abs(finalRect.y - liveRect.y) <= 0.5 &&
    Math.abs(finalRect.width - liveRect.width) <= 0.5 &&
    Math.abs(finalRect.height - liveRect.height) <= 0.5,
    `streaming->finalized bubble did not jump (${JSON.stringify(liveRect)} -> ${JSON.stringify(finalRect)})`,
  );

  // Code block collapsed during streaming stays collapsed upon finalization.
  await page.evaluate(() => window.streamText("live-code", "```js\nconst value = 42;"));
  const liveFenceToggle = log.locator("[data-chat-streaming] [data-chat-code-block] button").first();
  await liveFenceToggle.waitFor();
  assert.equal(await liveFenceToggle.getAttribute("aria-expanded"), "true");
  await liveFenceToggle.click();
  assert.equal(await liveFenceToggle.getAttribute("aria-expanded"), "false");
  await page.evaluate(() => window.finalizePreview("live-code", "```js\nconst value = 42;\n```"));
  const finalCodeMsg = log.locator('[data-chat-card-message="live-code"]');
  await finalCodeMsg.waitFor();
  const finalToggle = finalCodeMsg.locator("[data-chat-code-block] button").first();
  assert.equal(await finalToggle.getAttribute("aria-expanded"), "false", "collapsed fence survives finalize");
  await finalToggle.click();
  assert.equal(await finalToggle.getAttribute("aria-expanded"), "true");
  await finalCodeMsg.locator("[data-copy-code]").waitFor();

  const markers = page.locator("[data-timeline-markers] button");
  await markers.first().waitFor({timeout: 2500});
  assert.equal(await markers.count(), 21);
  await markers.last().focus();
  await page.keyboard.press("Home");
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "message 0");
  await page.keyboard.press("Enter");
  await settle();
  assert.ok(await distance() > 400, "timeline jump leaves the latest message");
  assert.equal(await log.locator('[data-timeline-anchor="0"][data-timeline-landed]').count(), 1);
  await page.evaluate(() => {
    window.appendMessage("answer", "main", "reply to zero", "0");
    window.appendMessage("follow", "user", "follow up", "answer");
  });
  await log.locator('button[data-reply-quote="answer"]').click();
  const layer = page.locator("[data-chain-layer]");
  await layer.waitFor();
  await settle();
  assert.deepEqual(await layer.locator("[data-chat-card-message]").evaluateAll(nodes =>
    nodes.map(node => node.dataset.chatCardMessage)), ["0", "answer", "follow"]);
  assert.equal(await layer.locator("button[data-reply-quote]").count(), 0);
  await page.evaluate(() => window.appendMessage("more", "main", "second reply", "follow"));
  await layer.locator('[data-chat-card-message="more"]').waitFor();
  await page.keyboard.press("Escape");
  await layer.waitFor({ state:"detached" });
  console.log("V03 scroll, history prepend, jump-to-latest and streaming transition passed");
} finally {
  await browser.close();

}
