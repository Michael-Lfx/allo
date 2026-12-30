import {preview} from "vite";
import {spawn} from "node:child_process";
import {createInterface} from "node:readline";
import {resolve} from "node:path";
import {readdirSync,readFileSync,mkdirSync} from "node:fs";
import {createRequire} from "node:module";
import assert from "node:assert/strict";
const {chromium}=createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const workspace=process.argv.includes("--workspace");
const paired=workspace || process.argv.includes("--paired");
if (paired && (!process.env.B1_SESSION_PORT || process.platform!=="win32"))
  throw Error("Windows paired run requires the isolated cleanup_port test executable in B1_SESSION_PORT");
const out=resolve(".scratch/identity",new Date().toISOString().replaceAll(":","-"));
mkdirSync(out,{recursive:true});
const root=resolve(".scratch/workspace-preview");
const bundle=readdirSync(root+"/assets").find(file=>/^workspace-.*\.js$/.test(file));
const server=await preview({configFile:false,root:resolve(".scratch"),build:{outDir:root},preview:{host:"127.0.0.1",port:1424}});
const url=server.resolvedUrls.local[0];
const browser=await chromium.launch({executablePath:process.env.B1_HEADLESS,headless:true});
try {
for(const early of [true,false]){
 const ctx=await browser.newContext({locale:"zh-CN",viewport:{width:early?360:1280,height:820}});
 const page=await ctx.newPage();
 const issues=[];
 page.on("pageerror",error=>{issues.push(error.message);console.error(error.message)});
 page.setDefaultTimeout(8000);
 await page.route("**/*",route=>{
    if(new URL(route.request().url()).origin===new URL(url).origin)return route.continue();
    issues.push("external");return route.abort();
 });
 const port=paired?windowsPort():simulatedPort();
 const {history}=port;
 try {
   await page.exposeFunction("sendToHost",port.send);
   await page.goto(url+(workspace?"#/":"#/library"));
   await page.evaluate(async({bundle,early,workspace})=>{
     document.querySelector("#root").hidden=true;
     const module=await import("/assets/"+bundle);
     const render=workspace?module.mount:module.mountIdentity;
     const listeners=new Set();
     window.topics=[];
     render(document.body.appendChild(document.createElement("div")),{
       listen:async(name,fn)=>{window.topics.push(name);if(name==="pa-changed")listeners.add(fn);return ()=>listeners.delete(fn)},
       send:async(name,request)=>{
         const {reply,event}=await window.sendToHost(name,request);
         const emit=()=>{if(event)for(const receive of Array.from(listeners))receive(event);};
         if(early)emit();else setTimeout(emit,0);
         return reply;
       },
     });
   },{bundle,early,workspace});
   await page.fill("#email","local@example.test");
   await page.click("button[type=submit]");
   await page.fill("#otp","123456");
   await page.click("button[type=submit]");
   if (workspace) await verifyWorkspace(page,history);
   else {
     await page.getByText("暂无任务").waitFor();
     assert.equal(await page.locator('a[href="#/library"]').count(),0);
     assert.equal(await page.locator('a[href="#/apps/morning-brief"]').count(),0);
   }
   await page.click('a[href="#/usage"]');
   await page.getByText("0",{exact:true}).waitFor();
   if(workspace){
     for(const [label,period] of [["近 14 天","days14"],["全部时间","all"]]){
       await page.getByRole("button",{name:label,exact:true}).click();
       await page.locator(".usage-dashboard progress").waitFor({state:"detached"});
       const receipt=history.filter(r=>r.name==="pa_usage_get").at(-1);
       assert.equal(receipt.period,period);
       assert.equal(receipt.echo,period);
       assert.equal(await page.locator(".usage-cards output").innerText(),"0");
       assert.equal(await page.locator(".usage-cards strong").first().innerText(),"—");
     }
     await page.getByRole("button",{name:"本月",exact:true}).click();
   } else assert.equal(await page.getByRole("button",{name:"近 14 天"}).count(),0);
   await page.click(".account-link");
   await page.locator("footer button").first().click();
   const retry=page.getByText("重试退出清理",{exact:true});
   await retry.waitFor();
   assert.equal(await page.locator(".workspace").count(),0);
   assert.equal(history.at(-2).code,"UNAVAILABLE");
   assert.equal(history.at(-2).stored,true);
   assert.equal(history.at(-1).epoch,null);
   await page.screenshot({path:out+"/cleanup-"+early+".png"});
   await retry.click();
   await page.locator("#email").waitFor();
   assert.deepEqual(history.slice(-4).map(r=>r.name),["pa_logout","pa_session_get","pa_session_get","pa_logout"]);
   assert.equal(history.at(-2).epoch,null);
   assert.equal(history.at(-1).epoch,history.at(-3).next);
   assert.notEqual(history.at(-1).epoch,history.at(-4).epoch);
   assert.equal(history.at(-1).stored,false);
   assert.deepEqual(await page.evaluate(()=>[...new Set(window.topics)].sort()),workspace?["pa-changed","pa-selected","pa-text"]:["pa-changed"]);
   assert.deepEqual(issues,[]);
   assert.equal(new Set(history.map(r=>r.name)).size,workspace?17:7);
   await port.finish();
   console.log(early?"early":"late",paired?"Windows PaIpc":"synthetic",workspace?17:7,"commands PASS, denied cleanup, 2 null-epoch reads, 1 explicit retry");
 } finally {await ctx.close();port.close();}
}
} finally {await browser.close();await server.close();}

