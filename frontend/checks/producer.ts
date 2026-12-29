import {workspaceProjections} from "./workspace-producer";
export {workspaceProjections};
import { spawnSync } from "node:child_process";
import { currentReply, decode, totalTokens } from "../assistant-web/src/assistant-api/decode";

const commands:Record<string,string> = {
  A1:"pa_session_get", A2:"pa_session_get", L1:"pa_login_begin", L2:"pa_login_finish",
  L3:"pa_logout", L4:"pa_login_finish", E1:"pa_usage_get", M1:"pa_capabilities_get",
  "M1-UNKNOWN":"pa_capabilities_get", U1:"pa_usage_get", "U1-BALANCE":"pa_usage_get",
};
function requireFact(condition:unknown, name:string): asserts condition {
  if (!condition) throw Error("PV01 producer mismatch " + name);
}

// The only accepted inputs are stdout records emitted by the locked Rust tests.
// Never log response payloads, even on decoding errors.
export function projections(output:string) {
  const rows=new Map<string,ReturnType<typeof decode>>();
  for(const line of output.split(/\r?\n/)) {
    if (!line.startsWith("pa_case=")) continue;
    requireFact(!/private-credential|private-reference|local@example\.test|restricted details|accessToken|refreshToken|access_token|refresh_token/i.test(line),"redaction");
    const {caseId,command,response}=JSON.parse(line.slice(8));
    requireFact(Object.hasOwn(commands,caseId) && commands[caseId]===command && !rows.has(caseId),"case list");
    try { rows.set(caseId,decode(command,response)); }
    catch { throw Error("PV01 invalid response " + caseId); }
  }
  for(const name of Object.keys(commands)) requireFact(rows.has(name),name);
  const data=(id:string)=>{
    const row=rows.get(id)!;
    requireFact(row.ok,id);
    return row.data;
  };
  const l1=data("L1"), l2=data("L2"), l3=data("L3"), a1=data("A1"), a2=data("A2");
  requireFact("challengeId" in l1 && "state" in l2 && l2.state==="signedIn","login");
  requireFact("state" in a1 && a1.state==="signedIn" && a1.epoch===l2.epoch,"A1");
  requireFact("state" in a2 && a2.state==="reauthRequired" && a2.epoch!==a1.epoch,"A2");
  requireFact("state" in l3 && l3.state==="signedOut" && l3.profile===null,"L3");
  const stale=rows.get("E1")!, expired=rows.get("L4")!;
  requireFact(!expired.ok && expired.error.code==="INVALID_INPUT","L4");
  requireFact(!stale.ok && stale.error.code==="STALE_EPOCH" && stale.epoch===a1.epoch,"E1");
  requireFact(currentReply(commands.E1,stale,{...stale,body:{}},a2.epoch,stale.requestId)===null,"late E1");
  const m=data("M1"), missing=data("M1-UNKNOWN");
  requireFact("features" in m && m.features.vision.state==="denied" && m.features.text.state==="available","M1");
  requireFact("features" in missing && missing.features.text.state==="unknown","M1-UNKNOWN");
  const u=data("U1"), b=data("U1-BALANCE");
  requireFact("balance" in u && totalTokens(u)==="9007199254741000" && u.cachedTokens.state==="unknown","U1");
  requireFact("balance" in b && b.balance.value==="0" && b.spent.state==="unknown","U1-BALANCE");
  return [...rows.keys()].sort();
}

if (import.meta.main) {
  const result=spawnSync("cargo",["test","--locked","-p","flowy-pa-client","--lib","--test","session",
    "--","--nocapture","--test-threads=1"],{encoding:"utf8",stdio:["ignore","pipe","inherit"]});
  if(result.error) throw result.error;
  requireFact(result.status===0,"Rust tests");
  console.log("Rust → TypeScript",projections(result.stdout).join(", "));
  console.log("Rust → TypeScript P1",workspaceProjections(result.stdout).join(", "));
}
