import {loadedMessages} from "../src/shell/ChatSearchDialog";
import type {Transcript as ViewedTranscript} from "../src/assistant-api/transcript";
import { expect, test } from "bun:test";
import { request, type Command, type Port } from "../../desktop-bridge/src/protocol";
import { checkSource } from "../../checks/boundaries";

test("IPC rejects unknown commands and unconfirmed epochs before sending", async () => {
  const calls: string[] = [];
  const port: Port = {send: async c => calls.push(c), listen: async () => () => {}};
  expect(() => request(port,"rpc_call" as Command,"e",{})).toThrow();
  expect(() => request(port,"pa_usage_get",null,{period:"month"})).toThrow();
  const a = request(port,"pa_session_get",null,{});
  const b = request(port,"pa_session_get",null,{});
  expect(a.envelope.requestId).not.toBe(b.envelope.requestId);
  expect(calls).toEqual(["pa_session_get","pa_session_get"]);
});

test("B1 routing and query caches belong to the shell only", () => {
  for (const dep of ["react-router-dom","@tanstack/react-query"]) {
    const code = 'import "' + dep + '"';
    for (const layer of ["desktop-bridge","design-system"] as const)
      expect(() => checkSource(layer,"page.ts",code)).toThrow();
    checkSource("assistant-web","app.ts",code);
  }
});

import { SessionController } from "../src/assistant-api/session";
import { readFileSync } from "node:fs";

const cases = JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
const data = (id:string) => structuredClone(cases.find((c:{caseId:string}) => c.caseId === id).response.data);
const tick = () => new Promise(resolve => setTimeout(resolve, 0));
const guest = {state:"signedOut",epoch:"guest",profile:null};
const snapshot = {seq:"1",tasks:[],mainChatId:"main",nextCursor:null};
function harness() {
  const calls:string[] = [];
  const listeners = new Set<(p:unknown)=>void>();
  const replies: Record<string,()=>unknown> = {
    pa_session_get: () => data("A1"),
    pa_login_begin: () => data("L1"),
    pa_login_finish: () => data("L2"),
    pa_logout: () => data("L3"),
    pa_snapshot_get: () => snapshot,
    pa_capabilities_get: () => ({...data("M1"),taskId:null}),
    pa_usage_get: () => data("U1"),
  };
  const port:Port = {
    async listen(topic,receive) {
      calls.push(topic);
      listeners.add(receive);
      return () => listeners.delete(receive);
    },
    async send(name,{v,requestId,epoch}) {
      calls.push(name);
      const payload = await replies[name]();
      if (payload && typeof payload === "object" && "code" in payload)
        return {v,requestId,epoch,ok:false,error:payload};
      return {v,requestId,epoch,ok:true,data:payload};
    },
  };
  function event(kind:string, seq="2", epoch="e1") {
    for(const receive of [...listeners]) receive({v:1,epoch,seq,kind,taskId:null,turnId:null});
  }
  return {app:new SessionController(port), port,calls,listeners,replies,event};
}
test("subscribe before reading and release even when registration finishes after unmount", async () => {
  const {app,calls,listeners} = harness();
  const start = app.start();
  app.stop();
  await start;
  expect(calls).toEqual(["pa-changed"]);
  expect(listeners.size).toBe(0);
});
test("AT01 native picker return locks the view before identity recheck and never replays selection",async()=>{
  const {app,calls,replies}=harness();
  await app.start();
  let release!:(value:unknown)=>void;
  replies.pa_upload_select=()=>new Promise(resolve=>release=resolve);
  const request=app.files!.pick(null,"picker");
  const resume=app.start();
  await tick();
  expect(app.view.session).toBeUndefined();
  expect(calls.filter(c=>c==="pa_session_get")).toHaveLength(1);
  release({...data("F1"),selections:[]});
  await Promise.all([request,resume]);
  expect(app.view.session?.state).toBe("signedIn");
  expect(calls.filter(c=>c==="pa_session_get")).toHaveLength(2);
  expect(calls.filter(c=>c.startsWith("pa_upload"))).toEqual(["pa_upload_select"]);
  app.stop();
});

