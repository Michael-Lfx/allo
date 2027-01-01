import assert from "node:assert/strict";
import {createRequire} from "node:module";
import {readFileSync} from "node:fs";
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
  await page.route("http://localhost/",route=>route.fulfill({contentType:"text/html",body:'<div id="root"></div>'}));
  await page.goto("http://localhost/");
  await page.addScriptTag({content:bundle[0].output[0].code});
  const balance=page.locator(".usage-cards output");
  const spent=page.locator(".usage-cards strong").first();
  const placeholders=page.locator("[data-usage-placeholder]");
  const done=()=>page.locator("progress").waitFor({state:"detached"});
  const sample=JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8"))
    .usageTaskCases.find(c=>c.caseId==="UC08B").response.data.taskUsage;
  for(const reversed of [false,true]) for(const scenario of ["valid","unassigned","partial","unknown"]){
    const epoch=scenario+reversed;
    const group=structuredClone(sample);
    if(scenario==="unassigned") group.unassigned.calls.value=group.unassigned.spent.value="1";
    if(scenario==="partial") group.unassigned.spent.state="partial";
    if(scenario==="unknown") Object.assign(group.items[1],{spent:{state:"unknown",value:null},sharePercent:null});
    if(reversed) group.items.reverse();
    await page.evaluate(e=>usage.login(e,"222"),epoch);
    await page.getByRole("radio",{name:"Last 14 days"}).click();
    await page.evaluate(([e,g])=>{
      usage.reply(e,"days14","222","12","2026-04-02T09:00:00+08:00");
      usage.details(e,g);
    },[epoch,group]);
    for(const item of group.items){
      const row=page.getByRole("row").filter({hasText:item.taskId});
      await row.waitFor();
      assert.equal(await row.getByRole("cell").last().innerText(),scenario==="valid"?item.sharePercent+"%":"—",epoch);
    }
    assert.equal(await balance.innerText(),"222");
    await page.getByRole("radio",{name:"This month"}).click();
  }
  await page.evaluate(()=>usage.login("A","111"));
  await page.getByRole("radio",{name:"Last 14 days"}).click();
  await page.locator("progress").waitFor();
  assert.equal(await page.locator("[data-usage-loading]").count(), 1);
  assert.ok(await placeholders.count()>0,"Expected usage placeholders during loading");
  await page.evaluate(()=>usage.login("B","222"));
  await page.evaluate(()=>usage.details("A"));
  await page.evaluate(()=>usage.reply("A","days14","333","444","2026-04-03T02:00:00Z"));
  await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve()))));
  assert.equal(await balance.innerText(),"222");
  assert.equal(await spent.innerText(),"—");
  console.log("UC04: discarded account A response while B was loading");
  await page.evaluate(()=>usage.reply("B","days14","555","12","2026-04-02T09:00:00+08:00"));
  await done();
  assert.equal(await placeholders.count(),0);
  assert.equal(await spent.innerText(),"12");
  assert.equal(await balance.innerText(),"222","UC05: older period data cannot replace current balance");
  assert.equal(await page.getByText(/Draft/).count(),0);
  await page.evaluate(()=>usage.details("B"));
  const task=page.getByRole("row").filter({hasText:"Draft"});
  await task.waitFor();
  assert.match(await task.innerText(),/0.*71234567890123456.*Partial/s);
  assert.match(await page.getByRole("row").filter({hasText:"Unattributed"}).innerText(),/Unconfirmed.*0/s);
  await page.locator(".recharts-bar-rectangle path").last().hover();
  const tip=page.locator('[role="status"]');
  await tip.getByText("2026-04-14").waitFor();
  assert.match(await tip.innerText(),/71234567890123456.*Partial/s);
  // Move by category width so the zero and missing days need no artificial bar height.
  const plot=await page.locator(".recharts-surface").first().evaluate(svg=>{
    const rect=svg.querySelector("clipPath rect");
    return {x:svg.getBoundingClientRect().x+rect.x.baseVal.value,width:rect.width.baseVal.value};
  });
  const slot=await page.locator(".recharts-tooltip-cursor").boundingBox();
  for(const [distance,date,expected] of [[13,"2026-04-01","0"],[12,"2026-04-02","Unconfirmed"]]){
    await page.mouse.move(plot.x+plot.width*(13.5-distance)/14,slot.y+slot.height/2);
    await tip.getByText(date).waitFor();
    await tip.getByText(expected,{exact:true}).waitFor();
  }
  await page.getByRole("radio",{name:"All time"}).click();
  await page.locator("progress").waitFor();
  assert.equal(await page.locator("[data-usage-loading]").count(), 1);
  assert.equal(await task.count(),0);
  await page.evaluate(()=>usage.reply("B","all","666","42","2026-04-02T03:00:00Z"));
  await done();
  assert.equal(await balance.innerText(),"666");
  await page.getByRole("radio",{name:"This month"}).click();
  assert.equal(await spent.innerText(),"18");
  assert.equal(await balance.innerText(),"666","UC05: return to monthly totals retains latest balance");
  await page.evaluate(()=>usage.login("C","777"));
  assert.equal(await balance.innerText(),"777");
  console.log("UC05: period totals independent of latest balance, cleared on session switch");
  await page.getByRole("button",{name:"Refresh"}).click();
  await page.locator("progress").waitFor();
  await page.evaluate(()=>usage.fail("C","month"));
  await page.getByRole("alert").waitFor();
  await page.getByRole("button",{name:"Retry"}).click();
  await page.locator("progress").waitFor();
  await page.evaluate(()=>usage.reply("C","month","799","29","2026-04-03T00:00:00Z"));
  await done();
  assert.equal(await spent.innerText(),"29");
  assert.equal(await balance.innerText(),"799");
  assert.equal(await page.getByRole("alert").count(),0);
  await page.getByRole("radio",{name:"All time"}).click();
  await page.getByRole("radio",{name:"This month"}).click();
  assert.equal(await spent.innerText(),"29","switching back preserves verified monthly refresh");
  await page.evaluate(()=>usage.trend());
  assert.equal(await page.locator(".usage-cards .bg-surface-muted").count(),4);
  const chart=page.locator(".recharts-bar-rectangle path").last();
  await chart.waitFor();
  await chart.hover();
  await page.getByRole("status").getByText("71234567890123456",{exact:true}).waitFor();
  await page.locator(".usage-dashboard [role=group]").last().locator("button").last().click();
  await page.locator(".recharts-bar").waitFor({state:"detached"});
  console.log("V10: Rome stat cells, exact bar tooltip and missing token series");
  await page.evaluate(()=>usage.pages());
  await page.getByText("Source A").waitFor({timeout:1500});
  const rows=page.locator("[data-page-task]");
  await rows.last().waitFor();
  assert.equal(await rows.count(),16);
  const more=page.getByRole("button",{name:"Load more tasks"});
  await more.click();
  await page.evaluate(()=>usage.next());
  await page.getByText("Item 16").waitFor();
  assert.equal(await rows.count(),17);
  assert.equal(await more.count(),0);
  await page.getByRole("radio",{name:"All time"}).click();
  await page.getByRole("radio",{name:"This month"}).click();
  await more.click();
  await page.getByRole("radio",{name:"All time"}).click();
  await page.evaluate(()=>usage.next());
  assert.equal(await rows.count(),0);
  console.log("BG-017/018 isolated source, 17 tasks and stale cursor response");
} finally {
  await browser.close();
}
