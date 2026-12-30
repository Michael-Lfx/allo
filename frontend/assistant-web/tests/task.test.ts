import { expect, test } from "bun:test";
import { actions, type Task } from "../src/assistant-api/task";
import { decode } from "../src/assistant-api/decode";
import { readFileSync } from "node:fs";

const sample = JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases
  .find((item:{caseId:string})=>item.caseId==="H1");
const task:Task=sample.response.data.tasks[0];

test("PV06 explicit state-specific actions, unknown or incomplete waits are read-only",()=>{
  const ordinary = {...task,waiting:null};
  for(const state of ["failed","stopped","unknown","waiting"]) expect(actions({...ordinary,state})).toEqual([]);
  for(const state of ["queued","running"]) expect(actions({...ordinary,state})).toEqual(["message","pause","stop"]);
  expect(actions({...ordinary,state:"paused"})).toEqual(["message","resume","stop"]);
  expect(actions({...ordinary,state:"finished"})).toEqual(["message"]);
  expect(actions(task)).toEqual(["message","pause","stop"]);
  expect(actions({...task,waiting:{...task.waiting!,kind:"approval"}})).toEqual(["approve","decline"]);
});
test("unknown state or unknown waiting purpose cannot enable any action",()=>{
  for (const change of ["state","kind"]) {
    const wire=structuredClone(sample.response);
    if(change==="state")wire.data.tasks[0].state="future";
    else wire.data.tasks[0].waiting.kind="future";
    const reply=decode("pa_snapshot_get",wire);
    if(!reply.ok || !("tasks" in reply.data)) throw Error("missing snapshot");
    expect(actions(reply.data.tasks[0])).toEqual([]);
  }
});

import { bindTask, matchesTarget } from "../src/assistant-api/task";
import { InputQueue } from "../src/assistant-api/inputs";

test("AU03 approval is bound to exact task, version and question, with no implicit consent",()=>{
  const approval={...task,waiting:{...task.waiting!,kind:"approval" as const}};
  const intent=bindTask(approval,"approve");
  expect(intent).toMatchObject({taskId:"task-b",expectedRevision:"1",waitId:"q1",kind:"approve"});
  for (const change of [{taskId:"other"},{expectedRevision:"2"},{waitId:"old"},{kind:"message" as const}])
    expect(matchesTarget(approval,{...intent,...change})).toBe(false);
  expect(()=>bindTask(approval,"message","yes")).toThrow();
  expect(bindTask(task,"message","answer").waitId).toBe("q1");
});

test("an accepted approval cannot be submitted again while the old snapshot is visible",async()=>{
  let count=0;
  const queue=new InputQueue({listen:async()=>()=>{},send:async(_command,{requestId,body,epoch})=>{
    count++;
    return {v:1,requestId,epoch,ok:true,data:{inputId:body.inputId,intake:"accepted",
      messageId:"m",turnId:null,disposition:null,links:[]}};
  }},"e",()=>{});
  const approval={...task,waiting:{...task.waiting!,kind:"approval" as const}};
  await queue.submit(bindTask(approval,"approve"));
  await queue.submit(bindTask(approval,"decline"));
  expect(count).toBe(1);
});

test("V06 pause, resume and stop bind exact task revision with null waitId and never implicitly resume",()=>{
  const running={...task,state:"running" as const,waiting:null,revision:"3",received:"2"};
  expect(bindTask(running,"pause")).toEqual({
    taskId:"task-b",expectedRevision:"3",kind:"pause",text:"",uploadIds:[],waitId:null,
  });
  expect(bindTask(running,"stop")).toEqual({
    taskId:"task-b",expectedRevision:"3",kind:"stop",text:"",uploadIds:[],waitId:null,
  });
  expect(()=>bindTask(running,"resume")).toThrow();

  const paused={...running,state:"paused" as const};
  expect(bindTask(paused,"resume")).toEqual({
    taskId:"task-b",expectedRevision:"3",kind:"resume",text:"",uploadIds:[],waitId:null,
  });
  expect(bindTask(paused,"message","补充要求")).toEqual({
    taskId:"task-b",expectedRevision:"3",kind:"message",text:"补充要求",uploadIds:[],waitId:null,
  });
  expect(()=>bindTask(paused,"pause")).toThrow();

  const blankWait={...task,state:"waiting" as const,waiting:{waitId:"q-blank",kind:"information" as const,prompt:"   "}};
  expect(actions(blankWait)).toEqual([]);
  expect(()=>bindTask(blankWait,"pause")).toThrow();
});