test("AT01 wake during acceptance confirms original upload IDs without a second write",async()=>{
  const {app,calls,replies,port}=harness();
  await app.start();
  const send=port.send;
  let release!:()=>void;
  const gate=new Promise<void>(resolve=>release=resolve);
  const writes:string[]=[], reads:string[]=[];
  replies.pa_upload_select=()=>data("F1");
  port.send=async(name,request)=>{
    if (name!=="pa_upload_get" && name!=="pa_upload_accept") return send(name,request);
    const uploadId=String(request.body.uploadId);
    if (name==="pa_upload_accept") {
      writes.push(uploadId);
      await gate;
    } else reads.push(uploadId);
    return {v:1,requestId:request.requestId,epoch:request.epoch,ok:true,data:{...data("F3"),uploadId}};
  };
  const pick=app.files!.pick(null,"picker");
  await tick();
  expect(writes).toHaveLength(2);
  const resume=app.start();
  await tick();
  expect(calls.filter(c=>c==="pa_session_get")).toHaveLength(1);
  release();
  await Promise.all([pick,resume]);
  expect(reads).toEqual(writes);
  expect(app.files!.pending(null).map(d=>d.uploadId)).toEqual(writes);
  app.stop();
});
test("PV03 confirm then hydrate the empty workspace and personal projections", async () => {
  const {app,calls} = harness();
  await app.start();
  expect(calls.slice(0,2)).toEqual(["pa-changed","pa_session_get"]);
  expect(app.view.session?.state).toBe("signedIn");
  expect(app.view.snapshot).toEqual(snapshot);
  expect(app.view.usage?.balance.value).toBe("0");
  expect(app.view.capabilities?.features.text.state).toBe("available");
  app.stop();
});

const stale = {code:"STALE_EPOCH",messageKey:"pa.error.stale_epoch",scope:"session",
  inputId:null,taskId:null,revision:null,intake:"notApplicable",action:"refresh"};
test("PV02 old usage errors cannot invalidate a new session, even at a smaller seq",async()=>{
  const {app,replies,event,listeners} = harness();
  let pending!: (v:unknown)=>void;
  replies.pa_usage_get = () => new Promise(resolve=>pending=resolve);
  const start = app.start();
  await tick();
  app.cache.setQueryData(["old"],"private");
  replies.pa_session_get = () => ({...data("A1"),epoch:"e2"});
  replies.pa_usage_get = () => data("U1");
  event("session","0");
  expect(app.view.session).toBeUndefined();
  expect(app.cache.getQueryData(["old"])).toBeUndefined();
  await tick();
  pending(stale);
  await start;
  expect(app.view.session?.epoch).toBe("e2");
  expect(listeners.size).toBe(1);
  app.stop();
});
test("PV03 usage failure preserves identity, tasks and text",async()=>{
  const {app,replies} = harness();
  replies.pa_usage_get = () => {throw Error("offline")};
  await app.start();
  expect(app.view.usage).toBeUndefined();
  expect(app.view.snapshot).toEqual(snapshot);
  expect(app.view.capabilities?.features.text.state).toBe("available");
  app.stop();
});
test("a newer change wins over pending snapshot and stale notifications do nothing",async()=>{
  const {app,replies,event,calls} = harness();
  let pending!: (v:unknown)=>void;
  replies.pa_snapshot_get = () => new Promise(resolve=>pending=resolve);
  const start = app.start();
  await tick();
  replies.pa_snapshot_get = () => ({...snapshot,seq:"9007199254740993"});
  event("workspace","9007199254740993");
  await tick();
  pending(snapshot);
  await start;
  expect(app.view.snapshot?.seq).toBe("9007199254740993");
  const count = calls.length;
  event("workspace","9007199254740992");
  event("session","9007199254740994","old");
  await tick();
  expect(calls.length).toBe(count);
  app.stop();
});

