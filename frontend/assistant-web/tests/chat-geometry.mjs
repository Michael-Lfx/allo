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
    assert.ok(chat.x >= 0 && chat.y >= 0 && chat.x + chat.width <= viewport.width);
    const box = page.locator("[data-chat-composer-box]");
    const before = await box.boundingBox();
    assert.ok(before.width > 0 && before.width <= chat.width);
    const draftInset = await page.locator("[data-chat-floor]").evaluate(floor => {
      const greeting = floor.parentElement.firstElementChild;
      return [greeting, floor].map(el => getComputedStyle(el).paddingLeft);
    });
    assert.deepEqual(draftInset, chat.width >= 512 ? ["24px", "24px"] : ["12px", "12px"]);
    await box.locator("textarea").fill("Draft");
    // The phone hides the quick bar while typing, then restores it on blur.
    if (hasTouch) assert.equal(await page.locator("[data-concierge-quick-bar]").isVisible(),false);
    await box.locator("textarea").blur();
    assert.ok(await box.locator("textarea").isEditable());

    // Long/short message width rhythm, consecutive same-sender grouping, rich bubble padding & zero overflow.
    const submit = async text => {
      await box.locator("textarea").fill(text);
      await box.locator("button[type=submit]").click();
    };
    const longToken = "https://example.invalid/" + "a".repeat(120);
    await submit("Short");
    await page.locator('.chat-page [data-origin="user"]').first().waitFor();
    await submit(longToken);
    await page.locator('.chat-page [data-origin="user"]').nth(1).waitFor();
    await submit("[markdown]");
    const richReply = page.locator('.chat-page [data-origin="main"]').last();
    await richReply.locator('[data-chat-code-block="code"]').waitFor();

    // Consecutive user messages share one group while main reply starts a separate group.
    assert.equal(await page.locator('.chat-page [data-concierge-group="user"]').count(), 1);
    assert.equal(await page.locator('.chat-page [data-concierge-group="main"]').count(), 1);

    // Scroller owns concierge-header-clear so messages scroll cleanly under the floating header.
    const scrollerMetrics = await page.locator(".chat-page [data-chat-scroller]").evaluate(el => {
      const style = getComputedStyle(el);
      return {
        paddingTop: parseFloat(style.paddingTop),
        scrollPaddingTop: parseFloat(style.scrollPaddingTop),
        overflows: el.scrollWidth > el.clientWidth + 1,
      };
    });
    const headerBox = await header.boundingBox();
    assert.ok(scrollerMetrics.paddingTop >= headerBox.height, `scroller paddingTop (${scrollerMetrics.paddingTop}) clears header`);
    assert.ok(scrollerMetrics.scrollPaddingTop >= headerBox.height, `scroller scrollPaddingTop (${scrollerMetrics.scrollPaddingTop}) clears header`);
    assert.equal(scrollerMetrics.overflows, false, "scroller must not overflow horizontally");

    // Long unbroken text stays inside the transcript.
    const transcriptBox = await page.locator(".chat-page [data-concierge-transcript]").boundingBox();
    const shortBox = await page.locator('.chat-page [data-origin="user"]').nth(0).locator("[data-chat-bubble]").boundingBox();
    const longBox = await page.locator('.chat-page [data-origin="user"]').nth(1).locator("[data-chat-bubble]").boundingBox();
    assert.ok(shortBox.width < longBox.width, `short (${shortBox.width}) < long (${longBox.width})`);
    assert.ok(longBox.width <= transcriptBox.width,
      `long bubble (${longBox.width}) fits the transcript`);

    // Rich structured bubble takes roomier padding than a plain short reply.
    const shortPad = await page.locator('.chat-page [data-origin="user"]').nth(0).locator("[data-chat-bubble]")
      .evaluate(el => parseFloat(getComputedStyle(el).paddingLeft));
    const richPad = await richReply.locator("[data-chat-bubble]")
      .evaluate(el => parseFloat(getComputedStyle(el).paddingLeft));
    assert.ok(richPad > shortPad, `rich bubble padding (${richPad}) > plain bubble (${shortPad})`);

    // Zero horizontal overflow across chat panel and every bubble.
    const overflows = await page.evaluate(() => [
      ...document.querySelectorAll(".chat-panel, [data-chat-scroller], [data-chat-bubble]"),
    ].filter(el => el.scrollWidth > el.clientWidth + 1).map(el => [el.className, el.scrollWidth, el.clientWidth]));
    assert.deepEqual(overflows, [], "no horizontal overflow in chat geometry");

    assert.deepEqual(errors, []);
    console.log("V03 chat geometry & rhythm passed", { hasTouch });
    await page.close();
  }
} finally {
  await browser.close();
  await server.close();
}
