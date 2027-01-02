import {workspaceProjections} from "./workspace-producer";
export {workspaceProjections};
import { spawnSync } from "node:child_process";
import producerTests from "../../scripts/pa-ipc-producers.json";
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
  // These nine records come from one PaIpc instance in emits_public_projection_cases.
  // Envelope epoch echoes the request. A session payload may introduce a new epoch.
  const guest = rows.get("L1")!.epoch;
  requireFact(guest !== null && guest !== a1.epoch, "guest epoch");
  const expected: Record<string,string|null> = {
    A1:null, L2:guest, L4:guest, A2:a1.epoch, "M1-UNKNOWN":a1.epoch,
    "U1-BALANCE":a1.epoch, E1:a1.epoch, L3:a2.epoch,
  };
  for (const [id, epoch] of Object.entries(expected))
    requireFact(rows.get(id)!.epoch === epoch, "echo " + id);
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

// Mutate one echo at a time, only after the original producer output passed.
// M1 and U1 are independent unit projections with their own epochs.
function verifyEpochVariants(output:string) {
  const cases = ["A1","A2","L1","L2","L3","L4","M1-UNKNOWN","U1-BALANCE","E1"];
  for (const id of cases) {
    const changed = output.split(/\r?\n/).map(line => {
      if (!line.startsWith("pa_case=")) return line;
      const row = JSON.parse(line.slice(8));
      if (row.caseId !== id) return line;
      row.response.epoch = "0193b5a2-37a8-7001-9000-000000000001";
      return "pa_case=" + JSON.stringify(row);
    }).join("\n");
    let rejected = false;
    try { projections(changed); }
    catch (error) {
      if (!(error instanceof Error) || !error.message.startsWith("PV01 producer mismatch ")) throw error;
      rejected = true;
    }
    requireFact(rejected, "accepted wrong epoch " + id);
  }
  console.log("PV01 rejected wrong epoch", cases.join(", "));
}

if (import.meta.main) {
  requireFact(producerTests.length > 0 && producerTests.every(name => /^\w+(?:::\w+)*$/.test(name))
    && new Set(producerTests).size === producerTests.length, "producer selection");
  const result=spawnSync("cargo",["test","--locked","-p","flowy-pa-client","--lib","--test","session",
    "--","--nocapture","--test-threads=1","--exact",...producerTests],{encoding:"utf8",stdio:["ignore","pipe","inherit"]});
  if(result.error) throw result.error;
  requireFact(result.status===0,"Rust tests");
  console.log("Rust → TypeScript",projections(result.stdout).join(", "));
  verifyEpochVariants(result.stdout);
  console.log("Rust → TypeScript P1",workspaceProjections(result.stdout).join(", "));
}