test("L1–L3 serialize identity changes, hide data on exit and never store the code",async()=>{
  const {app,replies,calls} = harness();
  replies.pa_session_get = () => guest;
  await app.start();
  expect(calls).toEqual(["pa-changed","pa_session_get"]);
  await Promise.all([app.begin("user@example.invalid"),app.begin("user@example.invalid")]);
  expect(calls.filter(n=>n==="pa_login_begin")).toHaveLength(1);
  expect(app.view.challengeId).toBe("challenge-1");
  await Promise.all([app.finish("000000"),app.finish("000000")]);
  expect(calls.filter(n=>n==="pa_login_finish")).toHaveLength(1);
  expect(JSON.stringify(app.view)).not.toContain("000000");
  expect(app.view.session?.epoch).toBe("e1");
  const leave = app.logout();
  expect(app.view.session).toBeUndefined();
  expect(app.view.usage).toBeUndefined();
  await leave;
  expect(app.view.session?.state).toBe("signedOut");
  app.stop();
});
test("L4 never opens a workspace or retries the write",async()=>{
  const {app,replies,calls} = harness();
  replies.pa_session_get = () => guest;
  replies.pa_login_finish = () => ({...stale,code:"INVALID_INPUT",action:"edit"});
  await app.start();
  await app.begin("user@example.invalid");
  await app.finish("000000");
  expect(app.view.error).toBe("invalid");
  expect(app.view.session?.state).toBe("signedOut");
  expect(calls).toEqual(["pa-changed","pa_session_get","pa_login_begin","pa_login_finish"]);
  app.stop();
});
test("failed logout remains locked across foreground events until explicit retry",async()=>{
  const {app,replies,calls,event} = harness();
  await app.start();
  replies.pa_logout = () => {throw Error("offline")};
  replies.pa_session_get = () => guest;
  await app.logout();
  event("session");
  await app.start();
  expect(app.view.session).toBeUndefined();
  expect(app.view.error).toBe("logout");
  expect(calls.filter(n=>n==="pa_logout")).toHaveLength(1);
  replies.pa_logout = () => data("L3");
  await app.logout();
  expect(app.view.session?.state).toBe("signedOut");
  app.stop();
});

test("logout immediately revokes held composer and transcript handles", async()=>{
  const {app,calls,replies}=harness();
  replies.pa_messages_get=()=>data("F6");
  await app.start();
  const chat=app.openChat(null);
  expect(chat).toBeDefined();
  await tick();
  expect(chat!.view.messages).toHaveLength(1);
  const queue=app.inputs!;
  const leave=app.logout();
  await queue.submit({taskId:null,expectedRevision:null,kind:"message",text:"blocked",uploadIds:[],waitId:null});
  expect(calls).not.toContain("pa_input_submit");
  expect(chat!.view.messages).toHaveLength(0);
  await leave;
  expect(app.openChat(null)).toBeUndefined();
  app.stop();
});
test("B2 same epoch rechecks unresolved keys without replay, new epoch drops them",async()=>{
  const {app,calls,replies,port}=harness();
  const base=port.send;
  let key:unknown;
  port.send=async(command,envelope)=>{
    if(command==="pa_input_submit"){
      calls.push(command);
      key=envelope.body.inputId;
      throw Error("lost");
    }
    if(command==="pa_input_get") {
      calls.push(command);
      expect(envelope.body.inputId).toBe(key);
      return {...envelope,ok:true,data:{inputId:key,intake:"accepted",messageId:"m",turnId:null,disposition:"queued",links:[]}};
    }
    return base(command,envelope);
  };
  await app.start();
  const input={taskId:null,expectedRevision:null,kind:"message" as const,text:"one",uploadIds:[],waitId:null};
  app.drafts.set(null,input.text);
  app.drafts.set("b","two");
  await app.inputs!.submit(input);
  await app.start();
  expect(calls.filter(c=>c==="pa_input_get")).toHaveLength(1);
  expect(app.inputs?.get(null)?.status).toBe("accepted");
  expect(app.drafts.has(null)).toBe(false);
  expect(app.drafts.get("b")).toBe("two");
  expect(calls.filter(c=>c==="pa_input_submit")).toHaveLength(1);
  await app.inputs!.submit(input);
  replies.pa_session_get=()=>({...data("A1"),epoch:"new"});
  await app.start();
  expect(app.drafts.size).toBe(0);
  expect(app.inputs?.get(null)).toBeUndefined();
  expect(calls.filter(c=>c==="pa_input_get")).toHaveLength(1);
  app.stop();
});
test("lost last event reconciles running work once, terminal tasks stop polling",async()=>{
  const {app,replies,calls}=harness();
  const initial=data("H1");
  const task={...initial.tasks[0],state:"running",waiting:null};
  replies.pa_snapshot_get=()=>({...initial,tasks:[task]});
  await app.start();
  replies.pa_snapshot_get=()=>({...initial,seq:"21",tasks:[{...task,state:"finished"}]});
  await app.reconcile();
  await app.reconcile();
  expect(app.view.snapshot?.tasks[0].state).toBe("finished");
  expect(calls.filter(c=>c==="pa_snapshot_get")).toHaveLength(2);
  expect(calls).not.toContain("pa_input_submit");
  app.stop();
});