// The Windows adapter is a separate test process. A missing executable or
// a failed pairing must never be silently replaced with synthetic evidence.
function windowsPort(){
  const child=spawn(process.env.B1_SESSION_PORT,["--exact","cleanup_port","--nocapture"],{stdio:["pipe","pipe","inherit"]});
  const exited=new Promise((resolve,reject)=>{
    child.once("error",reject);
    child.once("exit",resolve);
  });
  const pending=[],history=[];
  createInterface({input:child.stdout}).on("line",line=>{
    if(!line.startsWith("paired="))return;
    const row=JSON.parse(line.slice(7));
    const next=pending.shift();
    assert.equal(next.request.requestId,row.reply.requestId);
    history.push(record(next.name,next.request,row));
    next.resolve(row);
  });
  return {
    history,
    send(name,request){
      return new Promise(resolve=>{
        pending.push({resolve,name,request});
        child.stdin.write(JSON.stringify([name,request])+"\n");
      });
    },
    async finish(){child.stdin.end("end\n");assert.equal(await exited,0);},
    close(){child.kill();},
  };
}
function record(name,request,{reply,stored}) {
  return {name,period:request.body?.period,echo:reply.data?.period,epoch:request.epoch,next:reply.data?.epoch,code:reply.error?.code,stored};
}
function simulatedPort(){
  const cases=JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
  const data=id=>structuredClone(cases.find(c=>c.caseId===id).response.data);
  const history=[];
  let session=data("L3"),stored=false,denied=false;
  return {history,send(name,{v,epoch,requestId,body}){
    if(name!=="pa_session_get")assert.equal(epoch,session.epoch);
    const reply={v,epoch,requestId,ok:true};
    let event;
    switch(name){
      case "pa_session_get":reply.data=session;break;
      case "pa_login_begin":reply.data=data("L1");break;
      case "pa_login_finish":session=data("L2");stored=true;reply.data=session;break;
      case "pa_snapshot_get":reply.data={seq:"1",mainChatId:"main",tasks:[],nextCursor:null};break;
      case "pa_capabilities_get":reply.data={...data("M1"),taskId:body.taskId};break;
      case "pa_usage_get":reply.data=data("U1");break;
      case "pa_logout":
        if (!denied){
          denied=true;
          session={...data("L3"),epoch:"waiting-cleanup"};
          reply.ok=false;
          reply.error={code:"UNAVAILABLE",messageKey:"pa.error.unavailable",scope:"session",inputId:null,
            taskId:null,revision:null,intake:"notApplicable",action:"none"};
        } else {
          stored=false;
          session={...data("L3"),epoch:"cleared"};
          reply.data=session;
        }
        break;
      default:throw Error("Unexpected P1 invocation");
    }
    if(name==="pa_login_finish" || name==="pa_logout")
      event={v,epoch,kind:"session",seq:"0",taskId:null,turnId:null};
    const row={reply,event,stored};
    history.push(record(name,{epoch},row));
    return row;
  },finish(){assert(denied && !stored);},close(){}};
}

async function verifyWorkspace(page,history) {
   const main=page.locator(".chat-page");
   await main.locator(".task-list button").nth(1).waitFor();
   const original=main.locator(".message[data-origin=user]").filter({hasText:"深圳行程"});
   await original.locator(".open-source-task").waitFor();
   await original.locator(".file-chip").click();
   await page.locator(".file-body").getByText(/第三天盐田海鲜粥/).waitFor();
   assert.equal(await page.locator(".file-body script,iframe").count(),0);
   assert(!((await page.locator(".file-body").innerText()).includes("hidden()")));
   await page.keyboard.press("Escape");
   await original.locator(".open-source-task").click();
   await page.locator("aside .message[data-origin=forward]").first().waitFor();
   assert.equal(await page.locator("aside .file-chip,aside .open-source-task").count(),0);
   await page.click("aside > button");
   await main.locator(".composer button[type=button]").click();
   await main.locator(".pending-files>div").waitFor();
   await main.locator(".pending-files button").first().click();
   await main.locator(".pending-files button").last().click();
   await main.locator(".pending-files>div").waitFor({state:"detached"});
   await page.click('a[href="#/library"]');
   await page.locator(".library .file-chip").nth(1).waitFor();
   await page.locator(".library .file-chip").filter({hasText:"fts5.md"}).click();
   await page.locator(".file-body").getByText(/SQLite 正文/).waitFor();
   await page.keyboard.press("Escape");
   await page.locator(".library .file-chip").filter({hasText:"seed.md"}).click();
   await page.locator(".file-body").getByText("Synthetic attachment").waitFor();
   await page.keyboard.press("Escape");
   await page.locator(".library section").filter({hasText:"seed.md"}).getByRole("button",{name:"回原消息"}).click();
   await main.locator(".message[data-origin=user]:focus").filter({hasText:"SQLite A"}).waitFor();
   assert.equal(history.filter(r=>r.name==="pa_input_submit").length,0);
   await main.locator("textarea").fill("本地占用反例");
   assert.equal(await main.locator('button[type=submit]').isEnabled(),false);
   await main.locator(".message[data-origin=user]").filter({hasText:"受控询问"}).locator(".open-source-task").click();
   await page.locator("aside").getByRole("button",{name:"暂停",exact:true}).click();
   await page.locator("aside").getByText("查询原请求").click();
   await page.locator("aside").getByText("查询原请求").waitFor();
   assert.equal(history.filter(r=>r.name==="pa_input_submit").length,1);
   assert.equal(history.filter(r=>r.name==="pa_input_get").length,1);
}
