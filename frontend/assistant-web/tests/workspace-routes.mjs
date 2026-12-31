import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { createServer } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const server = await createServer({
  root: "frontend/assistant-web",
  server: { host: "127.0.0.1", port: 32906, strictPort: true, hmr: false },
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
    await page.goto(origin + "/tests/preview.html");
    await page.fill("#email", "example@example.invalid");
    await page.click("button[type=submit]");
    await page.fill("#otp", "000000");
    await page.click("button[type=submit]");
    await page.getByRole("heading", { name: "What should we get done?" }).waitFor();
    const go = path => page.evaluate(path => { location.hash = path; }, path);
    for (const kind of ["memory", "folders"]) {
      await page.locator("[data-quick-" + kind + "]").click();
      await page.locator("[data-" + kind + "-unavailable]").waitFor({timeout: 2500});
      await page.keyboard.press("Escape");
    }
    const composer = page.locator(".chat-page .composer");
    await composer.locator("textarea").fill("[files]");
    await composer.locator("button[type=submit]").click();
    await page.locator(".output-files .file-chip").first().waitFor();
    if (hasTouch) await composer.locator("textarea").blur();
    const bar = page.locator("[data-concierge-quick-bar]");
    assert.ok(await bar.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await page.locator("[data-quick-outputs]").click({timeout: 2500});
    await page.locator("[data-outputs-unavailable]").waitFor({timeout: 2500});
    await page.locator("[data-all-outputs]").click();
    const outputs = page.locator("[data-outputs-pane]");
    await outputs.locator(".file-chip").first().waitFor({timeout: 2500});
    await outputs.getByRole("searchbox").fill("zz-nonexistent");
    assert.equal(await outputs.locator(".file-chip").count(), 0);
    await outputs.getByRole("searchbox").clear();
    await outputs.locator(".file-chip").first().click();
    await page.locator("[data-outputs-pane]").waitFor({state:"hidden"});
    await page.locator(".file-view .file-body").waitFor({timeout: 2500});
    await page.keyboard.press("Escape");
    await go("/library");
    await page.getByRole("button", {name:"More files"}).click();
    await page.locator("[data-library-browser]").click({timeout:2500});
    await page.locator("[data-sync-unavailable]").waitFor({timeout:2500});
    await page.locator("[data-library-tree] summary").first().click();
    assert.equal(await page.locator("[data-library-tree] .file-chip:visible").count(), 2);
    await page.keyboard.press("Escape");
    await page.locator(".library .file-chip").first().click({button:"right"});
    const versions = page.locator("[data-file-history]");
    assert.equal(await versions.locator(".file-chip").count(), 2);
    await versions.locator("[data-compare]").click();
    await versions.locator("[data-diff]").waitFor({timeout:2500});
    assert.equal(await versions.locator("script,img,iframe").count(), 0);
    assert.ok((await versions.locator("[data-diff]").innerText()).includes("<script>"));
    await page.keyboard.press("Escape");
    await go("/tasks");
    const tasks = page.locator("[data-task-center]");
    await tasks.waitFor({timeout: 2500});
    assert.ok(await tasks.locator("[data-task-list-row]").count());
    await tasks.getByRole("searchbox").fill("zz-nonexistent");
    assert.equal(await tasks.locator("[data-task-list-row]").count(), 0);
    await tasks.getByRole("searchbox").clear();
    const row = tasks.locator("[data-task-list-row]").first();
    const id = await row.getAttribute("data-task-list-row");
    await row.locator("button").first().click();
    const card = page.locator(".chat-panel:visible [data-task-card]").first();
    await card.waitFor();
    assert.equal(await card.getAttribute("data-task-card"), id);
    await go("/routines");
    await page.locator("[data-routines-unavailable]").waitFor({timeout: 2500});
    await page.locator("[data-new-routine]").click();
    const editor = page.getByRole("dialog");
    await editor.locator("input[name=title]").fill("Test");
    await editor.locator("select").selectOption("cron");
    await editor.locator("input[name=cron]").fill("0 8 * * 1-5");
    assert.ok(await editor.locator("button[type=submit]").isDisabled());
    await editor.locator("select").selectOption("reminder");
    await editor.locator("input[type=datetime-local]").waitFor();
    await page.keyboard.press("Escape");
    await go("/routines/missing");
    await page.locator("[data-routine-detail]").waitFor({timeout: 2500});
    await go("/memory");
    await page.locator("[data-memory-unavailable]").waitFor({timeout: 2500});
    await page.locator("[data-folders-unavailable]").waitFor({timeout: 2500});
    await page.getByRole("button", {name:"New memory"}).click();
    const memory = page.getByRole("dialog");
    await memory.getByLabel("Content").fill("draft");
    assert.ok(await memory.getByRole("button", {name:"Save"}).isDisabled());
    await page.keyboard.press("Escape");
    await page.getByRole("button", {name:"New memory"}).click();
    assert.equal(await memory.getByLabel("Content").inputValue(), "");
    assert.deepEqual(errors, []);
    console.log("Task, routine, memory and output routes passed", {hasTouch});
    await page.close();
  }
} finally {
  await browser.close();
  await server.close();
}