test("snapshot pagination follows one seq, resets expired cursors and never mixes versions",async()=>{
  const {app,port}=harness();
  const base=port.send;
  const seen:unknown[]=[];
  port.send=async(command,request)=>{
    if(command!=="pa_snapshot_get") return base(command,request);
    seen.push(request.body.cursor);
    const page=data(seen.length===1?"D1":"D2");
    const {v,epoch,requestId}=request;
    if(seen.length===2) return {v,epoch,requestId,ok:false,error:{
      code:"CURSOR_EXPIRED",messageKey:"pa.error.cursor_expired",scope:"task",inputId:null,
      taskId:null,revision:null,intake:"notApplicable",action:"refresh"}};
    const index=request.body.cursor?1:0;
    return {v,epoch,requestId,ok:true,data:{...page,tasks:[page.tasks[index]],nextCursor:index?null:"tail"}};
  };
  await app.start();
  expect(seen).toEqual([undefined,"tail",undefined,"tail"]);
  expect(app.view.snapshot).toEqual(data("D2"));
  app.stop();
});
test("snapshot pagination stops on repeated cursor",async()=>{
  const {app,calls,replies}=harness();
  replies.pa_snapshot_get=()=>({...snapshot,nextCursor:"loop"});
  await app.start();
  expect(calls.filter(c=>c==="pa_snapshot_get")).toHaveLength(2);
  expect(app.view.snapshot).toBeUndefined();
  app.stop();
});

test("unconfirmed task text cannot borrow main capability",async()=>{
  const {app,calls,replies}=harness();
  replies.pa_snapshot_get=()=>data("H1");
  await app.start();
  const message={taskId:"task-b",expectedRevision:"1",waitId:"q1",kind:"message" as const,text:"answer",uploadIds:[]};
  await app.inputs!.submit(message);
  expect(calls).not.toContain("pa_input_submit");
  replies.pa_capabilities_get=()=>data("M1");
  await app.loadFeatures("task-b");
  await app.inputs!.submit(message);
  expect(calls.filter(c=>c==="pa_input_submit")).toHaveLength(1);
  app.stop();
});

test("B2 loss of final notice reads the report after the terminal snapshot and retries a failed read",async()=>{
  const {app,replies,calls}=harness();
  let published=false,fail=true;
  replies.pa_snapshot_get=()=>data("D1");
  const report={taskId:null,messageId:"report-b",turnId:null,replyTo:"m-b1",origin:"report" as const,
    text:"Published",uploadIds:[],assets:[data("D3").ref],createdAt:"2026-12-22T01:00:00Z"};
  replies.pa_messages_get=()=>{
    if(published && fail) {fail=false;throw Error("offline");}
    return {items:published?[report]:[],nextCursor:null};
  };
  await app.start();
  const chat=app.openChat(null)!;
  await tick();
  replies.pa_snapshot_get=async()=>{await tick();published=true;return data("D2");};
  await app.reconcile();
  expect(chat.view.unavailable).toBe(true);
  await app.reconcile();
  expect(chat.view.messages).toEqual([report]);
  const count=calls.length;
  await app.reconcile();
  expect(calls).toHaveLength(count);
  expect(calls).not.toContain("pa_input_submit");
  app.stop();
});
test("stale snapshot after change notification cannot strand a terminal workspace",async()=>{
  const {app,event,replies}=harness();
  replies.pa_snapshot_get=()=>data("D2");
  await app.start();
  event("task","12");
  await tick();
  replies.pa_snapshot_get=()=>({...data("D2"),seq:"12"});
  await app.reconcile();
  expect(app.view.snapshot?.seq).toBe("12");
  app.stop();
});

