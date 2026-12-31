// Auth, capabilities and the shell balance are isolated fixtures. The app talks
// to the locked Rust test processes, including real task and Main IPC in source mode.
import assert from "node:assert/strict";
import {spawn,execFileSync} from "node:child_process";
import {createInterface} from "node:readline";
import {createRequire} from "node:module";
import {readFileSync,readdirSync} from "node:fs";
import {resolve} from "node:path";
import {preview} from "vite";

const {chromium}=createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT||"playwright-core");
const root=resolve(".scratch/workspace-preview");
const bundle=readdirSync(root+"/assets").find(file=>/^workspace-.*\.js$/.test(file));
assert(bundle);
const cases=JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
const fixture=id=>structuredClone(cases.find(c=>c.caseId===id).response.data);
const build=execFileSync("cargo",["test","--locked","-p","flowy-pa-client","--lib","--no-run",
  "--message-format=json"],{encoding:"utf8",maxBuffer:64*1024*1024});
const exe=build.trim().split(/\r?\n/).map(s=>JSON.parse(s))
  .find(row=>row.target?.name==="flowy_pa_client" && row.executable)?.executable;
assert(exe);

async function check(mode,browser,url) {
  const billing=["payer","different"].includes(mode);
  const test=billing?"gateway::billing_tests::brief::ipc::usage_window":"workspace::tests::actions::window::application_window";
  const child=spawn(exe,["--ignored","--exact",test,"--nocapture"],{
    env:{...process.env,FLOWY_APP_TEST_MODE:mode},stdio:["pipe","pipe","inherit"]});
  const exit=new Promise((done,fail)=>{child.once("error",fail);child.once("exit",done);});
  const lines=createInterface({input:child.stdout})[Symbol.asyncIterator]();
  async function frame(){
    for(;;) {
      const {done,value}=await lines.next();
      if(done)throw Error("Rust driver stopped before reply");
      if(value.startsWith("app_frame="))return JSON.parse(value.slice(10));
    }
  }
  const write=(command,request)=>child.stdin.write(JSON.stringify({command,request})+"\n");
  let queue=Promise.resolve();
  function send(command,request){
    queue=queue.then(()=>{write(command,request);return frame();});
    return queue;
  }
  const width=mode==="payer"?360:1280;
  const page=await browser.newPage({locale:"zh-CN",viewport:{width,height:840}});
  const errors=[],writes=[],lookups=[],usage=[];
  page.on("pageerror",e=>errors.push(e.message));
  page.setDefaultTimeout(10000);
  await page.route("**/*",route=>new URL(route.request().url()).origin===new URL(url).origin
    ?route.continue():(errors.push("external"),route.abort()));
  try {
    const {epoch}=await frame();
    assert(epoch);
    await page.exposeFunction("host",async(command,request)=>{
      const {v,requestId,body}=request;
      let data;
      if(command==="pa_session_get")data={...fixture("A1"),epoch};
      else if(command==="pa_capabilities_get")data={...fixture("M1"),taskId:body.taskId};
      else if(command==="pa_usage_get" && !body.briefMessageId)data=fixture("U1");
      else if(billing && command==="pa_snapshot_get")data={mainChatId:"main",seq:"1",tasks:[],nextCursor:null};
      else if(billing && command==="pa_messages_get")data={items:[],nextCursor:null};
      else {
        assert.equal(request.epoch,epoch);
        const reply=await send(command,request);
        assert.equal(reply.requestId,requestId);
        if(command==="pa_brief_generate"){
          assert(reply.ok);
          writes.push(body.inputId);
          throw Error("drop after Rust accepted");
        }
        if(command==="pa_brief_get")lookups.push(body.inputId);
        if(command==="pa_usage_get")usage.push(body);
        return reply;
      }
      return {v,requestId,epoch:request.epoch,ok:true,data};
    });
    await page.goto(url);
    await page.evaluate(async file=>{
      document.querySelector("#root").hidden=true;
      const {mount}=await import("/assets/"+file);
      mount(document.body.appendChild(document.createElement("div")),{send:window.host,listen:async()=>()=>{}});
    },bundle);
    const openRail=async()=>{
      if(width<768)await page.locator("[data-mobile-header] button").last().click();
    };
    const open=async()=>{
      await openRail();
      assert.equal(await page.locator('nav a[href="#/apps/morning-brief"]').count(),0);
      await page.click('nav a[href="#/apps"]');
      await page.click('[data-apps-index] a[href="#/apps/morning-brief"]');
    };
    const back=()=>openRail().then(()=>page.click('nav a[href="#/"]'));
    const items=page.locator(".mb-issue");
    await open();
    if(billing){
      await items.nth(1).waitFor({state:"attached"});
      const amounts=[];
      for(const item of await items.all()){
        if(!await item.evaluate(n=>n.open))await item.locator("summary").click();
        await item.getByText("查看用量").click();
        if(mode==="different")await item.getByText(/暂无可核实的调用记录/).waitFor();
        else {
          await item.getByText("已核 1 次",{exact:true}).waitFor();
          amounts.push(await item.locator("dd").first().innerText());
        }
        assert.equal(usage.at(-1).briefMessageId,await item.getAttribute("data-message-id"));
      }
      assert.equal(usage.length,2);
      assert.deepEqual(amounts.sort(),mode==="payer"?["已核 11 积分","已核 4 积分"]:[]);
    } else {
      await page.locator(".mb-empty").waitFor();
      await back();
      await open();
      await page.locator(".mb-empty").waitFor();
      assert.deepEqual((await send("stats")).operations,[]);
      if(mode==="source"){
        await page.getByRole("button",{name:"生成晨报",exact:true}).click();
        await page.getByText("确认生成",{exact:true}).click();
        await items.first().waitFor();
        const original=await items.first().getAttribute("data-message-id");
        assert.equal(writes.length,1);
        assert(lookups.length && lookups.every(key=>key===writes[0]));
        await back();
        await page.fill(".chat-page textarea","总结今天还要我处理的事");
        await page.click(".chat-page button[type=submit]");
        for(let i=0;i<80;i++){
          // An operation is recorded before publication. Only navigate after
          // both published messages can actually be read through Rust IPC.
          const history=await send("pa_brief_history",{v:1,epoch,requestId:crypto.randomUUID(),body:{cursor:null}});
          if(history.data?.items.length===2)break;
          if(i===79) {
            const stats=await send("stats");
            assert.fail(JSON.stringify({operations:stats.operations.length,mainAttempts:stats.mainAttempts,
              work:stats.privateWork.length,tools:stats.tools.map(t=>t.error)}));
          }
          await new Promise(done=>setTimeout(done,100));
        }
        await open();
        await items.nth(1).waitFor({state:"attached"});
        assert.equal(await items.nth(1).getAttribute("data-message-id"),original);
        assert.notEqual(await items.first().getAttribute("data-message-id"),original);
        await items.first().getByText("查看来源 1").click();
        await page.locator("aside.task-workspace").waitFor();
        const stats=await send("stats");
        assert.equal(stats.operations.length,2);
        assert.equal(stats.gatewayRequests,0);
      }
    }
    assert.deepEqual(errors,[]);
    write("finish");
    child.stdin.end();
    assert.equal(await exit,0);
    console.log("Rust controlled app",mode,"PASS",writes.length,"page writes",lookups.length,"lookups",usage.length,"billing reads");
  } finally {child.kill();await page.close();}
}
const browser=await chromium.launch({executablePath:process.env.B1_HEADLESS,headless:true});
const server=await preview({configFile:false,root:resolve(".scratch"),build:{outDir:root},preview:{host:"127.0.0.1",port:1425}});
try {
  for(const mode of ["empty","source","payer","different"])await check(mode,browser,server.resolvedUrls.local[0]);
} finally {await browser.close();await server.close();}
