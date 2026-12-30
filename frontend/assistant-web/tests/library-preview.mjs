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
      case "pa_messages_get":reply={items:[],nextCursor:null};break;
      case "pa_library_get":
        queries.push(body.query);
        reply={items:body.query?[]:versions.map(({ref})=>({kind:"output",messageId:ref.parentId,ref})),nextCursor:null};
        break;
      case "pa_asset_open":
        opened.push(body);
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
  for(const {ref,text} of versions) {
    const chip=page.locator(".library").getByRole("button",{name:ref.name+" · v"+ref.revision,exact:true});
    await chip.focus();
    await page.keyboard.press("Enter");
    const dialog=page.getByRole("dialog",{name:ref.name,exact:true});
    await dialog.getByText(text,{exact:true}).waitFor();
    await dialog.getByText("v"+ref.revision,{exact:true}).waitFor();
    if(ref.revision==="1") await page.keyboard.press("Escape");
    else await dialog.getByRole("button").click();
    await dialog.waitFor({state:"hidden"});
    returned.push(await chip.evaluate(node=>document.activeElement===node));
  }
  await page.setViewportSize({width:360,height:800});
  const library=page.locator(".library");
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
  await library.locator(".file-chip").nth(1).waitFor();
  assert.deepEqual(queries,[null,"无匹配",null]);
  assert.deepEqual(errors,[]);
  assert.deepEqual(opened,versions.map(({ref:{parentId,assetId}})=>({parentId,assetId})));
  assert.deepEqual(returned,[true,true],"Each closed preview must return focus to its exact version");
  console.log("LIB01 same-name v2 and historical v1 exact reads, content, revision, focus, mobile search and empty state PASS");
} finally {
  await browser.close();
  await server?.close();
}