test("session invalidation locks immediately and resubscribes outside live event dispatch",async()=>{
  const {app,replies,listeners,calls}=harness();
  await app.start();
  replies.pa_session_get=()=>guest;
  let count=0;
  for (const receive of listeners) {
    if (++count>1) break;
    receive({v:1,epoch:"e1",kind:"session",seq:"99",taskId:null,turnId:null});
  }
  expect(app.view.session).toBeUndefined();
  expect(count).toBe(1);
  await tick();
  expect(app.view.session?.state).toBe("signedOut");
  expect(listeners.size).toBe(1);
  expect(calls.filter(name=>name==="pa_session_get")).toHaveLength(2);
  app.stop();
});

test("returning from email keeps only a same-epoch challenge and never sends a second code",async()=>{
  const {app,calls,replies}=harness();
  replies.pa_session_get=()=>guest;
  await app.start();
  await app.begin("otp@example.invalid");
  await app.start();
  expect(app.view.challengeId).toBe("challenge-1");
  expect(calls.filter(c=>c==="pa_login_begin")).toHaveLength(1);
  expect(JSON.stringify(app.view)).not.toContain("otp@example.invalid");
  replies.pa_session_get=()=>({...guest,epoch:"other"});
  await app.start();
  expect(app.view.challengeId).toBeUndefined();
  expect(calls).not.toContain("pa_login_finish");
  app.stop();
});
test("slow usage must not delay same-epoch original-key lookup",async()=>{
  const {app,calls,replies}=harness();
  await app.start();
  await app.inputs!.submit({taskId:null,kind:"message",text:"recover",expectedRevision:null,waitId:null,uploadIds:[]});
  expect(app.inputs!.get(null)?.status).toBe("unknown");
  let finish!:(value:unknown)=>void;
  replies.pa_usage_get=()=>new Promise(resolve=>finish=resolve);
  const resume=app.start();
  await tick();
  const lookups=calls.filter(c=>c==="pa_input_get").length;
  finish(data("U1"));
  await resume;
  expect(lookups).toBe(1);
  expect(calls.filter(c=>c==="pa_input_submit")).toHaveLength(1);
  app.stop();
});

test("W03 cleanup failure probes null epoch under lock and retries explicitly with rotated epoch",async()=>{
  const {app,port,replies,calls}=harness();
  const base=port.send;
  const envelopes:[string,string|null][]=[];
  port.send=async(name,envelope)=>{
    envelopes.push([name,envelope.epoch]);
    return base(name,envelope);
  };
  await app.start();
  envelopes.length=0;
  replies.pa_logout=()=>({...stale,code:"UNAVAILABLE",action:"none"});
  replies.pa_session_get=()=>({...guest,epoch:"locked-2"});
  await app.logout();
  expect(app.view.session).toBeUndefined();
  expect(app.view.error).toBe("logout");
  expect(envelopes).toEqual([["pa_logout","e1"],["pa_session_get",null]]);
  await app.start();
  expect(calls.filter(c=>c==="pa_logout")).toHaveLength(1);
  replies.pa_logout=()=>({...guest,epoch:"cleared"});
  await Promise.all([app.logout(),app.logout()]);
  expect(envelopes.slice(2)).toEqual([["pa_session_get",null],["pa_logout","locked-2"]]);
  expect(app.view.session?.state).toBe("signedOut");
  app.stop();
});
test("W05 another account arriving before cleanup retry never receives logout",async()=>{
  const {app,replies,calls}=harness();
  await app.start();
  replies.pa_logout=()=>({...stale,code:"UNAVAILABLE",action:"none"});
  replies.pa_session_get=()=>({...guest,epoch:"locked-2"});
  await app.logout();
  replies.pa_session_get=()=>({...data("A1"),epoch:"replacement"});
  await app.logout();
  expect(calls.filter(c=>c==="pa_logout")).toHaveLength(1);
  expect(app.view.session).toBeUndefined();
  expect(app.view.snapshot).toBeUndefined();
  expect(app.inputs).toBeUndefined();
  app.stop();
});

