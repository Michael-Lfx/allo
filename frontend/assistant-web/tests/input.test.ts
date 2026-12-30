import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { checkSource } from "../../checks/boundaries";
import { decode } from "../src/assistant-api/decode";
import { InputQueue } from "../src/assistant-api/inputs";
import type { Port } from "@flowy/desktop-bridge";

const examples = JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
const sample = (id:string) => structuredClone(examples.find((c:{caseId:string})=>c.caseId===id));
function setup(...ids:string[]) {
  const calls:{command:string;body:Record<string,unknown>}[]=[];
  const port:Port = {
    async listen(){return ()=>{};},
    async send(command,{epoch,requestId,body}) {
      calls.push({command,body});
      const id = ids.shift();
      if (!id || id==="drop") throw Error("lost response");
      const {response} = sample(id);
      const payload=response.data ?? response.error;
      if ("inputId" in payload) payload.inputId=body.inputId;
      return {...response,epoch,requestId};
    },
  };
  return {queue:new InputQueue(port,"e1",()=>{}),calls};
}
const message = {kind:"message" as const,taskId:"task-b",expectedRevision:"2",
  text:"只修改这一件",uploadIds:[],waitId:null};

for(const failure of ["B6","drop"]) test("IN01-B6 reconcile without replay after "+failure,async()=>{
  const {queue,calls}=setup(failure,"B2");
  await queue.submit(message);
  expect(queue.get("task-b")?.status).toBe("unknown");
  await queue.submit(message);
  expect(calls).toHaveLength(1);
  await queue.lookup("task-b");
  expect(calls.map(c=>c.command)).toEqual(["pa_input_submit","pa_input_get"]);
  expect(calls[1].body).toEqual({inputId:calls[0].body.inputId});
  expect(queue.get("task-b")?.status).toBe("accepted");
});
test("B1–6, H2, F6 decode original IPC responses",()=>{
  for(const id of ["B1","B2","B3","B4","B5","B6","H2","F6"]) {
    const {command,response}=sample(id);
    expect(decode(command,response)).toEqual(response);
  }
  const bad=sample("B1");
  bad.response.data.messageId=null;
  expect(()=>decode(bad.command,bad.response)).toThrow();
});
test("UUIDv7 generation is restricted to assistant-api",()=>{
  for(const layer of ["design-system","desktop-bridge","assistant-web"] as const)
    expect(()=>checkSource(layer,"page.ts",'import "uuid"')).toThrow();
  checkSource("assistant-web","assistant-api/inputs.ts",'import "uuid"');
});

test("conflicting intake, stale revision and queued receipt never imply delivery",async()=>{
  const {queue,calls}=setup("B3","B5","B1");
  await queue.submit(message);
  expect(queue.get("task-b")?.status).toBe("conflict");
  expect(queue.get("task-b")?.intent).toEqual(message);
  await queue.submit(message);
  expect(queue.get("task-b")).toMatchObject({status:"notAccepted",error:"STALE_REVISION",intent:message});
  await queue.submit(message);
  expect(queue.get("task-b")?.receipt).toMatchObject({disposition:"queued",links:[{revision:"2",received:"1"}]});
  expect(new Set(calls.map(c=>c.body.inputId)).size).toBe(3);
});
test("approval cannot omit the wait, target or exact version, and controls reject extra fields",async()=>{
  const {queue,calls}=setup();
  for(const patch of [{waitId:null},{taskId:null},{expectedRevision:null},{text:"extra"},{force:true}])
    await expect(queue.submit({...message,text:"",kind:"approve",waitId:"q",...patch})).rejects.toThrow();
  expect(calls.length).toBe(0);
});
test("a second click cannot replay a pending intent and closing drops its late reply",async()=>{
  const {queue,calls}=setup("B1");
  const first=queue.submit(message);
  void queue.submit(message);
  queue.close();
  await first;
  expect(calls.length).toBe(1);
  expect(queue.get(message.taskId)).toBeUndefined();
});

