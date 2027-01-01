import {capture} from "./capture.mjs";
import tailwind from "@tailwindcss/postcss";
import { build } from "vite";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import assert from "node:assert/strict";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const entry = resolve("frontend/assistant-web/tests/composer-routing-entry.mjs").replaceAll("\\", "/");
const { output } = await build({
  configFile: false,
  worker: { format: "es" },
  css: { postcss: { plugins: [tailwind()] } },
  logLevel: "error",
  esbuild: { jsx: "automatic" },
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  build: { write: false, rollupOptions: { input: entry, output: { format: "iife" } } }
});
const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.on("pageerror", error => { throw error; });
  await page.setContent('<div id="root"></div><div id="quick-root"></div>');
  // Include production utilities so the decorative blur cannot capture clicks.
  await page.addScriptTag({ content: output.find(item => item.isEntry).code });
  assert.equal(await page.locator("[data-slot=progressive-blur]").evaluate(el => getComputedStyle(el).pointerEvents), "none");
  const field = page.locator("#root textarea");
  const shape = () => field.evaluate(el => {
    const style = getComputedStyle(el.form);
    return [style.padding, style.borderRadius, el.closest("[data-chat-composer-toolbar]") !== null];
  });
  const mainShape = await shape();
  await field.fill("main draft");
  const bar = page.locator("#root [data-concierge-quick-bar]");
  assert.equal(await bar.count(), 1, "show main chat quick bar");
  assert.equal(await bar.locator("a").getAttribute("href"), "#/library");
  assert.equal(await bar.locator("[data-model-picker]").count(), 1);
  await bar.locator("[data-model-picker]").click();
  assert.equal(await page.locator("[data-model-options] button:disabled").count(), 2);
  await page.keyboard.press("Escape");
  assert.equal(await page.locator("#root [data-voice-unavailable]").isDisabled(), true);
  assert.equal(await field.inputValue(), "main draft");
  const tasks = bar.locator("[data-quick-tasks]");
  assert.equal(await tasks.getAttribute("aria-expanded"), "false");
  assert.equal(await tasks.locator("[data-quick-tasks-dot]").count(), 0, "no dot without waiting tasks");
  await tasks.click();
  await page.locator(".task-list button").first().click();
  assert.equal(await page.evaluate(() => window.selected), "task");
  assert.equal(await tasks.getAttribute("aria-expanded"), "false");
  assert.equal(await field.inputValue(), "main draft");
  await page.locator(".task-list").waitFor({state: "detached"});
  // Radix restores focus asynchronously after the closing animation.
  await page.waitForFunction(() => document.activeElement?.hasAttribute("data-quick-tasks"));
  await field.focus();

  // Same-name attachments remain separately identifiable and actionable.
  const cards = page.locator("#root form[data-chat-composer-box] .pending-files > li");
  assert.equal(await cards.count(), 2);
  for (const card of await cards.all()) {
    assert.ok(await card.isVisible());
    assert.equal(await card.getByRole("button").count(),2);
    assert.ok(await card.getByRole("button").last().isEnabled());
  }
  assert.equal(await page.locator("#root").getByText("资料.md", { exact: true }).count(), 2);
  assert.match(await page.locator("#root .pending-files").innerText(), /files\.accepted\s+files\.parse\.pending/);
  const checkLabels = await cards.evaluateAll(rows => rows.map(r => r.querySelector("button")?.getAttribute("aria-label")));
  const cancelLabels = await cards.evaluateAll(rows => rows.map(r => r.querySelectorAll("button")[1]?.getAttribute("aria-label")));
  assert.notEqual(checkLabels[0], checkLabels[1], "same-name check buttons must be distinguishable");
  assert.notEqual(cancelLabels[0], cancelLabels[1], "same-name cancel buttons must be distinguishable");
  assert.equal(await cards.first().getAttribute("data-upload-state"), "accepted");
  assert.equal(await cards.first().getAttribute("data-parse-state"), "pending");

  assert.equal(await page.locator("[data-attach] svg.lucide-paperclip").count(), 1);
  await page.locator("[data-attach]").click();
  assert.equal(await field.evaluate(el => document.activeElement === el), true);
  const actions = cards.last().locator("button");
  await actions.first().click();
  await actions.last().click();
  assert.deepEqual(await page.evaluate(() => window.events.slice(1)), [
    ["pick", null, "picker"], ["check", "u1"], ["cancel", "u1"],
  ]);

  // R9: DropOverlay + useFileDropArea (child nesting no flicker, z-index above FORM, text drag ignored, disabled refused).
  const dropResult = await page.evaluate(async () => {
    // Let React commit each drag update before sampling the DOM.
    const paint = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const area = document.querySelector("#root .compose-area");
    const textarea = document.querySelector("#root textarea");
    const fileDrag = (type) => {
      const dt = new DataTransfer();
      dt.items.add(new File(["x"], "drop.md", { type: "text/markdown" }));
      return new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: dt });
    };
    const textDrag = (type) => {
      const dt = new DataTransfer();
      dt.setData("text/plain", "hello");
      return new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: dt });
    };
    area.dispatchEvent(textDrag("dragenter"));
    area.dispatchEvent(textDrag("dragover"));
    await paint();
    const onTextDrag = !!document.querySelector("[data-drop-overlay]");
    area.dispatchEvent(textDrag("dragleave"));
    area.dispatchEvent(fileDrag("dragenter"));
    textarea.dispatchEvent(fileDrag("dragenter"));
    area.dispatchEvent(fileDrag("dragleave"));
    await paint();
    const overlay = document.querySelector("[data-drop-overlay]");
    const form = document.querySelector("#root form[data-chat-composer-box]");
    const overlayVisibleAfterChildCross = !!overlay;
    const overlayStyle = overlay && getComputedStyle(overlay);
    const overlayZ = overlayStyle ? Number(overlayStyle.zIndex) : 0;
    const backdropFilter = overlayStyle?.backdropFilter;
    const formZ = Number(getComputedStyle(form).zIndex);
    const dropTarget = window.files.dropTarget;
    textarea.dispatchEvent(fileDrag("drop"));
    await paint();
    const overlayAfterDrop = !!document.querySelector("[data-drop-overlay]");
    return { onTextDrag, overlayVisibleAfterChildCross, overlayZ, backdropFilter, formZ, dropTarget, overlayAfterDrop };
  });
  console.log("Drop overlay result:", dropResult);
  assert.equal(dropResult.onTextDrag, false, "non-file drag must not show drop overlay");
  assert.equal(dropResult.overlayVisibleAfterChildCross, true, "crossing into child must not dismiss drop overlay");
  assert.ok(dropResult.overlayZ > dropResult.formZ, `drop overlay z-index (${dropResult.overlayZ}) must exceed form (${dropResult.formZ})`);
  assert.equal(dropResult.overlayZ, 30, "match Rome Chat drop overlay stacking order");
  assert.equal(dropResult.backdropFilter, "none", "keep the composer clear behind the drop overlay");
  assert.equal(dropResult.dropTarget, null);
  assert.equal(dropResult.overlayAfterDrop, false, "drop must dismiss overlay");

  // R6: Transport failure (unknown) visual status bar, no replay, draft retained, original-key lookup only.
  await page.evaluate(() => window.setAttempt(null, {
    inputId: "in-1",
    intent: { kind: "message", taskId: null, expectedRevision: null, text: "main draft", uploadIds: ["u0", "u1"], waitId: null },
    status: "unknown",
    error: "UNCONFIRMED",
  }));
  const unknownStatus = page.locator("#root [data-submission-status='unknown']");
  await unknownStatus.waitFor();
  assert.deepEqual(await cards.evaluateAll(items => items.map(el => el.dataset.uploadId)), ["u0", "u1"]);
  assert.ok(await unknownStatus.getByRole("button",{name:"lookup"}).isEnabled());
  assert.equal(await field.inputValue(), "main draft", "transport failure must retain draft");
  assert.equal(await field.evaluate(el => el.readOnly), true);
  assert.equal(await page.locator("#root [data-attach]").isDisabled(), true);
  assert.equal(await page.locator("#root button[type=submit]").isDisabled(), true);
  const eventsBeforeUnknownEnter = await page.evaluate(() => window.events.length);
  await field.press("Enter");
  assert.equal(await page.evaluate(() => window.events.length), eventsBeforeUnknownEnter, "unknown state must never replay submit");
  // Drop while busy must be refused.
  const dropWhileBusy = await page.evaluate(() => {
    const area = document.querySelector("#root .compose-area");
    const dt = new DataTransfer();
    dt.items.add(new File(["x"], "drop.md", { type: "text/markdown" }));
    area.dispatchEvent(new DragEvent("dragenter", { bubbles: true, cancelable: true, dataTransfer: dt }));
    return { overlay: !!document.querySelector("[data-drop-overlay]"), target: window.files.dropTarget };
  });
  assert.equal(dropWhileBusy.overlay, false, "drop overlay must stay hidden while busy");
  assert.equal(dropWhileBusy.target, undefined);
  await unknownStatus.getByRole("button", { name: "lookup" }).click();
  assert.deepEqual(await page.evaluate(() => window.events.at(-1)), ["lookup", null]);

  // Rejected (notAccepted) retains draft and allows editing.
  await page.evaluate(() => window.setAttempt(null, {
    inputId: "in-1",
    intent: { kind: "message", taskId: null, expectedRevision: null, text: "main draft", uploadIds: ["u0", "u1"], waitId: null },
    status: "notAccepted",
    error: "STALE_REVISION",
  }));
  await page.locator("#root [data-submission-status='notAccepted']").waitFor();
  assert.deepEqual(await cards.evaluateAll(items => items.map(el => el.dataset.uploadId)), ["u0", "u1"]);
  assert.equal(await field.inputValue(), "main draft");
  assert.equal(await field.evaluate(el => el.readOnly), false);
  await page.evaluate(() => window.setAttempt(null, undefined));

  // R7: Denied text keeps the draft and allows local attachment management.
  await page.evaluate(() => window.setTextState("denied"));
  assert.equal(await page.locator("#root form[data-chat-composer-box]").getAttribute("data-composer-disabled"), "true");
  assert.equal(await field.isDisabled(), true);
  assert.equal(await field.inputValue(), "main draft");
  const localPicker = page.locator("#root [data-attach]");
  assert.equal(await localPicker.isEnabled(), true);
  const beforeLocal = await page.evaluate(() => window.events.length);
  await localPicker.click();
  await actions.first().click();
  await actions.last().click();
  await page.locator("#root .compose-area").evaluate(area => {
    const dt = new DataTransfer();
    dt.items.add(new File(["x"], "local.md"));
    area.dispatchEvent(new DragEvent("dragenter", { bubbles: true, cancelable: true, dataTransfer: dt }));
  });
  await page.locator("[data-drop-overlay]").waitFor();
  assert.equal(await page.evaluate(() => window.files.dropTarget), null);
  await page.locator("#root .compose-area").evaluate(area => {
    const dt = new DataTransfer();
    dt.items.add(new File(["x"], "local.md"));
    area.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: dt }));
  });
  await page.locator("[data-drop-overlay]").waitFor({state:"detached"});
  assert.deepEqual(await page.evaluate(i => window.events.slice(i), beforeLocal), [
    ["pick", null, "picker"], ["check", "u1"], ["cancel", "u1"],
  ]);
  assert.equal(await page.locator("#root button[type=submit]").isDisabled(), true);
  await page.evaluate(() => window.setTextState("available"));

  await page.evaluate(() => window.setUploads([
    { name: "资料.md", uploadId: "u0", state: "receiving", parseState: "pending" },
  ]));
  const receiving = page.locator('#root [data-upload-state="receiving"]');
  await receiving.waitFor();
  const ring = receiving.getByRole("progressbar");
  assert.equal(await ring.count(), 1, "receiving shows indeterminate progress");
  assert.equal(await receiving.getByRole("button").first().locator("svg").count(), 0, "no file icon behind progress");
  assert.equal(await ring.getAttribute("aria-valuenow"), null);
  assert.ok((await ring.getAttribute("aria-label")).includes("资料.md"));
  assert.equal(await receiving.getByRole("button").count(), 2, "keep check and cancel");

  // Non-ready upload blocks sending without disabling draft editing.
  await page.evaluate(() => window.setUploads([
    { name: "资料.md", uploadId: "u0", state: "accepted", parseState: "parsed" },
    { name: "资料.md", uploadId: "u1", state: "failed", parseState: "failed" },
  ]));
  assert.equal(await page.locator("#root .pending-files > li").last().getAttribute("data-upload-state"), "failed");
  assert.equal(await page.locator("#root button[type=submit]").isDisabled(), true);
  assert.equal(await field.isDisabled(), false);
  await page.evaluate(() => window.setUploads([
    { name: "资料.md", uploadId: "u0", state: "accepted", parseState: "pending" },
    { name: "资料.md", uploadId: "u1", state: "accepted", parseState: "pending" },
  ]));

  // R8: Per-target draft isolation across main, task, task-b (including reused instance without key change).
  await page.evaluate(() => window.show("task", true));
  await page.locator("#root [data-chat-composer-toolbar]").waitFor({ state: "attached" });
  assert.equal(await field.inputValue(), "", "reused composer must load empty task draft instead of leaking main draft");
  assert.equal(await page.locator("#root [data-attach], #root .pending-files").count(), 0);
  assert.equal(await bar.count(), 0);
  assert.deepEqual(await shape(), mainShape);
  const beforePicker = await page.evaluate(() => window.events.length);
  await field.fill("see @Sec");
  await page.getByRole("option", { name: /Second/ }).waitFor({timeout: 2000});
  await capture(page,"mention");
  await field.press("Enter");
  assert.equal(await field.inputValue(), "see @Second ");
  await field.fill("/");
  await page.locator("[data-skill-unavailable]").waitFor({timeout: 2000});
  await capture(page,"slash");
  await field.press("Escape");
  await page.locator("[data-skill-unavailable]").waitFor({state: "detached", timeout: 2000});
  assert.equal(await field.inputValue(), "/");
  await field.fill("/a");
  await page.locator("[data-skill-unavailable]").waitFor({timeout: 2000});
  await field.press("Escape");
  await page.locator("[data-skill-unavailable]").waitFor({state: "detached", timeout: 2000});
  assert.equal(await page.evaluate(() => window.events.length), beforePicker);
  await field.fill("task draft");
  await page.evaluate(() => window.show("task-b", true));
  assert.equal(await field.inputValue(), "", "switching between tasks must isolate drafts");
  await field.fill("task-b draft");
  await page.evaluate(() => window.show("task", true));
  assert.equal(await field.inputValue(), "task draft");
  await page.evaluate(() => window.show(null));
  await page.locator("#root [data-attach]").waitFor();
  assert.equal(await field.inputValue(), "main draft");
  const countBeforeSubmit = await page.evaluate(() => window.events.length);
  await field.press("Enter");
  const submit = await page.evaluate(idx => window.events[idx][1], countBeforeSubmit);
  assert.deepEqual(submit.uploadIds, ["u0", "u1"]);
  assert.equal(submit.taskId, null);
  assert.equal(submit.text, "main draft");
  await page.evaluate(() => window.show("task"));
  await page.locator("#root [data-chat-composer-toolbar]").waitFor({ state: "attached" });
  assert.equal(await field.inputValue(), "task draft");
  await page.evaluate(() => window.show("task-b"));
  assert.equal(await field.inputValue(), "task-b draft");

  // Revoked upload capability keeps alert and blocks submission.
  await page.evaluate(() => { window.setRevoked(true); window.show(null); });
  await bar.waitFor();
  assert.equal(await page.locator("#root [data-attach]").count(), 0);
  assert.match(await page.locator("#root form [role=alert]").innerText(), /files.UNAVAILABLE/);
  assert.equal(await page.locator("#root button[type=submit]").isDisabled(), true);
  const countAfterRevoke = await page.evaluate(() => window.events.length);
  await field.press("Enter");
  assert.equal(await page.evaluate(() => window.events.length), countAfterRevoke);

  // R10: ConciergeQuickBar frozen B<->C contract: waiting dot + optional onOpenTask / onOpenTasks.
  await page.evaluate(() => {
    window.setTasks([
      { taskId: "task", title: "Test", received: "2", revision: "2", state: "running" },
      { taskId: "task-b", title: "Waiting task", received: "1", revision: "1", state: "waiting" },
      ...Array.from({ length: 6 }, (_, i) => ({
        taskId: "extra-" + (i + 3), title: "Extra " + (i + 3), received: "1", revision: "2",
        state: ["queued", "paused", "unknown", "failed", "stopped", "finished"][i],
      })),
    ]);
    window.quickEvents = [];
    window.mountQuickBar({
      onOpenTask: id => window.quickEvents.push(["openTask", id]),
      onOpenTasks: () => window.quickEvents.push(["openTasks"]),
    });
  });
  const qbar = page.locator("#quick-root [data-concierge-quick-bar]");
  const qTasks = qbar.locator("[data-quick-tasks]");
  assert.equal(await qTasks.getAttribute("aria-label"), "tasks");
  assert.equal(await qTasks.locator("[data-quick-tasks-dot]").count(), 1, "waiting task must show data-quick-tasks-dot");
  await qTasks.click();
  await page.locator(".task-list button").filter({ hasText: "Waiting task" }).click();
  assert.deepEqual(await page.evaluate(() => window.quickEvents), [["openTask", "task-b"]]);
  await qTasks.click();
  await page.locator("[data-quick-tasks-all]").click();
  assert.deepEqual(await page.evaluate(() => window.quickEvents), [["openTask", "task-b"], ["openTasks"]]);
  assert.equal(await qTasks.getAttribute("aria-expanded"), "false");
  // BP01: PA has no separate panel to recover rows hidden by a six-task limit.
  await field.fill("BP01 draft");
  const expected = [["openTask", "task-b"], ["openTasks"]];
  for (const n of [7, 8]) {
    await qTasks.click();
    await page.getByText("Waiting task", { exact: true }).first().waitFor();
    const row = page.getByRole("button", { name: new RegExp("^Extra " + n + "\\b") });
    assert.equal(await row.count(), 1, "BP01 missing task " + n);
    const list = page.locator("ul.task-list");
    assert.deepEqual(await list.locator("li").evaluateAll(rows => rows.map(row => row.dataset.quickTask)),
      ["running", "waiting", "queued", "paused", "unknown", "failed", "stopped", "finished"]);
    assert.equal(await list.locator(".rome-status-spin").count(), 1);
    assert.equal(await list.locator("svg.lucide-circle-check").count(), 1);
    assert.match(await row.innerText(), /version 2 .*awaitReceipt/);
    await row.click();
    expected.push(["openTask", "extra-" + n]);
    assert.deepEqual(await page.evaluate(() => window.quickEvents), expected);
    assert.equal(await qTasks.getAttribute("aria-expanded"), "false");
    await page.locator(".task-list").waitFor({state: "detached"});
    await page.waitForFunction(() => document.activeElement?.matches("#quick-root [data-quick-tasks]"));
    assert.equal(await field.inputValue(), "BP01 draft");
    assert.equal(await qTasks.locator("[data-quick-tasks-dot]").count(), 1);
  }
  await qTasks.click();
  await page.locator(".task-list").waitFor();
  await page.keyboard.press("Escape");
  await page.locator(".task-list").waitFor({state: "detached"});
  await page.waitForFunction(() => document.activeElement?.matches("#quick-root [data-quick-tasks]"));
  assert.deepEqual(await page.evaluate(() => window.quickEvents), expected);
  for (const [data, note] of [[[], "empty"], [undefined, "unconfirmed"]]) {
    await page.evaluate(value => { window.setTasks(value); window.mountQuickBar(); }, data);
    await qTasks.click();
    await page.locator("[data-quick-layer] [role=status]").waitFor();
    assert.equal(await page.locator("[data-quick-layer] [role=status]").innerText(), note);
    await page.keyboard.press("Escape");
    await page.locator("[data-quick-layer]").waitFor({state: "detached"});
  }
  await page.evaluate(() => window.unmountQuickBar());

  console.log("V04 attachment controls, transport failure, drop area, drafts and quick-bar passed");
} finally { await browser.close(); }
