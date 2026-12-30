import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { createServer } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const server = await createServer({
  root: "frontend/assistant-web",
  server: { host: "127.0.0.1", port: 32898, strictPort: true, hmr: false },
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
    // Use isolated preview data only.
    await page.goto(origin + "/tests/preview.html");
    await page.fill("#email", "example@example.invalid");
    await page.click("button[type=submit]");
    await page.fill("#otp", "000000");
    await page.click("button[type=submit]");
    await page.getByRole("heading", { name: "What should we get done?" }).waitFor();

    const header = page.locator("[data-concierge-header]");
    assert.equal(await header.count(),1);
    if (hasTouch) {
      const menuLayer = await page.locator("[data-mobile-header]").evaluate(el => Number(getComputedStyle(el).zIndex));
      assert.ok(menuLayer > await header.evaluate(el => Number(getComputedStyle(el).zIndex)));
    }
    const viewport = page.viewportSize();
    const chat = await page.locator(".chat-panel").boundingBox();
    assert.equal(chat.x + chat.width, viewport.width);
    assert.equal(chat.y,0);
    const box = page.locator("[data-chat-composer-box]");
    const before = await box.boundingBox();
    assert.equal(before.width, chat.width - (hasTouch ? 24 : 48));
    await box.locator("textarea").fill("Draft");
    // The phone hides the quick bar while typing, then restores it on blur.
    if (hasTouch) assert.equal(await page.locator("[data-concierge-quick-bar]").isVisible(),false);
    await box.locator("textarea").blur();
    assert.deepEqual(await box.boundingBox(), before);
    assert.deepEqual(errors, []);
    await page.close();
  }
} finally {
  await browser.close();
  await server.close();
}