test("P0 seven-command host cannot reach P1 reads, writes or subscriptions",async()=>{
  const {port,calls}=harness();
  const app=new SessionController(port,"p0");
  await app.start();
  expect(app.view.session?.state).toBe("signedIn");
  expect(app.view.snapshot).toEqual(snapshot);
  expect(app.files).toBeUndefined();
  expect(app.inputs).toBeUndefined();
  expect(app.openChat(null)).toBeUndefined();
  expect(calls).toEqual(["pa-changed","pa_session_get","pa_snapshot_get","pa_usage_get","pa_capabilities_get"]);
  app.stop();
});
test("W05 an unavailable exit probe permits reads only until a new explicit cleanup",async()=>{
  const {app,replies,calls}=harness();
  await app.start();
  replies.pa_logout=()=>{throw Error("disconnect");};
  replies.pa_session_get=()=>{throw Error("offline");};
  await app.logout();
  expect(app.view.error).toBe("exitProbe");
  replies.pa_session_get=()=>guest;
  await app.retryIdentity();
  expect(app.view.error).toBe("logout");
  expect(calls.filter(c=>c==="pa_logout")).toHaveLength(1);
  replies.pa_session_get=()=>({...guest,epoch:"moved"});
  await app.retryIdentity();
  expect(app.view.session).toBeUndefined();
  expect(calls.filter(c=>c==="pa_logout")).toHaveLength(1);
  replies.pa_logout=()=>guest;
  await app.retryIdentity();
  expect(app.view.session?.state).toBe("signedOut");
  app.stop();
});

test("LIB01 original lookup skips forwarded copies and wrong uploads, pauses and resumes beyond 20 pages",async()=>{
  const {app,replies,calls,listeners}=harness();
  const tasks=data("D2").tasks;
  replies.pa_snapshot_get=()=>data("D2");
  await app.start();
  const count=listeners.size;
  const uploadId=data("F2").uploadId;
  const message={messageId:"m",origin:"user",text:"file",uploadIds:[uploadId],assets:[],
    turnId:null,replyTo:null,createdAt:"2026-01-01T00:00:00Z"};
  let reads=0;
  replies.pa_messages_get=()=>{
    reads++;
    if (reads<20) return {items:[],nextCursor:String(reads)};
    if (reads===20) return {items:[{...message,taskId:null,uploadIds:[]}],nextCursor:null};
    if (reads===21) return {items:[{...message,taskId:tasks[0].taskId,origin:"forward"}],nextCursor:null};
    return {items:[{...message,taskId:tasks[1].taskId}],nextCursor:null};
  };
  const search=app.locateUpload("m",uploadId,new AbortController().signal);
  expect((await search.next()).done).toBe(false);
  expect(reads).toBe(20);
  expect(await search.next()).toEqual({done:true,value:{taskId:tasks[1].taskId}});
  expect(listeners.size).toBe(count);
  expect(calls).not.toContain("pa_input_submit");
  app.stop();
});

test("LIB01 cancel, identity change and repeated cursor stop original lookup",async()=>{
  for (const mode of ["cancel","logout","cycle","expired"]) {
    const {app,replies}=harness();
    await app.start();
    const abort=new AbortController();
    let reads=0;
    replies.pa_messages_get=()=>{
      reads++;
      if(mode==="cancel") abort.abort();
      if(mode==="logout") app.stop();
      if(mode==="expired" && reads===2) return {...cases.find((c:{caseId:string})=>c.caseId==="D5").response.error,code:"CURSOR_EXPIRED"};
      return {items:[],nextCursor:reads===3?null:"same"};
    };
    const result=app.locateUpload("m",data("F2").uploadId,abort.signal).next();
    if(mode==="cycle") await expect(result).rejects.toThrow("Repeated message cursor");
    else expect((await result).value).toBeUndefined();
    expect(reads).toBe(mode==="cycle"?2:mode==="expired"?3:1);
    app.stop();
  }
});

