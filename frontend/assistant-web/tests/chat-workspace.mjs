import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { createServer } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const server = await createServer({
  root: "frontend/assistant-web",
  server: { host: "127.0.0.1", port: 32889, strictPort: true, hmr: false },
});
await server.listen();
const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS });
try {
  const origin = new URL(server.resolvedUrls.local[0]).origin;
  for (const hasTouch of [false, true]) {
    const page = await browser.newPage({
      hasTouch, locale: "en", viewport: { width: hasTouch ? 360 : 1280, height: 800 },
    });
    page.setDefaultTimeout(15000);
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.route("**/*", route => {
      const url = new URL(route.request().url());
      if (url.origin === origin) return route.continue();
      errors.push(url.origin);
      return route.abort();
    });
    // Exercise feedback without touching the operating system clipboard.
    await page.addInitScript(() => {
      window.copies = [];
      Object.defineProperty(navigator, "clipboard", { value: {
        writeText: async text => { window.copies.push(text); },
      }});
    });
    await page.goto(origin + "/tests/preview.html");
    await page.fill("#email", "example@example.invalid");
    await page.click("button[type=submit]");
    await page.fill("#otp", "000000");
    await page.click("button[type=submit]");
    await page.getByRole("heading", { name: "What should we get done?" }).waitFor();
    const form = page.locator(".chat-page .composer");
    await form.locator("textarea").fill("[markdown]");
    await form.locator("button[type=submit]").click();
    const reply = page.locator('.chat-page [data-origin="main"]');
    await reply.locator('[data-streamdown="strong"]').filter({ hasText: "Local" }).waitFor();
    assert.equal(await reply.locator("img,iframe,script,a").count(), 0);
    const bubble = reply.locator("[data-chat-bubble]");
    if (hasTouch) await bubble.tap();
    else await bubble.hover();
    await reply.getByRole("button", { name: "Copy message" }).click();
    await reply.getByRole("button", { name: "Copied" }).waitFor();
    const copies = await page.evaluate(() => window.copies);
    assert.equal(copies.length, 1);
    assert.ok(copies[0].startsWith("**Local**"));
    assert.ok(copies[0].includes("const n = 3;"));
    assert.deepEqual(errors, []);
    console.log("V03/V04 empty chat, inert Markdown and copy passed", {hasTouch});
    await page.close();
  }
} finally {
  await browser.close();
  await server.close();
}
