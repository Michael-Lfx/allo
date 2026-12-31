import { build } from "vite";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import assert from "node:assert/strict";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const entry = resolve("frontend/assistant-web/tests/composer-entry.tsx").replaceAll("\\", "/");
const { output } = await build({
  configFile: false,
  logLevel: "error",
  esbuild: { jsx: "automatic" },
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  build: { write: false, rollupOptions: { input: entry, output: { format: "iife" } } }
});
const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS });
try {
  for (const hasTouch of [true, false]) {
    const page = await browser.newPage({ hasTouch });
    await page.setContent('<div id="root"></div>');
    await page.addScriptTag({ content: output.find(item => item.isEntry).code });
    const field = page.locator("textarea");
    const sent = () => page.evaluate(() => window.sent);
    await field.dispatchEvent("compositionstart");
    await field.evaluate(el => {
      const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set;
      set.call(el, "ce");
      el.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
    });
    assert.equal(await field.inputValue(), "ce");
    assert.equal(await page.locator("button[type=submit]").count(), 0, "IME candidate stays local");
    await field.fill("测试");
    await field.dispatchEvent("compositionend");
    await page.locator("button[type=submit]").waitFor();
    await field.dispatchEvent("keydown", { key: "Enter", isComposing: true });
    await field.dispatchEvent("keydown", { key: "Enter", keyCode: 229 });
    await field.dispatchEvent("keydown", { key: "Enter", repeat: true });
    // Real IME lifecycle: compositionstart guards Enter even without isComposing/keyCode.
    await field.dispatchEvent("compositionstart");
    await field.dispatchEvent("keydown", { key: "Enter" });
    assert.deepEqual(await sent(), [], "Enter during compositionstart must not submit");
    await field.evaluate(el => el.form.requestSubmit());
    assert.deepEqual(await sent(), [], "form submission must also respect active IME");
    await field.dispatchEvent("compositionend");
    await field.press(hasTouch ? "Enter" : "Shift+Enter");
    assert.deepEqual(await sent(), [], "newline must not submit");
    assert.equal(await field.inputValue(), "测试\n");
    if (hasTouch) await page.locator("button[type=submit]").click();
    else await field.press("Enter");
    assert.deepEqual(await sent(), ["测试\n"]);
    await field.fill("line\n".repeat(40));
    const maxHeight = await field.evaluate(el => parseFloat(el.style.maxHeight));
    assert.ok(maxHeight > 0);
    assert.ok(await field.evaluate(el=>el.scrollHeight > el.clientHeight && getComputedStyle(el).overflowY === "auto"));
    await page.evaluate(() => window.setOverrides({ task: true, trayHeight: 100 }));
    await page.waitForFunction(max => parseFloat(document.querySelector("textarea").style.maxHeight) < max, maxHeight);
    await page.evaluate(() => window.setOverrides({ task: false, trayHeight: 0 }));
    await page.waitForFunction(max => parseFloat(document.querySelector("textarea").style.maxHeight) === max, maxHeight);

    // Clipboard file paste is forwarded only when upload is enabled and not disabled.
    const pasteFiles = () => field.evaluate((el) => {
      const data = new DataTransfer();
      data.items.add(new File(["hello"], "note.txt", { type: "text/plain" }));
      const event = new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data });
      el.dispatchEvent(event);
      return event.defaultPrevented;
    });
    assert.equal(await pasteFiles(), true);
    assert.deepEqual(await page.evaluate(() => window.picks), ["paste"]);
    await page.evaluate(() => window.setOverrides({ allowPick: false }));
    assert.equal(await pasteFiles(), false, "paste must not swallow event when upload is unavailable");
    assert.deepEqual(await page.evaluate(() => window.picks), ["paste"]);
    await page.evaluate(() => window.setOverrides({ allowPick: true, fieldDisabled: true }));
    assert.equal(await page.locator("form[data-chat-composer-box]").getAttribute("data-composer-disabled"), "true");
    assert.equal(await field.isDisabled(), true);
    assert.equal(await page.locator("[data-attach]").isDisabled(), true);
    assert.equal(await page.locator("button[type=submit]").isDisabled(), true);
    await page.evaluate(() => window.setOverrides({ fieldDisabled: false }));

    await field.fill(" ");
    assert.equal(await field.evaluate(el => el.style.overflowY), "hidden");
    assert.equal(await page.locator("button[type=submit]").count(), 0, "empty draft hides Send");
    await field.press("Enter");
    assert.deepEqual(await sent(), ["测试\n"]);
    const beforeResize = await field.inputValue();
    const hint = "提交材料👩‍💻".repeat(8);
    await page.evaluate(placeholder => window.setOverrides({ placeholder }), hint);
    await field.evaluate(el => { el.style.width = "94px"; });
    await page.waitForFunction(() => document.querySelector("textarea").placeholder.endsWith("…"), null, { timeout: 2000 });
    assert.equal(await field.getAttribute("title"), hint);
    await field.evaluate(el => { el.style.width = "1200px"; });
    await page.waitForFunction(text => document.querySelector("textarea").placeholder === text, hint);
    assert.equal(await field.inputValue(), beforeResize);
    await page.close();
    console.log("Composer passed", { hasTouch });
  }
} finally {
  await browser.close();
}