test("LIB01 unreadable task A cannot conceal an exact task B upload",async()=>{
  const {app,replies}=harness();
  replies.pa_snapshot_get=()=>data("D2");
  await app.start();
  const taskId=data("D2").tasks[1].taskId;
  const uploadId=data("F2").uploadId;
  let reads=0;
  replies.pa_messages_get=()=>{
    if (++reads===2) throw Error("unavailable A");
    return {items:reads===1?[]:[{messageId:"b",taskId,origin:"user",text:"file",uploadIds:[uploadId],
      assets:[],turnId:null,replyTo:null,createdAt:"2026-01-01T00:00:00Z"}],nextCursor:null};
  };
  expect((await app.locateUpload("b",uploadId,new AbortController().signal).next()).value).toEqual({taskId});
  app.stop();
});

test("MB01 only authenticated app commands cross the bridge", () => {
  const calls:string[]=[];
  const port:Port={send:async c=>calls.push(c),listen:async()=>()=>{}};
  const names=["pa_schedules_get","pa_schedule_save","pa_brief_history","pa_brief_settings_get",
    "pa_brief_settings_save","pa_brief_generate","pa_brief_get"] as const;
  for(const name of names) {
    expect(()=>request(port,name,null,{})).toThrow();
    request(port,name,"e1",{});
  }
  expect(()=>request(port,"pa_brief_delete" as Command,"e1",{})).toThrow();
  expect(calls).toEqual([...names]);
});

test("MB02 session port preserves ids, blocks unrelated writes and expires with the account",async()=>{
  const {app,port,replies,calls}=harness();
  const guestApp=new SessionController(port,"p0");
  await guestApp.start();
  expect(guestApp.briefPort).toBeUndefined();
  guestApp.stop();
  await app.start();
  const bridge=app.briefPort!;
  const envelope={v:1 as const,epoch:"e1",requestId:"original",body:{inputId:"retained"}};
  const send=port.send;
  port.send=async (name,value)=>name==="pa_brief_generate"?value:send(name,value);
  expect(await bridge.send("pa_brief_generate",envelope)).toBe(envelope);
  await expect(bridge.send("pa_logout" as never,envelope)).rejects.toThrow();
  await expect(bridge.send("pa_brief_get",{...envelope,epoch:"old"})).rejects.toThrow();
  await app.start();
  expect(app.briefPort).toBe(bridge);
  replies.pa_session_get=()=>({...data("A1"),epoch:"new"});
  await app.start();
  const count=calls.length;
  await expect(bridge.send("pa_brief_history",envelope)).rejects.toThrow();
  expect(calls.length).toBe(count);
  app.stop();
});

test("MB01 historical sources need the latest matching waiting task, revision and question",async()=>{
  const {app,replies}=harness();
  const source={taskId:"task",waitId:"w",prompt:"question",revision:"2"};
  const task={...data("D2").tasks[0],taskId:"task",revision:"2",latest:null,
    state:"waiting",waiting:{...source,kind:"information"}};
  replies.pa_snapshot_get=()=>({...snapshot,tasks:[task]});
  await app.start();
  for(const mismatch of [{taskId:"other"},{waitId:"old"},{revision:"1"}])
    await expect(app.openBriefSource({...source,...mismatch},()=>true)).rejects.toThrow();
  await expect(app.openBriefSource(source,()=>false)).rejects.toThrow();
  expect(app.targetTask).toBeUndefined();
  await app.openBriefSource(source,()=>true);
  expect(app.targetTask).toBe("task");
  app.selectTask();
  task.state="finished";
  await expect(app.openBriefSource(source,()=>true)).rejects.toThrow();
  expect(app.targetTask).toBeUndefined();
  app.stop();
});

