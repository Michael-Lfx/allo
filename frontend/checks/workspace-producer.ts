import {isDeepStrictEqual} from "node:util";
import {currentReply,decode,type success} from "../assistant-web/src/assistant-api/decode";

// The case names come from the controlled PaIpc producers, not from the
// examples document. Only the cancellation race permits two case names.
const usageRequests = {
  UC05A:{period:"days14", detail:"trend"}, UC05B:{period:"all", detail:"trend"},
  UC08A:{period:"days14", detail:"tasks"}, UC08B:{period:"month", detail:"tasks"},
  UC08C:{period:"month", detail:"tasks"},
} as const;
const scenarios={
  "CC01-limit":"pa_messages_get", "CC01-full":"pa_snapshot_get", "CC02-next":"pa_snapshot_get",
  "CC02-remounted":"pa_snapshot_get", "CC02-receipt":"pa_input_get",
  "CC02-progress":"pa_messages_get", "CC02-after":"pa_snapshot_get",
  "message-task":"pa_snapshot_get", "message-main":"pa_messages_get", "message-work":"pa_messages_get",
  UC05A:"pa_usage_get", UC05B:"pa_usage_get", UC08A:"pa_usage_get",
  UC08B:"pa_usage_get", UC08C:"pa_usage_get",
} as const;
const names={
  ...scenarios,
  F1:"pa_upload_select",F2:"pa_upload_accept",F3:"pa_upload_get",F4:"pa_upload_cancel",
  F5:"pa_input_submit",F6:"pa_messages_get",F7:"pa_library_get",F8:"pa_upload_open",
  B1:"pa_input_submit",B2:"pa_input_get",B3:"pa_input_submit","B3-STALE":"pa_input_submit",
  B4:"pa_input_get",B5:"pa_input_submit",B6:"pa_input_submit","B6-BUSY":"pa_input_submit",
  "B6-LOOKUP":"pa_input_get","B2-RESTART":"pa_input_get","B3-RESTART":"pa_input_submit",
  D1:"pa_snapshot_get",D2:"pa_snapshot_get",D3:"pa_asset_open",D4:"pa_asset_open",
  D5:"pa_asset_open","D5-OTHER":"pa_asset_open","D5-RESTART":"pa_asset_open",
  "D3-RESTART":"pa_asset_open",H1:"pa_snapshot_get",H2:"pa_input_submit","H2-REOPEN":"pa_input_submit",
} as const;
type Case=keyof typeof names;
type Data<K extends Case>=ReturnType<(typeof success)[(typeof names)[K]]["parse"]>;
function verify(ok:unknown,what:string):asserts ok {
  if(!ok)throw Error("P1 workspace projection mismatch "+what);
}
const workspacePrefix="pa_workspace_case=";
const scenarioPrefix="pa_scenario_case=";
export function workspaceProjections(output:string) {
  const rows=new Map<Case,ReturnType<typeof decode>>();
  const seen:string[]=[];
  // The Rust test repeats task attribution in both task completion orders.
  const repeated = new Set<Case>(["UC08B", "UC08C"]);
  for(const line of output.split(/\r?\n/)) {
    const prefix = line.startsWith(scenarioPrefix) ? scenarioPrefix : workspacePrefix;
    if (!line.startsWith(prefix)) continue;
    verify(!/private-credential|private-reference|local@example\.test|restricted details|access[_-]?token|refresh[_-]?token/i.test(line),"redaction");
    let raw;
    try {raw=JSON.parse(line.slice(prefix.length));}
    catch {throw Error("P1 malformed workspace record");}
    verify(typeof raw?.caseId==="string","case name");
    const key:Case=raw.caseId==="F4-DRAFT"?"F4":raw.caseId;
    const prior = rows.get(key);
    verify(Object.hasOwn(names,key) && (prefix === scenarioPrefix) === Object.hasOwn(scenarios,key) &&
      names[key]===raw.command &&
      (!prior || repeated.delete(key)),"case list");
    try {rows.set(key,decode(names[key],raw.response));}
    catch {throw Error("P1 invalid workspace response "+key);}
    if (Object.hasOwn(usageRequests,key)) {
      const body = usageRequests[key as keyof typeof usageRequests];
      const {epoch,requestId} = raw.response;
      const reply = currentReply(names[key],raw.response,{epoch,requestId,body},epoch,requestId);
      verify(reply?.ok && isDeepStrictEqual(reply.data,raw.response.data),key+" usage detail");
      if (prior) verify(prior.ok && isDeepStrictEqual(prior.data,reply.data),key+" task order");
    }
    seen.push(raw.caseId);
  }
  verify(!repeated.size,"both task orders");
  for(const key of Object.keys(names) as Case[])verify(rows.has(key),key);
  function data<K extends Case>(key:K):Data<K> {
    const row=rows.get(key)!;
    verify(row.ok,key);
    return row.data as Data<K>;
  }
  function error(key:Case,code:string,intake:string) {
    const row=rows.get(key)!;
    verify(!row.ok && row.error.code===code && row.error.intake===intake,key);
    return row.error;
  }
  const picks=data("F1").selections,accepted=data("F2"),parsed=data("F3"),cancelled=data("F4");
  verify(picks.length===2 && picks[0].selectionId!==picks[1].selectionId,"F1");
  verify(accepted.state==="accepted" && parsed.uploadId===accepted.uploadId && parsed.parseState==="parsed","F2/F3");
  verify(cancelled.state==="cancelled" && cancelled.uploadId!==accepted.uploadId,"F4");
  const first=data("F5");
  const source=data("F6").items.find(m=>m.messageId===first.messageId);
  verify(first.intake==="accepted" && source?.origin==="user" && source.uploadIds.length===1 &&
    source.uploadIds[0]===accepted.uploadId,"F5/F6");
  const library=data("F7").items;
  verify(library.length===1 && library[0].kind==="upload" && library[0].messageId===first.messageId &&
    library[0].ref.uploadId===accepted.uploadId && data("F8").ref.uploadId===accepted.uploadId,"F7/F8");

  const b=data("B1"),lookup=data("B2"),received=data("B4");
  const target=b.links[0]?.taskId;
  verify(target && b.intake==="accepted" && b.links.length===1 && b.links[0].revision==="2" &&
    b.links[0].received==="1","B1");
  for(const row of [lookup,received])verify(row.inputId===b.inputId && row.messageId===b.messageId &&
    row.intake==="accepted" && row.links[0]?.taskId===target && row.links[0].revision==="2","B2/B4");
  verify(received.links[0].received==="2","B4");
  for(const id of ["B3","B3-STALE"] as const)
    verify(error(id,"INPUT_CONFLICT","accepted").inputId===b.inputId,id);
  const stale=error("B5","STALE_REVISION","notAccepted");
  verify(stale.taskId===target && stale.revision==="2","B5");
  const before=data("D1").tasks,after=data("D2").tasks;
  const a=before.find(t=>t.sourceId===first.messageId);
  const newer=data("D3"),older=data("D4");
  const task=after.find(t=>t.taskId===target);
  verify(a?.latest && a.taskId!==target && after.find(t=>t.taskId===a.taskId)?.latest?.assetId===a.latest.assetId,"D1/A");
  verify(task?.latest && task.latest.assetId===newer.ref.assetId && task.latest.sha256===newer.ref.sha256 &&
    newer.ref.parentId===b.messageId && older.ref.parentId===task.sourceId &&
    newer.ref.taskId===target && older.ref.taskId===target && older.ref.revision==="1" &&
    newer.ref.revision==="2" && newer.ref.assetId!==older.ref.assetId && newer.text!==older.text,"D2/D3/D4");
  for(const key of ["D5","D5-OTHER","D5-RESTART"] as const)error(key,"NOT_FOUND","notApplicable");
  for(const key of ["H2","H2-REOPEN"] as const) {
    const wait=error(key,"STALE_WAIT","notAccepted");
    verify(data("H1").tasks.some(t=>t.taskId===wait.taskId && t.state==="waiting" && t.waiting!==null),key);
  }

  const busy=error("B6-BUSY","UNCONFIRMED","unknown");
  const lost=error("B6","UNCONFIRMED","unknown"),unknown=data("B6-LOOKUP");
  verify(lost.inputId && lost.inputId!==busy.inputId && unknown.inputId===lost.inputId &&
    unknown.intake==="unknown" && unknown.messageId===null && !unknown.links.length,"B6-LOOKUP");
  const restored=data("B2-RESTART"),asset=data("D3-RESTART").ref;
  verify(restored.inputId===busy.inputId && restored.intake==="accepted" &&
    restored.links[0]?.taskId===asset.taskId && restored.messageId===asset.parentId &&
    error("B3-RESTART","INPUT_CONFLICT","accepted").inputId===busy.inputId,"restart");
  const work = data("message-work").items.find(item => item.origin === "work" && item.turnId);
  const main = data("message-main").items.find(item => item.origin === "report" && item.turnId === work?.turnId);
  verify(work?.taskId && main && main.taskId === null && main.replyTo === work.replyTo &&
    main.text === work.text && !main.assets.length && !work.assets.length &&
    data("message-task").tasks.some(item => item.taskId === work.taskId && item.sourceId === work.replyTo &&
      item.state === "finished" && item.received === item.revision && !item.latest), "message delivery");
  const initial = data("CC01-full").tasks;
  const next = data("CC02-next").tasks;
  const receipt = data("CC02-receipt");
  const fifth = next.find(item => item.sourceId === receipt.messageId);
  verify(data("CC01-limit").items.length && initial.length === 4 && next.length === 5 &&
    initial.every(item => next.some(row => row.taskId === item.taskId)) &&
    next.every(item => item.state === "running" && item.received === "1"), "CC01/02 capacity");
  verify(fifth && !initial.some(item => item.taskId === fifth.taskId) &&
    receipt.intake === "accepted" && receipt.links.length === 1 && receipt.links[0].taskId === fifth.taskId &&
    data("CC02-remounted").tasks.some(item => isDeepStrictEqual(item,fifth)) &&
    data("CC02-progress").items.length &&
    data("CC02-after").tasks.some(item => item.taskId === fifth.taskId && item.state === "running"),
    "CC02 remounted task");
  return seen.sort();
}
