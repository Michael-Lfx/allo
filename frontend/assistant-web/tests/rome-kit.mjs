import { preview } from "vite";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import assert from "node:assert/strict";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const server = await preview({
  configFile: false, root: resolve("frontend/assistant-web"),
  preview: { host: "127.0.0.1", port: 1425, strictPort: true },
});
const url = server.resolvedUrls.local[0];
let browser;
try {
  browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS, headless: true });
  const page = await browser.newPage({ colorScheme: "light", locale: "en-US" });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => {
    if (route.request().url().startsWith(url)) return route.continue();
    errors.push(route.request().url());
    return route.abort();
  });
  await page.goto(url);
  const locked=page.locator("#locked-email");
  await locked.waitFor();
  assert.equal(await locked.isDisabled(),true);
  assert.equal(await page.locator("form button[type=submit]").isDisabled(),true);
  assert.ok(await locked.isVisible());
  const fonts = await page.evaluate(async () => {
    const faces = [...document.fonts].filter(f => /Funnel Sans|Petrona|IBM Plex Mono/.test(f.family));
    await Promise.all(faces.map(f => f.load()));
    return faces.filter(f => f.status === "loaded").length;
  });
  assert.equal(fonts, 14);
  const trigger = page.locator('section [data-slot="button"][data-variant="outline"]');
  const palette = page.getByRole("button", {name:"Switch theme"});
  const mode = page.getByRole("button", {name:"Toggle dark mode"});
  const colors = new Set();
  for (const [name, dark] of [["ember",false],["ember",true],["slate",true],["slate",false]]) {
    if (await palette.textContent() !== (name === "ember" ? "Ember" : "Slate")) await palette.click();
    if (await mode.getAttribute("aria-pressed") !== String(dark)) await mode.click();
    await page.reload();
    await trigger.waitFor();
    assert.equal(await mode.locator("svg").count(), 1);
    const result = await trigger.evaluate(el => {
      const root = document.documentElement;
      const s = getComputedStyle(el);
      return [root.dataset.theme,root.classList.contains("dark"),s.height,s.fontSize,s.borderRadius,s.fontFamily,s.color];
    });
    console.log(name, dark ? "dark" : "light", ...result.slice(2,5), result[6]);
    assert.deepEqual(result.slice(0,2), [name,dark]);
    assert.ok(await trigger.isEnabled());
    assert.match(result[5], /Funnel Sans/);
    colors.add(result[6]);
    await trigger.hover();
    await page.waitForFunction(() => {
      const button = document.querySelector('section [data-slot="button"]');
      return button?.matches(":hover") && !button.getAnimations().length;
    });
    await trigger.focus();
    await page.keyboard.press("Enter");
    const close = page.locator('[role="dialog"] [data-slot="button"]');
    await close.waitFor();
    assert.equal(await close.evaluate(el => getComputedStyle(el).backgroundColor === "rgba(0, 0, 0, 0)"), false);
    await page.keyboard.press("Escape");
    await close.waitFor({state:"detached"});
    await page.locator('section [data-slot="button"]:focus').waitFor();
  }
  assert.equal(colors.size,4);
  await page.setViewportSize({width:360,height:800});
  const main = page.locator("main");
  assert.equal(await main.evaluate(el => getComputedStyle(el).minHeight), "720px");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  assert.deepEqual(errors,[]);
  console.log("Rome kit verified in four modes, 14 local fonts, zero external requests");
} finally {
  await browser?.close();
  await server.close();
}
