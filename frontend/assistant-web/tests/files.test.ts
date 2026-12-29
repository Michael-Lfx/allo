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
    return {v:1,requestId,epoch,ok:true,data:await replies[name](body)};
  }};
  return {files:new FileStore(port,"e1",()=>{}),replies,calls};
}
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
