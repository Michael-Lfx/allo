import {startCoverage,saveCoverage} from "./capture.mjs";
import {capture} from "./capture.mjs";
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
    await startCoverage(page);
    await page.goto(origin + "/tests/preview.html");
    await page.fill("#email", "example@example.invalid");
    await page.click("button[type=submit]");
    await page.fill("#otp", "000000");
    await page.click("button[type=submit]");
    await page.getByRole("heading", { name: "What should we get done?" }).waitFor();
    const form = page.locator(".chat-page .composer");
    const menu = page.locator(".chat-page [data-chat-header-actions] button");
    await menu.click({timeout: 3500});
    await page.locator('[data-chat-header-menu-item="settings"]').click({timeout: 3500});
    const settings = page.getByRole("dialog", {name: "Settings"});
    await settings.getByText("Working folders").waitFor({timeout:3500});
    await capture(page,"working-folders");
    assert.ok(await settings.evaluate(el=>parseFloat(getComputedStyle(el).paddingLeft)>=12),"dialog content needs inset");
    for (const name of ["Model", "Reasoning effort", "Add folder"]) {
      assert.ok(await settings.getByRole("button",{name,exact:true}).isDisabled());
    }
    await page.keyboard.press("Escape");
    await settings.waitFor({state:"detached", timeout:3500});
    await form.locator("textarea").fill("[markdown]");
    await form.locator("button[type=submit]").click();
    const reply = page.locator('.chat-page [data-origin="main"]');
    await reply.locator('[data-streamdown="strong"]').filter({ hasText: "Local" }).waitFor();
    assert.equal(await reply.locator("img,iframe,script,a").count(), 0);
    assert.equal(await page.locator(".chat-page .output-files:empty:visible").count(),0);
    const links = reply.locator("[data-copy-url]");
    const diagram = reply.locator('[data-chat-code-block="mermaid"] svg text');
    await diagram.first().waitFor();
    await capture(page,"markdown");
    assert.deepEqual([await links.count(), await diagram.count() > 0], [2, true]);
    for (const [i, url] of ["https://example.invalid/a?x=1&b=2#c", "https://example.invalid/b"].entries()) {
      assert.equal((await reply.innerText()).split(url).length, 2);
      await links.nth(i).click();
      assert.deepEqual(await page.evaluate(() => window.copies.splice(0)), [url]);
    }
    const bubble = reply.locator("[data-chat-bubble]");
    const fence = reply.locator('[data-chat-code-block="code"]');
    // Local Shiki worker highlights fenced JS tokens without any external request.
    await fence.locator('pre code span[style*="--sdm-c"]').first().waitFor({ timeout: 10000 });
    const header = fence.getByRole("button", { name: "js", exact: true });
    if (hasTouch) {
      await header.tap();
      assert.equal(await header.getAttribute("aria-expanded"), "false");
      assert.equal(await reply.getByRole("button", { name: "Copy message" }).count(), 0,
        "tapping code block toggle on touch must not open message details");
      await header.tap();
      assert.equal(await header.getAttribute("aria-expanded"), "true");
    } else {
      await header.click();
      assert.equal(await header.getAttribute("aria-expanded"), "false");
      assert.equal(await fence.locator("code").count(), 0);
      await header.press("Enter");
      assert.equal(await header.getAttribute("aria-expanded"), "true");
    }
    await fence.locator("[data-copy-code]").click();
    await fence.getByRole("button", { name: "Copied" }).waitFor();
    assert.deepEqual(await page.evaluate(() => window.copies.splice(0)), ["const n = 3;"]);
    // Message copy remains isolated from code copy feedback.
    if (hasTouch) await bubble.locator('[data-streamdown="strong"]').tap();
    else await bubble.hover();
    assert.equal(await reply.locator('[data-bubble-toolbar] button[aria-label="Copied"]').count(), 0);
    await reply.getByRole("button", { name: "Copy message" }).click();
    await reply.getByRole("button", { name: "Copied" }).last().waitFor();
    const copies = await page.evaluate(() => window.copies.splice(0));
    assert.equal(copies.length, 1);
    assert.ok(copies[0].startsWith("**Local**"));
    assert.ok(copies[0].includes("const n = 3;"));
    if (hasTouch) {
      // Second tap on bubble closes the touch details row.
      await bubble.locator('[data-streamdown="strong"]').tap();
      assert.equal(await reply.locator("button[aria-label='Copy message'], button[aria-label='Copied']:not([data-copy-code])").count(), 0);
    }

    if (hasTouch) await bubble.locator('[data-streamdown="strong"]').tap();
    else await bubble.hover();
    await reply.getByRole("button", { name: "Pin to top" }).click({ timeout: 3000 });
    const pins = page.locator("[data-chat-pinned-tab]");
    await pins.locator("button[aria-expanded=false]").click();
    await pins.getByRole("button", { name: "Go to message" }).click();
    await pins.getByRole("button", { name: "Unpin" }).click();
    assert.equal(await pins.count(), 0);
    if (!hasTouch) await bubble.hover();
    await reply.getByRole("button", { name: "Reply", exact: true }).click({timeout: 2000});
    await form.locator("[data-reply-bar]").waitFor();
    await form.locator("textarea").fill("draft preserved");
    assert.equal(await form.locator("button[type=submit]").isDisabled(), true);
    await form.getByRole("button", { name: "Cancel reply" }).click();
    await form.locator("[data-reply-bar]").waitFor({state: "detached", timeout: 2000});
    assert.equal(await form.locator("textarea").inputValue(), "draft preserved");
    assert.equal(await form.locator("button[type=submit]").isEnabled(), true);

    await reply.locator("[data-reply-quote]").click({timeout: 2000});
    assert.equal(await page.evaluate(() => document.activeElement.dataset.origin), "user");
    await bubble.locator('[data-streamdown="strong"]').evaluate(node => {
      const range = document.createRange();
      range.selectNodeContents(node);
      const selection = getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
    });
    await page.getByRole("button", { name: "Ask Flowy" }).click({timeout: 3000});
    const ask = page.locator("[data-ask-rome]");
    await ask.getByText("Local", {exact: true}).waitFor({timeout: 3000});
    await ask.getByRole("textbox").fill("Explain this");
    await ask.getByRole("button", {name: "Add", exact: true}).click();
    assert.match(await form.locator("[data-comment-chip]").innerText(), /Explain this/);
    assert.equal(await form.locator("button[type=submit]").isDisabled(), true);
    await form.getByRole("button", {name: "Remove comment"}).click();
    await form.locator("[data-comment-chip]").waitFor({state: "detached"});
    assert.equal(await form.locator("textarea").inputValue(), "draft preserved");

    if (!hasTouch) await page.setViewportSize({width: 1000, height: 800});
    await reply.locator("[data-trace-trigger]").click({timeout: 2000});
    const trace = page.getByRole("dialog", { name: "Execution trace" });
    await trace.locator("[data-trace-unavailable]").waitFor({timeout: 2000});
    await trace.evaluate(el => Promise.all(el.getAnimations().map(animation => animation.finished)));
    const drawer = await trace.boundingBox();
    const panel = await page.locator(".chat-panel").boundingBox();
    assert.ok(drawer && panel && drawer.width >= 280 && drawer.height >= 360);
    assert.ok(drawer.x >= panel.x - 1 && drawer.x + drawer.width <= panel.x + panel.width + 1,
      JSON.stringify({drawer, panel}));
    await page.keyboard.press("Escape");
    await trace.waitFor({state: "hidden"});
    if (!hasTouch) await page.setViewportSize({width: 1280, height: 800});

    // Security redline: user Markdown/HTML is rendered verbatim, never executed, and copied isolated.
    const unsafeUserText = '<script>window.__xss=1</script><img src="https://example.invalid/x" onerror="window.__xss=2">\n**verbatim**';
    await form.locator("textarea").fill(unsafeUserText);
    await form.locator("button[type=submit]").click();
    const userMsg = page.locator('.chat-page [data-origin="user"]').last();
    await userMsg.getByText("**verbatim**", { exact: false }).waitFor();
    assert.equal(await page.evaluate(() => window.__xss), undefined);
    assert.equal(await page.locator(".chat-page [data-concierge-transcript] script, .chat-page [data-concierge-transcript] iframe, .chat-page [data-concierge-transcript] img, .chat-page [data-concierge-transcript] a").count(), 0);
    const userBubble = userMsg.locator("[data-chat-bubble]");
    assert.equal(await userBubble.innerText(), unsafeUserText);
    if (hasTouch) await userBubble.tap();
    else await userBubble.hover();
    await userMsg.getByRole("button", { name: "Copy message" }).click();
    await userMsg.getByRole("button", { name: "Copied" }).waitFor();
    assert.deepEqual(await page.evaluate(() => window.copies.splice(0)), [unsafeUserText]);
    await page.evaluate(() => import("/tests/markdown-states.tsx"));
    for (const state of ["stream", "complete", "reopened", "file"]) {
      const view = page.locator('[data-view="' + state + '"]');
      await view.scrollIntoViewIfNeeded();
      await view.locator("svg text").first().waitFor();
      assert.equal(await view.locator("a,img,iframe,script,foreignObject,image").count(), 0);
      assert.equal(await view.locator("[data-copy-url]").count(), 2);
      await view.locator("[data-copy-url]").first().click();
      assert.deepEqual(await page.evaluate(() => window.copies.splice(0)), ["https://example.invalid/a?x=1&b=2#c"]);
    }
    const reader = page.locator('[data-view="file"]');
    await reader.locator("[data-toggle-source]").click({timeout: 2000});
    await reader.locator("pre code").first().waitFor();
    assert.equal(await reader.locator("a, img, iframe, svg text").count(), 0);
    await reader.locator("[data-copy-source]").click();
    const [source] = await page.evaluate(() => window.copies.splice(0));
    assert.ok(source.startsWith("**Local**"));
    assert.ok(source.includes("graph LR"));
    await reader.locator("[data-toggle-source]").click();
    await reader.locator("svg text").first().waitFor();
    assert.deepEqual(errors, []);
    console.log("V03/V04 empty chat, Shiki highlight, inert Markdown and copy isolation passed", {hasTouch});
    await saveCoverage(page,"chat-workspace");
    await page.close();
  }
} finally {
  await browser.close();
  await server.close();
}
