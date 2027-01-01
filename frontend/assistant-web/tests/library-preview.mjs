import assert from "node:assert/strict";
import {readFileSync,readdirSync} from "node:fs";
import {createRequire} from "node:module";
import {resolve} from "node:path";
import {preview} from "vite";

// Run after build:workspace-preview. Only the isolated browser port sees fixtures.
const {chromium}=createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT||"playwright-core");
const root=resolve(".scratch/workspace-preview");
const bundle=readdirSync(root+"/assets").find(file=>/^workspace-.*\.js$/.test(file));
assert(bundle);
const cases=JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
const data=id=>cases.find(item=>item.caseId===id).response.data;
const versions=[data("D3"),data("D4")];
assert.equal(versions[0].ref.name,versions[1].ref.name);
const browser=await chromium.launch({executablePath:process.env.B1_HEADLESS,headless:true});
let server;
try {
  server=await preview({configFile:false,root:resolve(".scratch"),build:{outDir:root},
    preview:{host:"127.0.0.1",port:1437}});
  const url=server.resolvedUrls.local[0];
  const page=await browser.newPage({locale:"zh-CN"});
  page.setDefaultTimeout(8000);
  const errors=[],opened=[],returned=[],queries=[];
  let failPage=true,failOpen;
  const messages=[
    ["m-b1","user","原委托",[]],
    ["history","report","历史首稿",[versions[1].ref]],
    ["revision","report","修订消息",[versions[0].ref]],
  ].map(([messageId,origin,text,assets],i)=>({messageId,origin,text,assets,taskId:null,
    createdAt:new Date(Date.UTC(2026,0,1,0,0,i)).toISOString(),turnId:null,replyTo:null,uploadIds:[]}));
  page.on("pageerror",e=>errors.push(e.message));
  await page.route("**/*",r=>{
    if(new URL(r.request().url()).origin===new URL(url).origin)return r.continue();
    errors.push(r.request().url());
    return r.abort();
  });
  await page.exposeFunction("host",async(name,{v,requestId,epoch,body})=>{
    let reply;
    switch(name) {
      case "pa_session_get":reply=data("A1");break;
      case "pa_capabilities_get":reply={...data("M1"),taskId:body.taskId};break;
      case "pa_usage_get":reply=data("U1");break;
      case "pa_snapshot_get":reply=data("D2");break;
      case "pa_messages_get":reply={items:body.taskId==="task-b"
        ? [{...messages[2],messageId:"task-report",taskId:"task-b",replyTo:"m-b2"}]
        : body.taskId?[]:messages.slice().reverse(),nextCursor:null};break;
      case "pa_library_get":
        queries.push(body);
        if(body.cursor && failPage){failPage=false;throw Error("offline");}
        const {ref}=versions[body.cursor?1:0];
        reply={items:body.query?[]:[{kind:"output",messageId:body.cursor?"history":"revision",ref}],
          nextCursor:body.query || body.cursor?null:"older"};
        break;
      case "pa_asset_open":
        opened.push(body);
        if(failOpen==="missing")return {...cases.find(c=>c.caseId==="D5").response,v,requestId,epoch};
        if(failOpen==="offline")throw Error("offline");
        reply=versions.find(({ref})=>ref.assetId===body.assetId && ref.parentId===body.parentId);
        break;
      default:errors.push(name);throw Error(name);
    }
    return {v,requestId,epoch,ok:true,data:reply};
  });
  await page.goto(url+"#/library");
  await page.evaluate(async entry=>{
    document.querySelector("#root").remove();
    const {mount}=await import("/assets/"+entry);
    mount(document.body.appendChild(document.createElement("div")),{send:window.host,listen:async()=>()=>{}});
  },bundle);
  const library=page.locator(".library");
  const more=library.getByRole("button",{name:"更多文件"});
  await more.click();
  await library.getByRole("button",{name:"重新读取消息"}).click();
  const chipFor=ref=>library.getByRole("button",{name:ref.name+" · v"+ref.revision,exact:true});
  await chipFor(versions[1].ref).waitFor();
  const layout = library.locator("[data-library-layout]");
  assert.equal(await layout.count(), 1, "library view switch");
  await layout.getByRole("radio").nth(1).click();
  assert.equal(await library.locator("[data-file-grid] section").count(), 2);
  assert.equal(opened.length, 0, "switching layout does not read a file");
  async function read(chip,{ref,text}) {
    await chip.focus();
    await page.keyboard.press("Enter");
    const dialog=page.getByRole("dialog",{name:ref.name,exact:true});
    assert.equal(await dialog.locator("[data-file-detail]").count(), 1);
    await dialog.getByText(text,{exact:true}).waitFor();
    await dialog.getByText("v"+ref.revision,{exact:true}).waitFor();
    if(ref.revision==="1") await page.keyboard.press("Escape");
    else await dialog.getByRole("button").click();
    await dialog.waitFor({state:"hidden"});
    returned.push(await chip.evaluate(node=>document.activeElement===node));
  }
  for(const version of versions)await read(chipFor(version.ref),version);
  await layout.getByRole("radio").first().click();
  const splitter = library.getByRole("separator");
  const before = Number(await splitter.getAttribute("aria-valuenow"));
  await splitter.press("ArrowRight");
  assert.ok(Number(await splitter.getAttribute("aria-valuenow")) > before);
  const handle = await splitter.boundingBox();
  const centerX = handle.x + handle.width/2, centerY = handle.y + handle.height/2;
  await page.mouse.move(centerX,centerY);
  await page.mouse.down();
  await page.mouse.move(centerX-100,centerY,{steps:5});
  await page.mouse.up();
  assert.ok(Number(await splitter.getAttribute("aria-valuenow")) < before);
  assert.equal(opened.length, versions.length, "resizing must not read files");
  const old=chipFor(versions[1].ref);
  for(const [failure,label] of [["missing","未找到文件"],["offline","暂时无法读取文件"]]){
    failOpen=failure;
    await old.click();
    await page.getByRole("alert").filter({hasText:label}).waitFor();
    await page.keyboard.press("Escape");
    await page.getByRole("dialog").waitFor({state:"hidden"});
    assert(await old.evaluate(node=>document.activeElement===node));
  }
  failOpen=undefined;
  await page.setViewportSize({width:360,height:800});
  const input=library.getByRole("searchbox");
  await input.fill("  无匹配  ");
  await input.press("Enter");
  await library.getByText("暂无匹配文件",{exact:true}).waitFor();
  assert.equal(await library.getByRole("status").count(),1,"An empty query result must be announced");
  assert.equal(await library.locator(".file-chip").count(),0);
  assert.equal(await library.getByRole("search").count(),1);
  assert.equal(await library.evaluate(node=>node.scrollWidth<=node.clientWidth),true);
  await input.fill("");
  await library.locator("button[type=submit]").click();
  await more.click();
  await old.waitFor();
  assert.deepEqual(queries.map(q=>[q.query,q.cursor]),[[null,null],[null,"older"],[null,"older"],["无匹配",null],[null,null],[null,"older"]]);
  await page.setViewportSize({width:1280,height:800});
  await library.getByRole("button",{name:"回原委托"}).last().click();
  for(const [message,index] of [["m-b1",0],["revision",0],["history",1]]) {
    await read(page.locator('[data-chat-card-message="'+message+'"] .file-chip'),versions[index]);
  }
  await page.locator('[data-chat-card-message="m-b1"] [data-task-link="task-b"]').click();
  await page.getByText("修订消息",{exact:true}).last().waitFor();
  await read(page.locator('[data-chat-card-message="task-report"] .file-chip'),versions[0]);
  assert.deepEqual(errors,[]);
  assert.deepEqual(opened,[0,1,1,1,0,0,1,0].map(i=>{const {parentId,assetId}=versions[i].ref;return {parentId,assetId};}));
  assert.deepEqual(returned,[true,true,true,true,true,true],"Each closed preview must return focus to its exact version");
  console.log("LIB01 same-name v2 and historical v1 exact reads, content, revision, focus, mobile search and empty state PASS");
} finally {
  await browser.close();
  await server?.close();
}
