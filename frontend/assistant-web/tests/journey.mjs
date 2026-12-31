import {capture} from "./capture.mjs";
import {preview} from "vite";
import {createRequire} from "node:module";
import {readFileSync,readdirSync} from "node:fs";
import {resolve} from "node:path";
import assert from "node:assert/strict";

// A deterministic consumer scenario. The simulated port does not execute Work.
const {chromium}=createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT||"playwright-core");
const root=resolve(".scratch/workspace-preview");
const bundle=readdirSync(root+"/assets").find(file=>/^workspace-.*\.js$/.test(file));
assert(bundle);
const cases=JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
const fixture=id=>structuredClone(cases.find(c=>c.caseId===id).response);
const browser=await chromium.launch({executablePath:process.env.B1_HEADLESS,headless:true});
const server=await preview({configFile:false,root:resolve(".scratch"),build:{outDir:root},preview:{host:"127.0.0.1",port:1422}});
const url=server.resolvedUrls.local[0];
try {
 for (const width of [1280,360]) {
  const englishBrief=process.argv.includes("--brief-en");
  let historyFailure=false;
  const ctx=await browser.newContext({locale:englishBrief?"en":"zh-CN",viewport:{width,height:840}});
  const page=await ctx.newPage();
  const errors=[],writes=[],lookups=[],opened=[],messages=[],tasks=[],receipts=new Map();
  const [a,b]=fixture("D2").data.tasks;
  const briefs=[],generations=[],queries=[];
  const briefMode=process.argv.includes("--brief");
  const question={taskId:a.taskId,revision:"1",waitId:"w1",prompt:"请确认收件人"};
  function publishBrief(messageId,text) {
    briefs.unshift({messageId,text,period:"2026-12-01",sources:[question]});
    post(messageId,null,"main",text);
  }
  const original=fixture("D4").data.ref;
  const revised=fixture("D3").data.ref;
  const publishedA=a.latest;
  // BP03 exercises the message projection, independent of the upload picker.
  const originals=["01949000-0000-7000-8000-000000000014","01949000-0000-7000-8000-000000000015"];
  const uploadReads=[];
  let seq=1,epoch="e1";
  page.setDefaultTimeout(4500);
  page.on("pageerror",e=>errors.push(e.message));
  await page.route("**/*",r=>{
    if(new URL(r.request().url()).origin===new URL(url).origin)return r.continue();
    errors.push(r.request().url());return r.abort();
  });
  await page.clock.install();
  await page.goto(url);
  function post(messageId,taskId,origin,text,assets=[],uploadIds=[]) {
    const createdAt=new Date(Date.UTC(2026,0,1,0,0,messages.length)).toISOString();
    messages.push({messageId,taskId,origin,text,assets,createdAt,turnId:null,replyTo:null,uploadIds});
  }
  await page.exposeFunction("host",async(name,{v,requestId,epoch:echo,body})=>{
    const header={v,requestId,epoch:echo};
    if(name!=="pa_session_get" && echo!==epoch) errors.push("old epoch "+name);
    let data;
    switch(name) {
      case "pa_brief_settings_get":data={enabled:true,revision:"1"};break;
      case "pa_schedules_get":data={items:[],nextCursor:null};break;
      case "pa_brief_history":
        if(historyFailure)throw Error("synthetic unavailable history");
        data={items:briefs,nextCursor:null};break;
      case "pa_brief_generate":
        generations.push(body.inputId);
        publishBrief("page-brief","页面晨报");
        throw Error("lost publication reply");
      case "pa_brief_get":
        queries.push(body.inputId);
        data={inputId:body.inputId,state:"published",brief:briefs[0]};break;
      case "pa_session_get":data=epoch==="e1"?fixture("A1").data:fixture("L3").data;break;
      case "pa_capabilities_get":data={...fixture("M1").data,taskId:body.taskId};break;
      case "pa_usage_get":data=fixture("U1").data;break;
      case "pa_snapshot_get":data={mainChatId:"main",seq:String(seq),tasks,nextCursor:null};break;
      case "pa_library_get":data={items:[
        {kind:"upload",messageId:"main-file",ref:{...fixture("F2").data,uploadId:"01949000-0000-7000-8000-000000000012"}},
        {kind:"upload",messageId:"task-file",ref:fixture("F2").data},
        {kind:"output",messageId:"history",ref:original},
        {kind:"upload",messageId:"damaged",ref:{...fixture("F2").data,
          uploadId:"01949000-0000-7000-8000-000000000013",state:"failed",parseState:"failed"}},
      ],nextCursor:null};break;
      case "pa_messages_get":data={items:messages.filter(item=>item.taskId===body.taskId).reverse(),nextCursor:null};break;
      case "pa_input_submit": {
        console.log(width,"submit",writes.length+1);
        writes.push(body);
        const {taskId,text,inputId}=body;
        const messageId="msg-"+writes.length;
        const links=[];
        if(taskId===null && writes.length<=(briefMode?1:2)) {
          const selected=writes.length===1?a:b;
          const task={...selected,sourceId:messageId,revision:"1",received:"1",state:"running",latest:null};
          tasks.push(task);
          links.push({taskId:task.taskId,revision:"1",received:"1"});
        }
        const uploads=!briefMode && taskId===null && writes.length<=originals.length
          ? [originals[writes.length-1]] : [];
        post(messageId,taskId,"user",text,[],uploads);
        if (briefMode && writes.length===2) publishBrief("main-brief","主聊晨报");
        if (writes.length===3) post("leap",null,"main","闰年二月有 29 天。");
        if (writes.length===4) post("progress",null,"main","两项均在运行，已实收第一版。");
        if (writes.length===5) {
          tasks[1]={...tasks[1],revision:"2",latest:null,state:"queued"};
          links.push({taskId:b.taskId,revision:"2",received:"1"});
        }
        seq++;
        data={inputId,intake:"accepted",messageId,turnId:null,disposition:links.length?"queued":null,links};
        receipts.set(inputId,data);
        if(writes.length===5) throw Error("lost after acceptance");
        break;
      }
      case "pa_input_get":lookups.push(body);data=receipts.get(body.inputId);break;
      case "pa_upload_open":
        uploadReads.push(body);
        data={ref:{...fixture("F3").data,uploadId:body.uploadId},text:"原件 "+(originals.indexOf(body.uploadId)+1)};
        break;
      case "pa_asset_open":
        opened.push(body);
        if(body.assetId===publishedA.assetId)data={ref:publishedA,text:"# SQLite FTS5\n\nMATCH"};
        else data=fixture(body.assetId===original.assetId?"D4":"D3").data;
        break;
      default:errors.push("unexpected "+name);throw Error(name);
    }
    return {...header,ok:true,data};
  });
  await page.evaluate(async bundle=>{
    document.querySelector("#root").remove();
    const {mount}=await import("/assets/"+bundle);
    const topics=new Map();
    window.activeListeners=()=>[...topics].map(([topic,set])=>[topic,set.size]);
    window.emit=(topic,event)=>{
      const listeners=topics.get(topic);
      let count=listeners?.size??0;
      listeners?.forEach(fn=>{
        if (--count<0) throw Error("listener registered during dispatch");
        fn(event);
      });
    };
    mount(document.body.appendChild(document.createElement("div")),{
      send:window.host,
      listen:async(topic,fn)=>{
        if (!topics.has(topic))topics.set(topic,new Set());
        const set=topics.get(topic);
        set.add(fn);
        return ()=>set.delete(fn);
      }
    });
  },bundle);
  async function change(kind="task") {
    console.log(width,"change",kind,seq+1);
    await page.evaluate(([kind,seq])=>window.emit("pa-changed",
      {v:1,kind,seq:String(seq),epoch:"e1",taskId:null,turnId:null}),[kind,++seq]);
  }
  const main=page.locator(".chat-page");
  const side=page.locator(".task-workspace");
  async function send(panel,text) {
    const input=panel.locator("textarea");
    await input.fill(text);
    await panel.locator('button[type=submit]').click();
  }
  const first="写一份 SQLite FTS5 检索入门 Markdown，含建表和 MATCH 示例";
  const second="做一份深圳三日游静态 HTML，每天标地点、餐食和交通";
  await send(main,first);
  await main.getByText(first,{exact:true}).waitFor();
  if(briefMode) {
    tasks[0]={...tasks[0],state:"waiting",waiting:{...question,kind:"information"}};
    await change();
    const openRail=async()=>{
      if(width<768)await page.locator("[data-mobile-header] button").last().click();
    };
    const open=async()=>{
      await openRail();
      assert.equal(await page.locator('nav a[href="#/apps/morning-brief"]').count(),0);
      await page.click('nav a[href="#/apps"]');
      await page.click('[data-apps-index] a[href="#/apps/morning-brief"]');
    };
    if(englishBrief){
      await open();
      await page.locator(".mb-empty").waitFor();
      const app=page.locator(".mb-app");
      assert.equal(await page.evaluate(()=>navigator.language),"en");
      const heading=await app.locator("h1").innerText();
      const action=await app.locator(".mb-primary").innerText();
      historyFailure=true;
      await app.locator("header button").click();
      const failure=await app.getByRole("alert").innerText();
      console.log("R13", {width,heading,action,failure});
      await page.screenshot({path:".scratch/brief-en-"+width+".png"});
      assert.doesNotMatch([heading,action,failure].join(" "),/\p{Script=Han}/u);
      await ctx.close();
      continue;
    }
    const back=()=>openRail().then(()=>page.click('nav a[href="#/"]'));
    for(let i=0;i<2;i++) {
      await open();
      await page.locator(".mb-empty").waitFor();
      await capture(page,"brief");
      assert.equal(await page.locator("nav").evaluate(n=>n.scrollWidth>n.clientWidth+1),false);
      await back();
    }
    assert.equal(generations.length,0);
    await open();
    await page.getByRole("button",{name:"生成晨报",exact:true}).click();
    if(width===360)await page.clock.pauseAt(new Date(await page.evaluate(()=>Date.now()+5000)));
    await page.getByText("确认生成",{exact:true}).click();
    if(width===360) {
      await page.getByText(/生成结果待核实/).waitFor();
      await back();
      assert.equal(queries.length,0);
      await open();
      await page.clock.resume();
    }
    await page.locator('[data-message-id="page-brief"]').waitFor();
    await page.getByText("晨报已发布到主聊。",{exact:true}).waitFor();
    assert.equal(generations.length,1);
    assert.deepEqual(queries,generations);
    await back();
    await send(main,"请主动再生成一份晨报");
    await main.getByText("主聊晨报",{exact:true}).waitFor();
    await open();
    const issues=page.locator(".mb-issue");
    await issues.nth(1).waitFor({state:"attached"});
    assert.deepEqual(await issues.evaluateAll(rows=>rows.map(r=>r.dataset.messageId)),["main-brief","page-brief"]);
    const link=issues.first().getByText("查看来源 1");
    tasks[0].waiting.waitId="w2";seq++;
    await link.click();
    await page.getByText(/无法打开原任务/).waitFor();
    assert.equal(await side.count(),0);
    tasks[0].waiting.waitId="w1";seq++;
    await link.click();
    await side.waitFor();
    assert.equal(await side.getAttribute("aria-label"),a.title);
    assert.equal(generations.length,1);
    assert.equal(writes.length,2);
    await open();
    await issues.first().waitFor();
    epoch="guest";
    await change("session");
    await page.locator("#email").waitFor();
    assert.equal(await issues.count(),0);
    assert.equal(await page.locator('a[href="#/apps/morning-brief"]').count(),0);
    assert.deepEqual(errors,[]);
    console.log(width,"MB01–03 simulated host PASS, empty twice, original key, newest first, stale rejected, task opened");
    await ctx.close();
    continue;
  }
  await send(main,second);
  const source=i=>main.locator('[data-chat-card-message="msg-'+i+'"]');
  await source(2).waitFor();
  const latest=i=>source(i).locator(".file-chip").filter({hasText:/ · v\d+$/});
  for (const i of [1,2]) assert.equal(await source(i).locator(".file-chip").count(),1,"BP03 upload on msg-"+i);
  await send(main,"闰年二月有几天");
  await main.getByText("闰年二月有 29 天。").waitFor();
  await send(main,"两件各自到哪一步？");
  await main.getByText("两项均在运行，已实收第一版。").waitFor();
  await main.locator("[data-quick-tasks]").click();
  assert.equal(await page.locator(".task-list button").count(),2);
  await page.keyboard.press("Escape");
  assert.deepEqual(tasks.map(t=>t.state),["running","running"]);
  // Deliberately use the same title for both tasks. The source identifies B.
  tasks[1].latest=original;
  post("history",null,"report","深圳首稿",[original]);
  await change();
  await read(latest(2),fixture("D4").data.text);
  await source(2).getByRole("button",{name:"打开任务 · 文档",exact:true}).click();
  const correction="只改深圳攻略，第三天改吃盐田海鲜粥，其余安排不变。";
  await send(side,correction);
  await side.getByText("查询原请求").waitFor();
  assert.equal(writes[4].taskId,b.taskId);
  assert.equal(writes[4].expectedRevision,"1");
  assert.equal(await side.locator("textarea").inputValue(),correction);
  await page.evaluate(()=>window.dispatchEvent(new Event("online")));
  await side.getByText("已排队",{exact:true}).waitFor();
  await side.getByText("修改已受理，等待任务实收。",{exact:true}).waitFor();
  assert.deepEqual(lookups,[{inputId:writes[4].inputId}]);
  assert.equal(await side.locator("textarea").inputValue(),"");
  assert.equal(await latest(2).count(),0);
  assert.equal(await source(2).locator(".file-chip").count(),1);
  tasks[0]={...tasks[0],state:"finished",latest:publishedA};
  post("report-a",null,"report","SQLite 已交付",[publishedA]);
  await change();
  await side.locator(":scope > button").click();
  await main.getByText("SQLite 已交付").waitFor();
  async function read(chip,expected) {
    await chip.click();
    await page.locator(".file-body").getByText(expected,{exact:true}).waitFor();
    await page.keyboard.press("Escape");
    await page.locator("[role=dialog]").waitFor({state:"hidden"});
  }
  await read(latest(1),"MATCH");
  assert.equal(tasks[1].received,"1");
  tasks[1]={...tasks[1],state:"finished",received:"2",latest:revised};
  post("report-b",null,"report","深圳已交付",[revised]);
  seq++;
  // No final pa-changed. The visible-app reconciliation must discover B.
  await page.clock.fastForward(16000);
  await main.getByText("深圳已交付").waitFor();
  for (const i of [1,2]) {
    const chips=source(i).locator(".file-chip");
    assert.equal(await chips.count(),2);
    await read(chips.first(),"原件 "+i);
  }
  assert.deepEqual(uploadReads,originals.map((uploadId,i)=>({messageId:"msg-"+(i+1),uploadId})));
  await read(latest(1),"MATCH");
  await read(latest(2),fixture("D3").data.text);
  await read(main.locator('[data-chat-card-message="history"] .file-chip'),fixture("D4").data.text);
  assert.deepEqual(opened,[original,publishedA,publishedA,revised,original].map(({parentId,assetId})=>({parentId,assetId})));
  assert.equal(writes.length,5);
  assert.equal(new Set(writes.map(w=>w.inputId)).size,5);
  assert.equal((await page.evaluate(()=>Object.fromEntries(window.activeListeners())))["pa-changed"],1);
  await change("session");
  await latest(2).waitFor();
  assert.equal((await page.evaluate(()=>Object.fromEntries(window.activeListeners())))["pa-changed"],1);
  // Same name, different uploads. A forwarded copy must never win over the user.
  post("main-file",null,"user","主聊原件");
  messages.at(-1).uploadIds=["01949000-0000-7000-8000-000000000012"];
  post("task-file",b.taskId,"user","任务原件");
  messages.at(-1).uploadIds=[fixture("F2").data.uploadId];
  post("main-file",b.taskId,"forward","转交资料");
  messages.at(-1).uploadIds=["01949000-0000-7000-8000-000000000012"];
  await change("session");
  await main.getByText("主聊原件").waitFor();
  for (const [index,panel,id] of [[1,side,"task-file"],[0,main,"main-file"],[2,main,"msg-2"]]) {
    if(width<768)await page.locator("[data-mobile-header] button").last().click();
    await page.click('a[href="#/library"]');
    const damaged=page.locator(".library section").nth(3);
    await damaged.getByText(/原件副本不可用/).waitFor();
    assert.equal(await damaged.locator("button.file-chip").count(),0);
    if (index===2) await read(page.locator(".library section").nth(2).locator(".file-chip"),fixture("D4").data.text);
    await page.locator(".library section").nth(index).locator("button").last().click();
    await panel.locator('[data-chat-card-message="'+id+'"]:focus').waitFor();
    if (panel===side) await side.locator(":scope > button").click();
  }
  // Keep a dialog open while the window is hidden. A revoked account must
  // never see that preview, even while the next session read is pending.
  await latest(2).click();
  await page.locator(".file-body").waitFor();
  const visibility=state=>page.evaluate(state=>{
    Object.defineProperty(document,"visibilityState",{configurable:true,value:state});
    document.dispatchEvent(new Event("visibilitychange"));
  },state);
  await visibility("hidden");
  await page.locator(".file-body").waitFor({state:"detached"});
  assert.equal(await page.locator(".message").count(),0);
  assert.equal(await page.locator("[data-profile-trigger]").count(),0);
  epoch="guest";
  await visibility("visible");
  await page.locator("#email").waitFor();
  assert.equal(await page.locator(".file-body").count(),0);
  assert.equal(writes.length,5);
  assert.equal(lookups.length,1);
  assert.equal(opened.length,7);
  assert.deepEqual(opened[5],{parentId:original.parentId,assetId:original.assetId});
  assert.equal(await page.locator(".message").count(),0);
  assert.deepEqual(errors,[]);
  console.log(width,"B2 BP03 simulated port PASS",writes.length,"writes",lookups.length,"readback",uploadReads.length,"original uploads",opened.length,"exact reads including pre-hide dialog");
  await ctx.close();
 }
} finally {await browser.close();await server.close();}
