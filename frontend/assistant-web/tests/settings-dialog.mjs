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
    await page.keyboard.press("Control+,");
    const theme = page.locator('[role="combobox"][id$="-theme"]');
    await theme.waitFor();
    const dialog = page.getByRole("dialog", {name: hasTouch ? "设置" : "Settings"});
    assert.equal(await dialog.count(), 1);
    const box = await dialog.boundingBox();
    const viewport = page.viewportSize();
    assert.ok(box.width > 0 && box.height > 0 && box.x >= 0 && box.y >= 0 &&
      box.x + box.width <= viewport.width && box.y + box.height <= viewport.height);
    const menu = dialog.getByRole("navigation");
    const tabs = menu.locator("[aria-current], button, a");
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
    assert.equal(await theme.count(), 0);
    await dialog.locator("footer button").nth(1).waitFor();
    await tabs.first().click();
    await theme.waitFor();
    assert.ok(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth));
    await page.keyboard.press("Escape");
    await dialog.waitFor({state:"hidden"});
    await page.locator(".chat-page textarea").waitFor();
    assert.deepEqual(errors, []);
    console.log("V09 PASS", box.width, box.height);
    await page.close();
  }
} finally {
  await browser.close();
  await server.close();
}