import { Transcript } from "../src/assistant-api/transcript";
test("PV07 previews are cumulative, scoped and final messages win", async()=>{
  const {response}=sample("F6");
  response.data.items[0].text="provider_failure";
  let push!:(p:unknown)=>void;
  const port:Port={
    async listen(topic,fn){push=fn;return ()=>{};},
    async send(command,{requestId,epoch}){return {...response,requestId,epoch};},
  };
  const chat = new Transcript(port,"e1",null,()=>{});
  await chat.start();
  const chunk={v:1,epoch:"e1",taskId:null,turnId:"t",messageId:"m-02",part:"2",text:"full"};
  push(chunk);
  push({...chunk,part:"1",text:"old"});
  push({...chunk,epoch:"e2",part:"3",text:"wrong-user"});
  push({...chunk,taskId:"a",part:"4",text:"wrong-task"});
  expect(chat.view.previews.map(v=>v.text)).toEqual(["full"]);
  expect(chat.view.messages[0].text).toBe("provider_failure");
  response.data.items.unshift({...response.data.items[0],messageId:"m-02",text:"done"});
  await chat.refresh();
  push({...chunk,part:"5"});
  expect(chat.view.previews).toHaveLength(0);
  expect(chat.view.messages.map(v=>v.text)).toEqual(["provider_failure","done"]);
  chat.close();
});

test("B2 a wrong target error never rejects A or interferes with queued B",async()=>{
  const {queue,calls}=setup("B5","B1","B4");
  await queue.submit({...message,taskId:"task-a"});
  expect(queue.get("task-a")?.status).toBe("unknown");
  await queue.submit(message);
  expect(queue.get("task-b")?.receipt?.disposition).toBe("queued");
  expect(queue.get("task-b")?.receipt?.links[0].received).toBe("1");
  await queue.submit({...message,taskId:null,expectedRevision:null,text:"independent"});
  expect(queue.get(null)?.status).toBe("accepted");
  expect(queue.get("task-a")?.status).toBe("unknown");
  expect(calls.map(c=>c.body.taskId)).toEqual(["task-a","task-b",null]);
});

test("V04 transport failure keeps draft intact until original-key lookup confirms acceptance",async()=>{
  const calls:{command:string;body:Record<string,unknown>}[]=[];
  const accepted:string[]=[];
  const replies=["drop","drop","B2"];
  const port:Port={
    async listen(){return ()=>{};},
    async send(command,{epoch,requestId,body}){
      calls.push({command,body});
      const id=replies.shift();
      if(!id || id==="drop") throw Error("lost response");
      const {response}=sample(id);
      const payload=response.data ?? response.error;
      if("inputId" in payload) payload.inputId=body.inputId;
      return {...response,epoch,requestId};
    },
  };
  const queue=new InputQueue(port,"e1",()=>{},()=>true,()=>{},intent=>accepted.push(intent.text));
  await queue.submit(message);
  expect(queue.get("task-b")?.status).toBe("unknown");
  expect(accepted).toEqual([]);
  // Repeat submit is blocked while unconfirmed.
  await queue.submit(message);
  expect(calls).toHaveLength(1);
  // First lookup also drops: still unknown, draft still retained.
  await queue.lookup("task-b");
  expect(queue.get("task-b")?.status).toBe("unknown");
  expect(accepted).toEqual([]);
  // Second lookup confirms acceptance using the exact original inputId.
  await queue.lookup("task-b");
  expect(queue.get("task-b")?.status).toBe("accepted");
  expect(accepted).toEqual([message.text]);
  expect(calls.map(c=>c.command)).toEqual(["pa_input_submit","pa_input_get","pa_input_get"]);
  expect(new Set(calls.map(c=>c.body.inputId)).size).toBe(1);
});

test("V04 rejected or conflicting submit retains draft and isolates other targets",async()=>{
  const calls:{command:string;body:Record<string,unknown>}[]=[];
  const accepted:(string|null)[]=[];
  const replies=["B3","B5","B4"];
  const port:Port={
    async listen(){return ()=>{};},
    async send(command,{epoch,requestId,body}){
      calls.push({command,body});
      const {response}=sample(replies.shift()!);
      const payload=response.data ?? response.error;
      if("inputId" in payload) payload.inputId=body.inputId;
      if("taskId" in payload && payload.taskId!==null) payload.taskId=body.taskId;
      return {...response,epoch,requestId};
    },
  };
  const queue=new InputQueue(port,"e1",()=>{},()=>true,()=>{},intent=>accepted.push(intent.taskId));
  await queue.submit(message);
  expect(queue.get("task-b")?.status).toBe("conflict");
  await queue.submit({...message,taskId:"task-a"});
  expect(queue.get("task-a")?.status).toBe("notAccepted");
  expect(accepted).toEqual([]);
  await queue.submit({...message,taskId:null,expectedRevision:null,text:"main ok"});
  expect(queue.get(null)?.status).toBe("accepted");
  expect(accepted).toEqual([null]);
});
