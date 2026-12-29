import {preview} from "vite";
import {spawn} from "node:child_process";
import {createInterface} from "node:readline";
import {resolve} from "node:path";
import {readdirSync,readFileSync,mkdirSync} from "node:fs";
import {createRequire} from "node:module";
import assert from "node:assert/strict";
const {chromium}=createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const paired=process.argv.includes("--paired");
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
   await page.goto(url+"#/library");
   await page.evaluate(async({bundle,early})=>{
     document.querySelector("#root").hidden=true;
     const {mountIdentity}=await import("/assets/"+bundle);
     const listeners=new Set();
     window.topics=[];
     mountIdentity(document.body.appendChild(document.createElement("div")),{
       listen:async(name,fn)=>{window.topics.push(name);listeners.add(fn);return ()=>listeners.delete(fn)},
       send:async(name,request)=>{
         const {reply,event}=await window.sendToHost(name,request);
         const emit=()=>{if(event)for(const receive of Array.from(listeners))receive(event);};
         if(early)emit();else setTimeout(emit,0);
         return reply;
       },
     });
   },{bundle,early});
   await page.fill("#email","local@example.test");
   await page.click("button[type=submit]");
   await page.fill("#otp","123456");
   await page.click("button[type=submit]");
   await page.getByText("暂无任务").waitFor();
   assert.equal(await page.locator('a[href="#/library"]').count(),0);
   await page.click('a[href="#/usage"]');
   await page.getByText("0",{exact:true}).waitFor();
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
   assert.deepEqual(await page.evaluate(()=>[...new Set(window.topics)]),["pa-changed"]);
   assert.deepEqual(issues,[]);
   assert.equal(new Set(history.map(r=>r.name)).size,7);
   await port.finish();
   console.log(early?"early":"late",paired?"Windows PaIpc":"synthetic","PASS 7 commands, denied cleanup, 2 null-epoch reads, 1 explicit retry");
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
  return {name,epoch:request.epoch,next:reply.data?.epoch,code:reply.error?.code,stored};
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
