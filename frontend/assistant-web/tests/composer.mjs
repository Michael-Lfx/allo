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
    await field.fill("测试");
    await field.dispatchEvent("keydown", { key: "Enter", isComposing: true });
    await field.dispatchEvent("keydown", { key: "Enter", keyCode: 229 });
    await field.dispatchEvent("keydown", { key: "Enter", repeat: true });
    assert.deepEqual(await sent(), []);
    await field.press(hasTouch ? "Enter" : "Shift+Enter");
    assert.deepEqual(await sent(), [], "newline must not submit");
    assert.equal(await field.inputValue(), "测试\n");
    if (hasTouch) await page.locator("button").click();
    else await field.press("Enter");
    assert.deepEqual(await sent(), ["测试\n"]);
    await field.fill("line\n".repeat(40));
    assert.equal(await field.evaluate(el => el.style.height), "240px");
    assert.equal(await field.evaluate(el => el.style.overflowY), "auto");
    await field.fill(" ");
    assert.equal(await field.evaluate(el => el.style.overflowY), "hidden");
    assert.equal(await page.locator("button[type=submit]").count(), 0, "empty draft hides Send");
    await field.press("Enter");
    assert.deepEqual(await sent(), ["测试\n"]);
    await page.close();
    console.log("Composer passed", { hasTouch });
  }
} finally {
  await browser.close();
}
