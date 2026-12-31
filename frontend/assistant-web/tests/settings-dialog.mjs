import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { createServer } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const server = await createServer({
  root: "frontend/assistant-web",
  server: { host: "127.0.0.1", port: 32976, strictPort: true, hmr: false },
});
await server.listen();
const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS });
try {
  const origin = new URL(server.resolvedUrls.local[0]).origin;
  for (const hasTouch of [false, true]) {
    const page = await browser.newPage({
      hasTouch, locale: hasTouch ? "zh-CN" : "en", colorScheme: hasTouch ? "dark" : "light", viewport: { width: hasTouch ? 360 : 1280, height: 800 },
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
    const mismatches = await page.evaluate(async () => {
      const { readMarkdownMermaidTheme } = await import("/tests/theme-probe.ts");
      const root = document.documentElement;
      const original = [root.dataset.theme, root.classList.contains("dark")];
      const ctx = document.createElement("canvas").getContext("2d");
      const errors = [];
      for (const name of ["ember","slate"]) for (const dark of [false,true]) {
        root.dataset.theme = name;
        root.classList.toggle("dark",dark);
        const { themeVariables } = readMarkdownMermaidTheme();
        for (const [token, keys] of Object.entries({
          surface: ["mainBkg","primaryColor","edgeLabelBackground"],
          foreground: ["primaryTextColor","secondaryTextColor","tertiaryTextColor","textColor","titleColor","noteTextColor"],
          "surface-muted": ["secondaryColor","tertiaryColor","clusterBkg","noteBkgColor"],
          primary: ["activationBkgColor","activationBorderColor"],
          "muted-foreground": ["primaryBorderColor","secondaryBorderColor","tertiaryBorderColor","lineColor","actorLineColor","clusterBorder","noteBorderColor"],
        })) {
          ctx.fillStyle = getComputedStyle(root).getPropertyValue("--" + token).trim();
          ctx.fillRect(0,0,1,1);
          const expected = "#" + [...ctx.getImageData(0,0,1,1).data.slice(0,3)]
            .map(n => n.toString(16).padStart(2,"0")).join("");
          for (const key of keys) if (themeVariables[key] !== expected)
            errors.push([name,dark,key,themeVariables[key],expected]);
        }
      }
      root.dataset.theme = original[0];
      root.classList.toggle("dark",original[1]);
      return errors;
    });
    assert.deepEqual(mismatches, []);
    await page.fill("#email", "example@example.invalid");
    await page.click("button[type=submit]");
    await page.fill("#otp", "000000");
    await page.click("button[type=submit]");
    await page.locator(".chat-page textarea").waitFor();
    const root = page.locator("html");
    assert.equal(await root.getAttribute("data-ui-scale"), hasTouch ? "large" : "medium");
    await page.emulateMedia({colorScheme: hasTouch ? "light" : "dark"});
    await page.waitForFunction(dark => document.documentElement.classList.contains("dark") === dark, !hasTouch);
    const composer = page.locator(".chat-page textarea");
    // Use the real shell so a growing route cannot silently replace transcript scrolling.
    await composer.fill("BP07 history\n".repeat(100));
    await page.locator(".chat-page .composer button[type=submit]").click();
    const log = page.locator(".chat-page [role=log]");
    await page.waitForFunction(() => {
      const node = document.querySelector(".chat-page [role=log]");
      return node && node.scrollTop > 500;
    });
    await composer.fill("BP07");
    await log.hover();
    await page.mouse.wheel(0, -350);
    await page.locator("[data-jump-to-latest]").waitFor();
    const scrollTop = await log.evaluate(node => node.scrollTop);
    assert.ok(scrollTop > 0);
    const original = await composer.elementHandle();
    await page.keyboard.press("Control+,");
    const theme = page.locator('[role="combobox"][id$="-theme"]');
    await theme.waitFor();
    const dialog = page.getByRole("dialog", {name: hasTouch ? "设置" : "Settings"});
    assert.equal(await dialog.count(), 1);
    assert.ok(await original.evaluate(node=>node.isConnected), "settings must preserve the underlying chat");
    await page.keyboard.press("Escape");
    await dialog.waitFor({state:"hidden"});
    await page.locator(".chat-page textarea:focus").waitFor();
    assert.equal(await log.evaluate(node => node.scrollTop), scrollTop);
    await page.keyboard.press("Control+,");
    await theme.waitFor();
    const box = await dialog.boundingBox();
    const viewport = page.viewportSize();
    assert.ok(box.width > 0 && box.height > 0 && box.x >= 0 && box.y >= 0 &&
      box.x + box.width <= viewport.width && box.y + box.height <= viewport.height);
    const menu = dialog.getByRole("navigation");
    const tabs = menu.locator("a:not([href$='/team']):not([href$='/devices'])");
    assert.equal(await menu.getByRole("link").count(),8);
    await menu.locator("a[href$='/devices']").click();
    await dialog.locator("footer").waitFor();
    await menu.locator("a[href$='/team']").click();
    await dialog.locator("[role=status]").first().waitFor();
    assert.equal(await tabs.count(),6);
    for (const [index,id] of [[2,"models"],[4,"advanced"],[5,"shortcuts"]]) {
      await tabs.nth(index).click();
      const panel=dialog.locator('[data-settings-panel="'+id+'"]');
      await panel.waitFor({timeout:2000});
      assert.ok(await panel.evaluate(node=>node.scrollWidth<=node.clientWidth+1));
      if(id==="models") assert.equal(await panel.locator("[data-capability]").count(),6);
      if(id==="models"){
        const providers=dialog.locator("[data-ai-tool-card]");
        assert.equal(await providers.count(),2);
        assert.equal(await providers.locator("button:disabled").count(),2);
        assert.equal(await providers.locator("button:enabled,input").count(),0);
      }
      if(id==="advanced") assert.equal(await panel.locator("button:disabled").count(),2);
      if(id==="shortcuts") assert.ok(await panel.locator("kbd").count()>=4);
    }
    await tabs.first().click();
    await theme.waitFor();
    assert.ok(await dialog.locator("[data-voice] button").first().isDisabled());
    const first = await tabs.first().boundingBox();
    const second = await tabs.nth(1).boundingBox();
    assert.ok(hasTouch ? first.x < second.x : first.y < second.y);
    const scale = dialog.locator('[id$="-scale"][role="combobox"]');
    await scale.click();
    await page.getByRole("option").nth(hasTouch ? 1 : 2).click();
    await page.waitForFunction(size => document.documentElement.dataset.uiScale === size, hasTouch ? "medium" : "large");
    await theme.click();
    await page.getByRole("option", {name:"Slate"}).waitFor();
    await page.keyboard.press("Escape");
    await page.getByRole("listbox").waitFor({state:"hidden"});
    assert.ok(await dialog.isVisible());
    await tabs.nth(1).click();
    await theme.waitFor({state:"detached"});
    assert.equal(await theme.count(), 0);
    await dialog.locator("footer button").nth(1).waitFor();
    await tabs.first().click();
    await theme.waitFor();
    assert.ok(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth));
    await page.keyboard.press("Escape");
    await dialog.waitFor({state:"hidden"});
    await page.locator(".chat-page textarea").waitFor();
    assert.equal(await composer.inputValue(), "BP07");
    assert.ok(await composer.evaluate((node, previous)=>node===previous, original));
    assert.deepEqual(errors, []);
    console.log("V09 PASS", box.width, box.height);
    await page.close();
  }
} finally {
  await browser.close();
  await server.close();
}
