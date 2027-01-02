import {assetPreview} from "../src/mount";
import {compareRevisions} from "../src/library/browser/BrowserPanel";
import type {SessionController} from "../src/assistant-api/session";
import {expect,test} from "bun:test";
import {readFileSync} from "node:fs";
import {decode} from "../src/assistant-api/decode";
import {checkSource} from "../../checks/boundaries";
import {FileStore} from "../src/assistant-api/files";
import type {Port} from "@flowy/desktop-bridge";

const cases = JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
const sample=(id:string)=>structuredClone(cases.find((c:{caseId:string})=>c.caseId===id));
function setup() {
  const replies:Record<string,(body:Record<string,unknown>)=>unknown>={
    pa_upload_select:()=>sample("F1").response.data,
    pa_upload_accept:({uploadId})=>({...sample("F2").response.data,uploadId}),
    pa_upload_cancel:({uploadId})=>({...sample("F4").response.data,uploadId}),
  };
  const calls:string[]=[];
  const port:Port={listen:async()=>()=>{},send:async(name,{requestId,epoch,body})=>{
    calls.push(name);
    const data=await replies[name](body);
    if (data && typeof data==="object" && "error" in data)
      return {v:1,requestId,epoch,ok:false,error:data.error};
    return {v:1,requestId,epoch,ok:true,data};
  }};
  return {files:new FileStore(port,"e1",()=>{}),replies,calls,port};
}
test("AT01 a native selection survives focus revalidation exactly once on its original task",async()=>{
  const {files,replies,calls,port}=setup();
  let finish!:(data:unknown)=>void;
  replies.pa_upload_select=()=>new Promise(resolve=>finish=resolve);
  const pick=files.pick("task-b","picker");
  const saved=files.checkpoint();
  files.close();
  const next=new FileStore(port,"e1",()=>{});
  const restore=next.restore(saved);
  const again=next.checkpoint();
  next.close();
  const last=new FileStore(port,"e1",()=>{});
  const resumed=last.restore(again);
  finish(sample("F1").response.data);
  await Promise.all([pick,restore,resumed]);
  expect(calls).toEqual(["pa_upload_select","pa_upload_accept","pa_upload_accept"]);
  expect(last.pending("task-b").map(d=>d.state)).toEqual(["accepted","accepted"]);
  expect(last.pending(null)).toHaveLength(0);
  expect(next.pending("task-b")).toHaveLength(0);
});

test("AT01 a closed epoch cannot hand a late selection to a replacement identity",async()=>{
  const {files,calls,port}=setup();
  const pick=files.pick(null,"paste");
  const saved=files.checkpoint();
  files.close();
  const next=new FileStore(port,"e2",()=>{});
  await Promise.all([pick,next.restore(saved)]);
  expect(calls).toEqual(["pa_upload_select"]);
  expect(next.pending(null)).toHaveLength(0);
});

test("AT01 native drops use the host position without a preceding DOM drag",async()=>{
  const {files,port,calls}=setup();
  let send!:(raw:unknown)=>void;
  port.listen=async(_,callback)=>{send=callback;return ()=>{};};
  let target="task-b";
  await files.listen(position=>position?.x===32 && position.y===64?target:undefined);
  const event={v:1,epoch:"e1",dropId:"first",...sample("F1").response.data};
  const start={...event,selections:[],position:{x:32,y:64}};
  send({...start,epoch:"stale"});
  send({...start,position:{x:"32",y:64}});
  send(event);
  expect(calls).toHaveLength(0);
  send(start);
  send({...event,dropId:"other"});
  target="task-a";
  send(event);
  target="task-b";
  send(event);
  send(start);
  expect(calls).toHaveLength(0);
  send(event);
  send(event);
  expect(files.pending("task-b")).toHaveLength(2);
  expect(calls).toEqual(["pa_upload_accept","pa_upload_accept"]);
});
test("AT02-LATE cancelled upload stays cancelled despite late parse, equal names are distinct",async()=>{
  const {files,replies}=setup();
  await files.pick(null,"picker");
  const rows=files.pending(null);
  expect(rows).toHaveLength(2);
  const [a,b]=rows;
  expect(a.uploadId).not.toBe(b.uploadId);
  expect(a.name).toBe(b.name);
  let finish!:(v:unknown)=>void;
  replies.pa_upload_get=()=>new Promise(resolve=>finish=resolve);
  const read=files.check(a.uploadId);
  await files.cancel(a.uploadId);
  finish({...sample("F3").response.data,uploadId:a.uploadId});
  await read;
  expect(files.pending(null).map(r=>r.uploadId)).toEqual([b.uploadId]);
  expect(files.pending("task-b")).toHaveLength(0);
});
test("F1–8 and D1–5 match the original file and version contracts",()=>{
  for(const id of ["F1","F2","F3","F4","F5","F6","F7","F8","D1","D2","D3","D4","D5"]) {
    const {command,response}=sample(id);
    expect(decode(command,response)).toEqual(response);
  }
});
test("AT02 2 MiB uses UTF-8 bytes",()=>{
  const {command,response}=sample("D3");
  response.data.text="字".repeat(699050)+"ab";
  expect(()=>decode(command,response)).not.toThrow();
  response.data.text+="c";
  expect(()=>decode(command,response)).toThrow();
});
test("HTML parsing is scoped to the document reader",()=>{
  for(const layer of ["design-system","desktop-bridge","assistant-web"] as const)
    expect(()=>checkSource(layer,"page.ts",'import "parse5"')).toThrow();
  checkSource("assistant-web","reader/static.ts",'import "parse5"');
});

