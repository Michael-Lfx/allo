import { preview } from "vite";
import { createRequire } from "node:module";
import { mkdirSync,readFileSync,readdirSync } from "node:fs";
import { resolve } from "node:path";
import assert from "node:assert/strict";
const {chromium}=createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT||"playwright-core");
const root=resolve(".scratch/workspace-preview");
const bundle=readdirSync(root+"/assets").find(file=>/^workspace-.*\.js$/.test(file));
assert(bundle);
const cases=JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
const fixture=id=>cases.find(c=>c.caseId===id).response.data;
// Optional one-sided regression artifacts only. Visual sign-off is tracked separately.
const out=process.argv.includes("--screenshots") ? resolve(".scratch/visual",new Date().toISOString().replaceAll(":","-")) : null;
if(out)mkdirSync(out,{recursive:true});
const browser=await chromium.launch({executablePath:process.env.B1_HEADLESS,headless:true});
const server=await preview({configFile:false,root:resolve('.scratch'),build:{outDir:root},preview:{host:"127.0.0.1",port:1422}});
const url=server.resolvedUrls.local[0];
let count=0;
try {
 for (const theme of ["ember","slate"]) for(const colorScheme of ["light","dark"])
 for(const locale of ["en","zh-CN"]) for(const width of [360,767,768,1280]) {
  const tag=[theme,colorScheme,locale,width].join("-");
  const ctx=await browser.newContext({locale,colorScheme,viewport:{width,height:800}});
  const page=await ctx.newPage();
  page.setDefaultTimeout(6000);
  const issues=[];
  page.on("pageerror",e=>{issues.push(e.message);console.error(e.message);});
  page.on("response",r=>{if(r.status()>=400) issues.push(r.url());});
  await page.route("**/*",r=>{
    if(new URL(r.request().url()).origin===new URL(url).origin)return r.continue();
    issues.push(r.request().url());return r.abort();
  });
  await page.addInitScript(t=>localStorage.setItem("flowy-theme-name",t),theme);
  await page.goto(url+"#/usage");
  let signedIn=false;
  const exact=value=>({state:"complete",value});
  const totals={inputTokens:exact("400"),outputTokens:exact("50"),cachedTokens:exact("140"),spent:exact("20")};
  const data={...fixture("U1"),...totals,asOf:"2026-02-14T00:00:00Z",timeZone:"Asia/Shanghai"};
  const keys=Array.from({length:14},(_,i)=>"2026-02-"+String(i+1).padStart(2,"0"));
  const sample={totals,keys,complete:true,
    spent:Object.fromEntries(keys.map((key,i)=>[key,[1,2,0,1,3,null,2,0,1,2,1,2,3,2][i]?.toString()??null])),
    tokens:Object.fromEntries(keys.map((key,i)=>[key,[10,20,0,20,70,null,50,0,20,50,20,50,80,60][i]?.toString()??null])),
    sources:[{...totals,source:"cloud"}],tasks:[{taskId:"task-b",spent:"20"}]};
  await page.exposeFunction("readCase",(name,{v,requestId,epoch,body})=>{
    let value;
    switch(name) {
      case "pa_session_get":value=fixture(signedIn?"A1":"L3");break;
      case "pa_login_begin":value=fixture("L1");break;
      case "pa_login_finish":signedIn=true;value=fixture("L2");break;
      case "pa_logout":signedIn=false;value=fixture("L3");break;
      case "pa_capabilities_get":value={...fixture("M1"),taskId:body.taskId};break;
      case "pa_snapshot_get":value=fixture("H1");break;
      case "pa_usage_get":
        value=body.period==="all"?{...data,period:"all",spent:{state:"partial",value:"71234567890123456"}}:data;
        break;
      case "pa_messages_get":value={items:body.taskId?[]:[{taskId:null,messageId:"m-b1",turnId:null,replyTo:null,
        origin:"user",text:locale==="en"?"Plan three days in Shenzhen.":"安排深圳三日行程。",uploadIds:[],assets:[],
        createdAt:data.asOf}],nextCursor:null};break;
      case "pa_upload_select":value=fixture("F1");break;
      case "pa_upload_accept":value={...fixture("F2"),uploadId:body.uploadId};break;
      case "pa_library_get":value={items:["D4","D3"].map(id=>({kind:"output",ref:fixture(id).ref,
        messageId:fixture(id).ref.parentId})),nextCursor:null};break;
      case "pa_asset_open":value=fixture(body.assetId==="asset-b2"?"D3":"D4");break;
      default:issues.push(name);throw Error(name);
    }
    return {v,requestId,epoch,ok:true,data:value};
  });
  await page.evaluate(async({bundle,sample})=>{
    document.querySelector("#root").remove();
    const {mount}=await import("/assets/"+bundle);
    const node=document.body.appendChild(document.createElement("div"));
    mount(node,{send:window.readCase,listen:async()=>()=>{}},{epoch:"e1",periods:{month:sample,days14:sample}});
  },{bundle,sample});
  await page.locator("#email").waitFor();
  assert.equal(await page.evaluate(()=>document.documentElement.dataset.theme),theme);
  assert.equal(await page.evaluate(()=>document.documentElement.classList.contains("dark")),colorScheme==="dark");
  assert.equal(await page.evaluate(()=>document.documentElement.lang),locale);
  for(const font of ["Funnel Sans","Petrona","IBM Plex Mono"])
    assert(await page.evaluate(async font=>(await document.fonts.load('16px "' + font + '"')).length>0,font));
  async function capture(view) {
    await page.evaluate(()=>document.fonts.ready);
    if(out)await page.screenshot({path:out+"/"+tag+"-"+view+".png",animations:"disabled"});

    const overflow=await page.evaluate(()=>[document.documentElement,...document.querySelectorAll(".pa-route,main,.chat-panel,.usage-dashboard,.library")].filter(n=>n.scrollWidth>n.clientWidth+1).map(n=>[n.className,n.scrollWidth,n.clientWidth]));
    assert.deepEqual(overflow,[],tag+" "+view+" "+JSON.stringify(overflow));
    assert.deepEqual(issues,[]);
    count++;
  }
  await capture("login");
  await page.fill("#email","demo@example.invalid");
  await page.click("button[type=submit]");
  await page.fill("#otp","12");
  await page.evaluate(()=>window.dispatchEvent(new Event("focus")));
  await page.waitForFunction(()=>document.querySelector("#otp")?.value==="");
  await page.fill("#otp","000000");
  await page.click("button[type=submit]");
  await page.locator(".usage-dashboard .recharts-line").waitFor();
  await page.getByText("35%",{exact:true}).waitFor();
  assert.equal(await page.locator(".usage-cards output").innerText(),"0");
  await capture("usage");
  const periods=page.locator(".usage-dashboard [role=group]").first().locator("button");
  await periods.last().click();
  await page.getByText("71234567890123456",{exact:true}).waitFor();
  await page.getByText(/已知小计|Partial/).first().waitFor();
  assert.equal(await page.locator(".recharts-line").count(),0);
  await periods.first().click();
  await page.locator(".usage-dashboard [role=group]").last().locator("button").last().click();
  await page.locator(".usage-task button").click();
  await page.locator("aside textarea").waitFor();
  const usable=await page.locator(".pa-route").evaluate(el=>el.clientWidth);
  assert.equal(await page.locator(".chat-page").isVisible(),width>=768 && usable>=721);
  assert.ok((await page.locator(".task-workspace textarea").boundingBox()).width>100);
  await capture("tasks");
  await page.click("aside > button");
  // Check the actual workspace CSS at every breakpoint, including after closing a task.
  const bubble=page.locator(".chat-page [data-chat-bubble]").first();
  await bubble.waitFor();
  const dimensions=await bubble.evaluate(node=>{
    const style=getComputedStyle(node);
    return {radius:parseFloat(style.borderTopLeftRadius),overflows:node.scrollWidth>node.clientWidth+1};
  });
  assert.ok(dimensions.radius>0 && !dimensions.overflows,tag+" bubble "+JSON.stringify(dimensions));
  await page.locator(".composer textarea").fill(locale==="en"?"Keep the original files":"保留原始文件");
  await page.locator(".composer button[data-attach]").click();
  await page.locator(".pending-files>li").nth(1).waitFor();
  const composer=page.locator(".chat-page .composer");
  assert.ok((await composer.locator("textarea").boundingBox()).width>100,tag+" main composer");
  assert.equal(await composer.locator("ul.pending-files>li").count(),2);
  assert.equal(await composer.locator("textarea").inputValue(),locale==="en"?"Keep the original files":"保留原始文件");
  await capture("draft");
  const openRail=async()=>{
    if(width<768)await page.locator("[data-mobile-header] button").last().click();
  };
  await openRail();
  await page.click('a[href="#/library"]');
  await page.locator(".library .file-chip").nth(1).click();
  await page.getByText("第三天：盐田海鲜粥").waitFor();
  assert.equal(await page.locator("iframe").count(),0);
  const dialog = page.locator('[role="dialog"]');
  const panel = await dialog.evaluate(el => {
    const box = el.getBoundingClientRect();
    return {position:getComputedStyle(el).position, visible:box.top >= -1 && box.bottom <= innerHeight+1 &&
      box.left >= -1 && box.right <= innerWidth+1 && el.contains(document.elementFromPoint(
        box.left + box.width / 2, box.top + box.height / 2))};
  });
  assert.deepEqual(panel,{position:"fixed",visible:true},"reader dialog must be fixed and inside viewport");
  // A flex parent blockifies inline-flex. Check layout and fill independently.
  const button = await page.locator(".library button[type=submit]").evaluate(el=>{
    const style=getComputedStyle(el);
    return {display:style.display,fill:style.backgroundColor};
  });
  assert.match(button.display,/^(inline-)?flex$/);
  assert.notEqual(button.fill,"rgba(0, 0, 0, 0)");
  await capture("library");
  await page.keyboard.press("Escape");
  await page.locator("[role=dialog]").waitFor({state:"hidden"});
  assert.notEqual(await page.evaluate(()=>getComputedStyle(document.body).pointerEvents),"none");
  await openRail();
  await page.locator("[data-profile-trigger]").click();
  await page.getByRole("menuitem",{name:locale==="en"?"Settings":"设置"}).click();
  await page.locator('[role="combobox"][id$="-language"]').waitFor();
  await capture("settings");
  await page.locator("footer button").nth(1).click();
  await page.locator("#email").waitFor();
  assert.deepEqual(issues,[]);
  console.log(tag,"PASS",count);
  await ctx.close();
 }
 assert.equal(count,192);
 console.log("DOM checks",count);
} finally {await browser.close();await server.close();}
