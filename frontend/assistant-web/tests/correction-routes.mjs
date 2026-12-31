import {startCoverage,saveCoverage} from "./capture.mjs";
import {mkdir} from "node:fs/promises";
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
const failed=[];
await mkdir(".scratch/redo/routes",{recursive:true});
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
    await startCoverage(page);
    await page.goto(origin + "/tests/preview.html");
    await page.fill("#email", "example@example.invalid");
    await page.click("button[type=submit]");
    await page.fill("#otp", "000000");
    await page.click("button[type=submit]");
    await page.getByRole("heading", { name: "What should we get done?" }).waitFor();
    const go = path => page.evaluate(path => { location.hash = path; }, path);
    for(const [route,selector] of Object.entries({
      "/settings":"[role=dialog] nav.overflow-x-auto > ul.flex a[href*=devices]",
      "/settings/connections":"[role=dialog] .space-y-6 [role=alert] button",
      "/assistants":"[class~='@container/chat'].bg-chat-canvas > .relative.flex [role=alert]",
      "/sessions":"[data-safe-area-scroll].pb-safe.overflow-auto",
      "/apps":"input.h-9.pl-8.pr-8",
      "/onboard":"main.bg-surface-muted > .max-w-xl > .rounded-12.shadow-1",
    })){
      await go(route);
      await page.waitForFunction(path=>location.hash==="#"+path,route);
      try {await page.locator(selector).first().waitFor({timeout:1800});}
      catch {failed.push([hasTouch,route,selector]);}
      if(route==="/onboard"){
        const progress=page.getByRole("progressbar");
        assert.equal(await progress.evaluate(el=>getComputedStyle(el).appearance),"none","onboarding progress must override native painting");
      }
      if(route==="/settings"){
        await page.locator(selector).first().click();
        const devices=page.getByRole("dialog");
        await devices.getByText(/Device status is unavailable/).waitFor({timeout:3000});
        assert.equal(await devices.getByRole("button",{name:/remove device|rename device/i}).count(),0);
        await go("/settings");
        await page.locator(selector).first().waitFor();
      }
      if(route==="/settings/connections"){
        const active=page.locator("nav a[aria-current=page][href*=connections]");
        const bounds=await active.boundingBox();
        if(!bounds || bounds.x<0 || bounds.x+bounds.width>page.viewportSize().width)failed.push([route,bounds]);
      }
      if(route==="/apps"){
        const grid=page.locator("[data-apps-index]");
        await grid.locator("input").fill("unmatchedzz");
        await grid.locator('a[href="#/apps/morning-brief"]').waitFor({state:"detached"});
        await grid.locator("input").clear();
        await grid.locator('a[href="#/apps/morning-brief"]').waitFor();
        assert.ok(await grid.locator("button:disabled").count()>=3);
        const store=grid.getByRole("button",{name:"App Store",exact:true});
        assert.equal(await store.isEnabled(),true);
        await store.click();
        const panel=page.getByRole("dialog",{name:"App Store"});
        await panel.getByRole("status").waitFor();
        assert.equal(await panel.locator("iframe").count(),0);
        assert.equal(await panel.locator("button:disabled").count(),2);
        await page.keyboard.press("Escape");
        await panel.waitFor({state:"hidden"});
        await page.locator('button:focus').waitFor({timeout:2000});
        assert.equal(await store.evaluate(el=>el===document.activeElement),true);
      }
      await page.screenshot({path:".scratch/redo/routes/"+(hasTouch?360:1280)+route.replaceAll("/","-")+".png"});
      console.log(route,hasTouch,await page.locator("body").innerText().then(t=>t.slice(-190)));
      await go("/");
      await page.locator(".chat-page .composer").waitFor();
    }
    for(const route of ["/install-app/morning-brief","/remix-app?listingId=morning-brief&version=1.2.3"]){
      await go(route);
      const cancel=page.getByRole("button",{name:/cancel/i}).first();
      await cancel.waitFor({timeout:3000});
      const content=await page.getByRole("dialog").innerText();
      console.log(route,content);
      assert.match(content,/unavailable|could not|not available|failed|offline|not configured/i);
      const actions=await page.getByRole("dialog").locator("button:enabled").allTextContents();
      assert.equal(actions.length,2);
      assert.ok(actions.every(label=>/^(Retry|Cancel|No, cancel)$/.test(label)));
      await cancel.click();
      await page.locator("[data-apps-index]").waitFor();
    }
    await go("/connect-account");
    const code=page.getByRole("button",{name:"Get a code",exact:true});
    await code.waitFor({timeout:3000});
    assert.ok(await code.isDisabled());
    assert.ok(await page.getByText("Unavailable",{exact:true}).count());
    await go("/settings/advanced");
    const advanced=page.getByRole("dialog");
    const stores=advanced.getByRole("button",{name:/Open (App keys|Vault)/});
    await stores.first().waitFor({timeout:3000});
    assert.equal(await stores.count(),2);
    for(const button of await stores.all())assert.ok(await button.isDisabled(),"offline key store access");
    await go("/");
    await go("/full/apps/unknown");
    await page.locator("[data-app-unavailable]").waitFor({timeout:3000});
    assert.equal(await page.locator("iframe").count(),0);
    assert.deepEqual(errors,[]);
    await saveCoverage(page,"correction-routes");
    await page.close();
  }
  assert.deepEqual(failed,[]);
} finally {
  await browser.close();
  await server.close();
}