import { table, staticHtml, format } from "../src/reader/static";
test("FS01 passive reader removes active subtrees, navigation and network",()=>{
  const doc=staticHtml('<meta http-equiv=refresh content="0;url=https://bad"><script>alert(1)</script><svg onload="bad()"></svg><img src="https://bad"><p style="background:url(x)">A &amp; &lt;script&gt;</p><a href="https://bad">B</a>');
  expect(doc).toBe('<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; style-src \'unsafe-inline\'; img-src data:; font-src data:;"><p>A &amp; &lt;script&gt;</p>B');
  expect(format("x.png","")).toBe("image");
  expect(format("x.xlsx","")).toBe("unsupported");
});
test("CSV and TSV preserve multiline strings, quotes, empty columns and literal formulas",()=>{
  expect(table('a,"b,c","""x"""\r\n"1\n2",=A1,\n',",")).toEqual([["a","b,c",'"x"'],["1\n2","=A1",""]]);
  expect(table("x\t\ty","\t")).toEqual([["x","","y"]]);
  expect(()=>table('"unfinished',",")).toThrow();
  expect(()=>table(",".repeat(50000),",")).toThrow();
});
test("LIB exact version mismatch fails closed, late read cannot cover newer choice",async()=>{
  const {files,replies}=setup();
  const a=sample("D3").response.data,b=sample("D4").response.data;
  replies.pa_asset_open=()=>b;
  await files.open(a.ref);
  expect(files.view.readError).toBe("ASSET_CHANGED");
  expect(files.view.reading).toBeUndefined();
  let finish!:(v:unknown)=>void;
  replies.pa_asset_open=()=>new Promise(resolve=>finish=resolve);
  const first=files.open(a.ref);
  replies.pa_asset_open=()=>b;
  await files.open(b.ref);
  finish(a);
  await first;
  expect(files.view.reading?.revision).toBe(b.ref.revision);
  files.close();
  expect(files.view.reading).toBeUndefined();
});


test("Only accepted drafts from the exact target are sendable",async()=>{
  const {files,replies}=setup();
  await files.pick("b","picker");
  const ids=files.pending("b").map(d=>d.uploadId);
  expect(files.ready("b",ids)).toBe(true);
  expect(files.ready(null,ids)).toBe(false);
  expect(files.ready("b",[ids[0],ids[0]])).toBe(false);
  replies.pa_upload_get=({uploadId})=>({...sample("F2").response.data,state:"receiving",uploadId});
  await files.check(ids[0]);
  expect(files.ready("b",ids)).toBe(false);
});

test("LIB01 exact historical bytes, wrong parent and paged names use read commands only",async()=>{
  const {files,replies,calls}=setup();
  const a=sample("D2").response.data.tasks[0].latest;
  const b1=sample("D4").response.data,b2=sample("D3").response.data;
  const page=[b1,b2].map(({ref})=>({kind:"output",messageId:ref.parentId,ref}));
  replies.pa_library_get=({cursor,query})=>query==="shenzhen"?
    {items:[page[cursor?1:0]],nextCursor:cursor?null:"more"}:{items:[],nextCursor:null};
  await files.search("shenzhen");
  await files.search("shenzhen",true);
  expect(files.view.items.map(i=>i.ref.name)).toEqual(["shenzhen.html","shenzhen.html"]);
  replies.pa_asset_open=({parentId,assetId})=>[b1,b2,{ref:a,text:"A"}].find(item=>
    item.ref.assetId===assetId && item.ref.parentId===parentId);
  for (const item of [b2,{ref:a,text:"A"},b2,b1,b1,b2]) {
    await files.open(item.ref);
    expect(files.view.reading?.text).toBe(item.text);
  }
  replies.pa_asset_open=()=>sample("D5").response;
  await files.open({...b1.ref,parentId:"wrong"});
  expect(files.view.readError).toBe("NOT_FOUND");
  expect(files.view.reading).toBeUndefined();
  expect(calls).toEqual(["pa_library_get","pa_library_get",...Array(7).fill("pa_asset_open")]);
});
test("LIB pagination cursor expiry resets instead of concatenating stale results",async()=>{
  const {files,replies}=setup();
  let n=0;
  replies.pa_library_get=()=>++n===2?{...sample("D5").response,error:{...sample("D5").response.error,code:"CURSOR_EXPIRED"}}:
    {items:[{kind:"output",messageId:"m",ref:sample(n===1?"D4":"D3").response.data.ref}],nextCursor:n===1?"next":null};
  await files.search("");
  await files.search("",true);
  expect(files.view.items.map(row=>row.ref)).toEqual([sample("D3").response.data.ref]);
});