test("V06 stale revision or stale wait keeps draft/control unretried and triggers read-only refresh",async()=>{
  const calls:{command:string;body:Record<string,unknown>}[]=[];
  let refreshed=0;
  let code:"STALE_REVISION"|"STALE_WAIT"="STALE_REVISION";
  const queue=new InputQueue({
    listen:async()=>()=>{},
    send:async(command,{requestId,body,epoch})=>{
      calls.push({command,body});
      return {
        v:1,requestId,epoch,ok:false,
        error:{
          code,messageKey:"pa.error.stale_revision",scope:"task",
          inputId:String(body.inputId),taskId:"task-b",revision:"2",
          intake:"notAccepted",action:"refresh",
        },
      };
    },
  },"e1",()=>{},()=>true,()=>{refreshed++;});

  const approval={...task,waiting:{...task.waiting!,kind:"approval" as const}};
  await queue.submit(bindTask(approval,"approve"));
  expect(queue.get("task-b")).toMatchObject({status:"notAccepted",error:"STALE_REVISION"});
  expect(queue.answered(bindTask(approval,"approve"))).toBe(false);
  expect(calls).toHaveLength(1);
  expect(refreshed).toBe(1);

  code="STALE_WAIT";
  await queue.submit(bindTask(approval,"decline"));
  expect(queue.get("task-b")).toMatchObject({status:"notAccepted",error:"STALE_WAIT"});
  expect(calls).toHaveLength(2);
  expect(refreshed).toBe(2);
});

test("V06 reattach preserves settled approvals and checks unconfirmed controls by original key without replay",async()=>{
  const calls:{command:string;body:Record<string,unknown>}[]=[];
  let mode:"accept"|"drop"|"lookup"="accept";
  const port={
    listen:async()=>()=>{},
    send:async(command:string,{requestId,body,epoch}:{requestId:string;body:Record<string,unknown>;epoch:string|null})=>{
      calls.push({command,body});
      if (mode==="drop") throw Error("lost reply");
      return {
        v:1,requestId,epoch,ok:true as const,
        data:{
          inputId:String(body.inputId),intake:"accepted" as const,
          messageId:"m-settled",turnId:null,disposition:"queued" as const,
          links:[{taskId:"task-b",revision:"2",received:"1"}],
        },
      };
    },
  };

  // 1. Accepted approval survives reattach (checkpoint -> restore) for the same revision+waitId,
  //    but never suppresses a newer revision or waitId.
  const q1=new InputQueue(port,"e1",()=>{});
  const approval={...task,waiting:{...task.waiting!,kind:"approval" as const}};
  await q1.submit(bindTask(approval,"approve"));
  expect(calls).toHaveLength(1);
  const savedApproval=q1.checkpoint();
  q1.close();

  const q2=new InputQueue(port,"e1",()=>{});
  q2.restore(savedApproval);
  expect(q2.answered(bindTask(approval,"approve"))).toBe(true);
  await q2.submit(bindTask(approval,"decline"));
  expect(calls).toHaveLength(1);

  const nextWait={...approval,waiting:{...approval.waiting!,waitId:"q2"}};
  const nextRev={...approval,revision:"2"};
  expect(q2.answered(bindTask(nextWait,"approve"))).toBe(false);
  expect(q2.answered(bindTask(nextRev,"approve"))).toBe(false);

  // 2. Lost response on pause control stays unknown across reattach; second submit is blocked,
  //    and reconcile checks original inputId via pa_input_get.
  mode="drop";
  const running={...task,state:"running" as const,waiting:null};
  const q3=new InputQueue(port,"e1",()=>{});
  await q3.submit(bindTask(running,"pause"));
  expect(q3.get("task-b")?.status).toBe("unknown");
  const originalInputId=calls.at(-1)!.body.inputId;
  const savedUnknown=q3.checkpoint();
  q3.close();

  const q4=new InputQueue(port,"e1",()=>{});
  q4.restore(savedUnknown);
  await q4.submit(bindTask(running,"pause"));
  expect(calls).toHaveLength(2);

  mode="lookup";
  await q4.reconcile();
  expect(calls).toHaveLength(3);
  expect(calls[2]).toEqual({command:"pa_input_get",body:{inputId:originalInputId}});
  expect(q4.get("task-b")?.status).toBe("accepted");
});
