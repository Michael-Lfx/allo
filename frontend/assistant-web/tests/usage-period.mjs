import assert from "node:assert/strict";
import {createRequire} from "node:module";
import {build} from "vite";

const {chromium}=createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT||"playwright-core");
const bundle=await build({
  configFile:false,logLevel:"error",esbuild:{jsx:"automatic"},
  define:{"process.env.NODE_ENV":"'production'"},
  build:{write:false,lib:{entry:"frontend/assistant-web/tests/usage-period-entry.mjs",name:"usage",formats:["iife"]}},
});
const browser=await chromium.launch({executablePath:process.env.B1_HEADLESS});
try {
  const page=await browser.newPage({locale:"en-US"});
  page.setDefaultTimeout(5000);
  await page.route("**/*",route=>route.abort());
  await page.setContent('<div id="root"></div>');
  await page.addScriptTag({content:bundle[0].output[0].code});
  const balance=page.locator(".usage-cards output");
  const spent=page.locator(".usage-cards strong").first();
  const done=()=>page.locator("progress").waitFor({state:"detached"});
  await page.evaluate(()=>usage.login("A","111"));
  await page.getByRole("button",{name:"Last 14 days"}).click();
  await page.locator("progress").waitFor();
  await page.evaluate(()=>usage.login("B","222"));
  await page.evaluate(()=>usage.reply("A","days14","333","444","2026-04-03T02:00:00Z"));
  await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve()))));
  assert.equal(await balance.innerText(),"222");
  assert.equal(await spent.innerText(),"—");
  console.log("UC04: discarded account A response while B was loading");
  await page.evaluate(()=>usage.reply("B","days14","555","12","2026-04-02T09:00:00+08:00"));
  await done();
  assert.equal(await spent.innerText(),"12");
  assert.equal(await balance.innerText(),"222","UC05: older period data cannot replace current balance");
  await page.getByRole("button",{name:"All time"}).click();
  await page.locator("progress").waitFor();
  await page.evaluate(()=>usage.reply("B","all","666","42","2026-04-02T03:00:00Z"));
  await done();
  assert.equal(await balance.innerText(),"666");
  await page.getByRole("button",{name:"This month"}).click();
  assert.equal(await spent.innerText(),"18");
  assert.equal(await balance.innerText(),"666","UC05: return to monthly totals retains latest balance");
  await page.evaluate(()=>usage.login("C","777"));
  assert.equal(await balance.innerText(),"777");
  console.log("UC05: period totals independent of latest balance, cleared on session switch");
  await page.evaluate(()=>usage.trend());
  assert.equal(await page.locator(".usage-cards .bg-surface-muted").count(),4);
  const chart=page.locator(".recharts-bar-rectangle path").last();
  await chart.waitFor();
  await chart.hover();
  await page.getByRole("status").getByText("71234567890123456",{exact:true}).waitFor();
  await page.locator(".usage-dashboard [role=group]").last().locator("button").last().click();
  await page.locator(".recharts-bar").waitFor({state:"detached"});
  console.log("V10: Rome stat cells, exact bar tooltip and missing token series");
} finally {
  await browser.close();
}