test("LIB01 original entry cannot open another task's latest or a future revision",()=>{
  const {command,response}=sample("D2");
  const task=response.data.tasks[0];
  task.latest.taskId="task-b";
  expect(()=>decode(command,response)).toThrow();
  task.latest.taskId=task.taskId;
  task.latest.revision="3";
  expect(()=>decode(command,response)).toThrow();
});

test("TC04 old B is historical only and cannot be presented as latest, A stays readable",()=>{
  const {command,response}=sample("D2");
  response.data.tasks[1].latest=sample("D4").response.data.ref;
  const result=decode(command,response);
  if (!result.ok || !("tasks" in result.data)) throw Error("unavailable");
  expect(result.data.tasks[0].latest).toEqual(response.data.tasks[0].latest);
  expect(result.data.tasks[1].latest).toBeNull();
});

test("LIB01 a failed linked copy remains identifiable without hiding other deliverables",async()=>{
  const {files,replies,calls}=setup();
  const failed={...sample("F2").response.data,state:"failed",parseState:"failed"};
  const items=[{kind:"upload" as const,messageId:"source",ref:failed},
    {kind:"output" as const,messageId:"report",ref:sample("D3").response.data.ref}];
  replies.pa_library_get=()=>({items,nextCursor:null});
  await files.search("");
  expect(files.view.items).toEqual(items);
  expect(files.view.searchFailed).toBe(false);
  replies.pa_asset_open=()=>sample("D3").response.data;
  await files.open(items[1]!.ref);
  expect(files.view.reading?.text).toBe(sample("D3").response.data.text);
  expect(calls).toEqual(["pa_library_get","pa_asset_open"]);
  for(const state of ["receiving","cancelled","unknown"]) {
    items[0]!.ref.state=state;
    await files.search("");
    expect(files.view.searchFailed).toBe(true);
    expect(files.view.items).toEqual([]);
  }
});

test("LIB01 repeated cursor stops paging without duplicating earlier versions",async()=>{
  const {files,replies}=setup();
  const ref=sample("D3").response.data.ref;
  replies.pa_library_get=()=>({items:[{kind:"output",messageId:ref.parentId,ref}],nextCursor:"same"});
  await files.search("");
  await files.search("",true);
  expect(files.view.items).toHaveLength(1);
  expect(files.view.cursor).toBeNull();
  expect(files.view.searchFailed).toBe(true);
});

test("W4 comparing two revisions checks both identities and never replaces the active reader", async () => {
  const {files,replies,port}=setup();
  let active=true;
  const app={get files(){return active?files:undefined},briefPort:{},view:{session:{epoch:"e1"}}} as SessionController;
  const compare=compareRevisions.bind(null,assetPreview(app,port));
  const a=sample("D4").response.data, b=sample("D3").response.data;
  replies.pa_asset_open=body=>body.assetId===a.ref.assetId?a:b;
  await files.open(b.ref);
  expect(await compare(a.ref,b.ref)).toEqual([a.text,b.text]);
  replies.pa_asset_open=()=>a;
  await expect(compare(a.ref,b.ref)).rejects.toThrow("ASSET_CHANGED");
  expect(files.view.reading?.revision).toBe("2");
  files.close();
  active=false;
  expect(await compare(a.ref,b.ref)).toBeUndefined();
});

test("R03 release stale exact previews after switching accounts",async()=>{
  const {files,port,replies}=setup();
  const app={files,briefPort:{},view:{session:{epoch:"e1"}}} as SessionController;
  const preview=assetPreview(app,port);
  const a=sample("D4").response.data,b=sample("D3").response.data;
  replies.pa_asset_open=body=>body.assetId===a.ref.assetId?a:b;
  expect((await preview(a.ref))?.revision).toBe("1");
  expect((await preview(b.ref))?.revision).toBe("2");
  const late=preview(a.ref);
  app.files=undefined;
  expect(await late).toBeUndefined();
});
