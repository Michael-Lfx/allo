import tailwind from "@tailwindcss/postcss";
import { build } from "vite";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import assert from "node:assert/strict";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const entry = resolve("frontend/assistant-web/tests/composer-routing-entry.mjs").replaceAll("\\", "/");
const { output } = await build({
  configFile: false,
  css: { postcss: { plugins: [tailwind()] } },
  logLevel: "error",
  esbuild: { jsx: "automatic" },
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  build: { write: false, rollupOptions: { input: entry, output: { format: "iife" } } }
});
const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS });
try {
  const page = await browser.newPage();
  await page.setContent('<div id="root"></div>');
  // Include production utilities so the decorative blur cannot capture clicks.
  await page.addScriptTag({ content: output.find(item => item.isEntry).code });
  assert.equal(await page.locator("[data-slot=progressive-blur]").evaluate(el => getComputedStyle(el).pointerEvents), "none");
  const field = page.locator("textarea");
  await field.fill("main draft");
  const bar = page.locator("[data-concierge-quick-bar]");
  assert.equal(await bar.count(), 1, "show main chat quick bar");
  assert.equal(await bar.locator("a").getAttribute("href"), "#/library");
  const tasks = bar.locator("[data-quick-tasks]");
  assert.equal(await tasks.getAttribute("aria-expanded"), "false");
  await tasks.click();
  await page.locator(".task-list button").click();
  assert.equal(await page.evaluate(() => window.selected), "task");
  assert.equal(await tasks.getAttribute("aria-expanded"), "false");
  assert.equal(await field.inputValue(), "main draft");
  await field.focus();
  assert.equal(await page.locator("form[data-chat-composer-box] .pending-files > li").count(), 2);
  assert.equal(await page.locator("[data-attach] svg.lucide-paperclip").count(), 1);
  await page.locator("[data-attach]").click();
  assert.equal(await field.evaluate(el => document.activeElement === el), true);
  assert.match(await page.locator(".pending-files").innerText(), /files.accepted.*files.parse.pending/);
  const actions = page.locator(".pending-files > li").last().locator("button");
  await actions.first().click();
  await actions.last().click();
  assert.deepEqual(await page.evaluate(() => window.events), [
    ["pick", null, "picker"], ["check", "u1"], ["cancel", "u1"],
  ]);
  await page.evaluate(() => window.show("task"));
  await page.locator("[data-chat-composer-toolbar]").waitFor({state:"attached"});
  assert.equal(await field.inputValue(), "");
  assert.equal(await page.locator("[data-attach], .pending-files").count(), 0);
  assert.equal(await bar.count(), 0);
  await field.fill("task draft");
  await page.evaluate(() => window.show(null));
  await page.locator("[data-attach]").waitFor();
  assert.equal(await field.inputValue(), "main draft");
  await field.press("Enter");
  const submit = await page.evaluate(() => window.events[3][1]);
  assert.deepEqual(submit.uploadIds, ["u0", "u1"]);
  assert.equal(submit.taskId, null);
  assert.equal(submit.text, "main draft");
  await page.evaluate(() => window.show("task"));
  await page.locator("[data-chat-composer-toolbar]").waitFor({state:"attached"});
  assert.equal(await field.inputValue(), "task draft");
  await page.evaluate(() => { window.revoked = true; window.show(null); });
  await bar.waitFor();
  assert.equal(await page.locator("[data-attach]").count(), 0);
  assert.match(await page.locator("form [role=alert]").innerText(), /files.UNAVAILABLE/);
  assert.equal(await page.locator("button[type=submit]").isDisabled(), true);
  await field.press("Enter");
  assert.equal(await page.evaluate(() => window.events.length), 4);
  console.log("V04 attachment controls, capability gate and per-target drafts passed");
} finally { await browser.close(); }