test("UC05 period-specific totals never reuse monthly data, even on a late reply",async()=>{
  const {app,port,replies,calls}=harness();
  await app.start();
  const month=app.view.usage;
  const send=port.send;
  const periods:string[]=[];
  port.send=async(name,envelope)=>{
    if(name==="pa_usage_get") periods.push(String(envelope.body.period));
    return send(name,envelope);
  };
  replies.pa_usage_get=()=>data("U1");
  expect(await app.readUsagePeriod("days14")).toBeUndefined();
  let late!:(value:unknown)=>void;
  replies.pa_usage_get=()=>new Promise(resolve=>late=resolve);
  const first=app.readUsagePeriod("days14");
  replies.pa_usage_get=()=>({...data("U1"),period:"days14",spent:{state:"complete",value:"0"}});
  expect((await app.readUsagePeriod("days14"))?.spent.value).toBe("0");
  late({...data("U1"),period:"days14"});
  expect(await first).toBeUndefined();
  replies.pa_usage_get=()=>({...data("U1"),period:"all",spent:{state:"partial",value:"450"}});
  expect((await app.readUsagePeriod("all"))?.spent).toEqual({state:"partial",value:"450"});
  expect(app.view.usage).toBe(month);
  expect(periods).toEqual(["days14","days14","days14","all"]);
  replies.pa_usage_get=()=>new Promise(resolve=>late=resolve);
  const old=app.readUsagePeriod("all");
  app.stop();
  late({...data("U1"),period:"all"});
  expect(await old).toBeUndefined();
  const total=calls.length;
  expect(await app.readUsagePeriod("days14")).toBeUndefined();
  expect(calls.length).toBe(total);
});

test("UC04 identity-only account view never requests additional periods",async()=>{
  const {port,calls}=harness();
  const app=new SessionController(port,"p0");
  await app.start();
  expect(await app.readUsagePeriod("all")).toBeUndefined();
  expect(calls.filter(c=>c==="pa_usage_get")).toHaveLength(1);
  app.stop();
});

test("W5 loaded message search never opens chats or retains results across sign-out", async () => {
  const {app,replies,calls}=harness();
  const message={taskId:null,messageId:"found",turnId:null,replyTo:null,origin:"main" as const,
    text:"Local",uploadIds:[],assets:[],createdAt:"2026-12-22T01:00:00Z"};
  replies.pa_messages_get=()=>({items:[message],nextCursor:"older"});
  await app.start();
  const viewed=new Set<ViewedTranscript>();
  expect(loadedMessages(app,viewed)).toEqual([]);
  viewed.add(app.openChat(null)!);
  await tick();
  const count=calls.length;
  expect(loadedMessages(app,viewed)).toEqual([message]);
  expect(calls.length).toBe(count);
  await app.logout();
  expect(loadedMessages(app,viewed)).toEqual([]);
  app.stop();
});
test("L1 invalid email rejection reports invalidEmail and stays on email step",async()=>{
  const {app,replies,calls}=harness();
  replies.pa_session_get=()=>guest;
  replies.pa_login_begin=()=>({...stale,code:"INVALID_INPUT",action:"edit"});
  await app.start();
  await app.begin("not-an-email");
  expect(app.view.error).toBe("invalidEmail");
  expect(app.view.challengeId).toBeUndefined();
  expect(app.view.session?.state).toBe("signedOut");
  expect(calls).toEqual(["pa-changed","pa_session_get","pa_login_begin"]);
  app.stop();
});

test("desktop entry wires mount with desktop bridge while browser stays locked",async()=>{
  const mod=await import("../src/main");
  const startEntry=(mod as Record<string,unknown>).startEntry as (
    node:HTMLElement,
    options?:{
      isDesktop?:boolean;
      port?:Port;
      mountDesktop?:(target:HTMLElement,port:Port)=>()=>void;
      mountLocked?:(target:HTMLElement)=>()=>void;
    },
  )=>()=>void;
  expect(typeof startEntry).toBe("function");
  const fakeNode={} as HTMLElement;
  const {port}=harness();
  const mounted:string[]=[];
  const stopDesktop=startEntry(fakeNode,{
    isDesktop:true,
    port,
    mountDesktop:(target,ipc)=>{
      expect(target).toBe(fakeNode);
      expect(ipc).toBe(port);
      mounted.push("desktop");
      return ()=>mounted.push("desktop-stop");
    },
    mountLocked:()=>{
      mounted.push("locked");
      return ()=>mounted.push("locked-stop");
    },
  });
  stopDesktop();
  const stopWeb=startEntry(fakeNode,{
    isDesktop:false,
    port,
    mountDesktop:()=>{
      mounted.push("desktop");
      return ()=>mounted.push("desktop-stop");
    },
    mountLocked:(target)=>{
      expect(target).toBe(fakeNode);
      mounted.push("locked");
      return ()=>mounted.push("locked-stop");
    },
  });
  stopWeb();
  expect(mounted).toEqual(["desktop","desktop-stop","locked","locked-stop"]);
});
