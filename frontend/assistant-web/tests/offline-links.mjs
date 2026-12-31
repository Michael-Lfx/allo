import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { createServer } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const server = await createServer({
  root: "frontend/assistant-web",
  server: { host: "127.0.0.1", port: 32916, strictPort: true, hmr: false },
});
await server.listen();
const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS });
try {
  const origin = new URL(server.resolvedUrls.local[0]).origin;
  const attempts=[];
  for(const kind of ["redirect","document","browser"]) {
    const context=await browser.newContext();
    const page=await context.newPage();
    const origin=new URL(server.resolvedUrls.local[0]).origin;
    context.on("page",()=>attempts.push(kind+" popup"));
    await context.route("**/*",route=>{
      const url=new URL(route.request().url());
      if(url.origin===origin) return route.continue();
      attempts.push(kind+" "+url.href);
      return route.abort();
    });
    page.on("pageerror",e=>{console.error(kind,e.message); attempts.push(kind+" "+e.message)});
    console.log(kind,attempts);
    await page.goto(origin+"/tests/preview.html");
    await page.locator("#email").waitFor();
    await page.evaluate(async kind=>{
      (await import("/tests/offline-links-entry.mjs")).probe(kind);
    },kind);
    const probe=page.locator("#probe");
    await probe.locator("a,button,[aria-disabled]").first().waitFor({state:"attached",timeout:5000});
    if(kind==="document")assert.ok(await probe.locator("a[href*=settings]").count());
    const link=probe.locator("a[href*=invalid]");
    if(await link.count()) await link.first().evaluate(a=>a.click());
    else assert.ok(await probe.locator("button:disabled,[aria-disabled=true]").count());
    await page.waitForTimeout(250);
    if(page.url()!==origin+"/tests/preview.html")attempts.push(kind+" navigation");
    await context.close();
  }
  const imagePage=await browser.newPage({locale:"en"});
  await imagePage.goto(server.resolvedUrls.local[0]+"tests/preview.html");
  await imagePage.locator("#email").waitFor();
  await imagePage.evaluate(async()=>{(await import("/tests/offline-links-entry.mjs")).preview()});
  const trigger=imagePage.locator("#lightbox button").first();
  await trigger.focus();
  await imagePage.keyboard.press("Enter");
  const modal=imagePage.locator('[role="dialog"]');
  await modal.locator("img").waitFor({timeout:2500});
  assert.equal(await modal.evaluate(el=>el.contains(document.activeElement)),true);
  await imagePage.keyboard.press("Escape");
  await modal.waitFor({state:"hidden",timeout:2000});
  await imagePage.waitForFunction(()=>document.activeElement===document.querySelector("#lightbox button"),null,{timeout:2000});
  imagePage.on("pageerror",error=>attempts.push(error.message));
  await imagePage.evaluate(async()=>{(await import("/tests/offline-links-entry.mjs")).offlineControls()});
  await modal.getByText("Probe",{exact:true}).waitFor({timeout:3000});
  const active=await modal.locator("button[data-variant]:enabled:not([aria-label=Close])").allTextContents();
  console.log("R05 active app writes",active);
  assert.deepEqual(active,[]);
  for(const key of ["installed.addToDesktop","installed.useWithShareShortcut"])
    assert.equal(await modal.getByText(key,{exact:true}).count(),0);
  assert.equal(await modal.locator('a[href="/app-details/probe"]').count(),1);
  await modal.getByRole("button",{name:"Close"}).click();
  await imagePage.getByRole("button",{name:"Show microphones"}).click({timeout:2500});
  await imagePage.locator("#controls [aria-live]").getByText("Unavailable",{exact:true}).or(
    imagePage.locator("#controls [aria-live]",{hasText:"Unavailable"})).first().waitFor({timeout:2500});
  await imagePage.evaluate(async()=>{(await import("/tests/offline-links-entry.mjs")).sessionChart()});
  const chart=imagePage.locator("#chart-probe");
  await chart.locator(".recharts-area-area").waitFor({timeout:3000});
  await chart.locator(".recharts-surface").first().hover();
  await chart.getByRole("status").getByText("Total 7").waitFor({timeout:2500});
  await chart.getByRole("button",{name:/Synthetic/}).click();
  assert.equal(await chart.getAttribute("data-selected"),"demo");
  await imagePage.close();
  assert.deepEqual(attempts,[]);
} finally {
  await browser.close();
  await server.close();
}
