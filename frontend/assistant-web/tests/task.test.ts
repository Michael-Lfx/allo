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
