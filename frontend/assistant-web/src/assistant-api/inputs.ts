import { request, type Port } from "@flowy/desktop-bridge";
import { v7 } from "uuid";
import { z } from "zod";
import { currentReply, type Receipt } from "./decode";

const id = z.string().min(1);
const intent = z.strictObject({
  taskId:id.nullable(),
  expectedRevision:z.string().regex(/^[0-9]+$/).nullable(),
  kind:z.enum(["message","pause","resume","stop","approve","decline"]),
  text:z.string(),
  uploadIds:z.array(z.uuidv7().lowercase()),
  waitId:id.nullable(),
}).refine(i=>{
  if ((i.taskId===null)!==(i.expectedRevision===null)) return false;
  if (!i.taskId && (i.kind!=="message" || i.waitId)) return false;
  if (i.kind==="message") return !!i.text.trim() || i.uploadIds.length>0;
  if (i.text || i.uploadIds.length) return false;
  return (i.kind==="approve" || i.kind==="decline") === !!i.waitId;
});
export type Intent = z.input<typeof intent>;
type Attempt = {
  inputId:string;
  intent:Intent;
  status:"pending"|"unknown"|"accepted"|"notAccepted"|"conflict";
  receipt?:Receipt;
  error?:string;
};

// The draft belongs to its target. A transport failure never becomes proof of rejection.
export class InputQueue {
  private attempts = new Map<string|null,Attempt>();
  private active = true;
  private listeners = new Set<()=>void>();
  private settled = new Set<string>();
  constructor(private port:Port, private epoch:string, private invalidate:()=>void,
    private allowed:(input:Intent)=>boolean = ()=>true,
    private refresh:()=>void = ()=>{},private accepted:(intent:Intent)=>void=()=>{}) {}
  answered(input:Intent) {
    return !!input.waitId && this.settled.has(JSON.stringify([input.taskId,input.expectedRevision,input.waitId]));
  }
  subscribe = (listener:()=>void) => {
    this.listeners.add(listener);
    return ()=>{this.listeners.delete(listener);};
  };
  get(target:string|null) { return this.attempts.get(target); }
  private set(value:Attempt) {
    this.attempts.set(value.intent.taskId,value);
    for (const fn of this.listeners) fn();
  }
  checkpoint() {
    return {attempts:[...this.attempts.values()],settled:[...this.settled]};
  }
  restore(saved:ReturnType<InputQueue["checkpoint"]>) {
    this.settled=new Set(saved.settled);
    for(const attempt of saved.attempts)
      this.set(attempt.status==="pending"?{...attempt,status:"unknown"}:attempt);
  }
  async reconcile() {
    await Promise.all([...this.attempts.keys()].map(target=>this.lookup(target)));
  }
  close() {
    this.active=false;
    this.attempts.clear();
    this.settled.clear();
    for(const fn of this.listeners) fn();
    this.listeners.clear();
  }
  async submit(draft:Intent) {
    const status = this.get(draft.taskId)?.status;
    if (!this.active || status==="unknown" || status==="pending") return;
    const value = intent.parse(draft);
    if (!this.allowed(value) || this.answered(value)) return;
    await this.send({inputId:v7(),intent:value,status:"pending"},false);
  }
  async lookup(target:string|null) {
    const prior = this.get(target);
    if (!this.active || prior?.status!=="unknown") return;
    await this.send({...prior,status:"pending"},true);
  }
  private async send(attempt:Attempt,lookup:boolean) {
    const {inputId,intent:body} = attempt;
    this.set(attempt);
    const command = lookup ? "pa_input_get" : "pa_input_submit";
    try {
      const {envelope,result} = request(this.port,command,this.epoch,lookup?{inputId}:{...body,inputId});
      const raw = await result;
      if (!this.active || this.get(body.taskId)!==attempt) return;
      const reply = currentReply(command,raw,envelope,this.epoch,envelope.requestId);
      if (!reply) throw Error("Mismatched response");
      if (!reply.ok) {
        const {code,intake,inputId:failedId} = reply.error;
        if (code==="AUTH_REQUIRED" || code==="STALE_EPOCH") {
          this.close();
          this.invalidate();
          return;
        }
        if (failedId!==inputId || (reply.error.taskId!==null && reply.error.taskId!==body.taskId)) throw Error("Mismatched error");
        const status = code==="INPUT_CONFLICT" ? "conflict" :
          !lookup && intake==="notAccepted" ? "notAccepted" : "unknown";
        this.set({...attempt,status,error:code});
        if (code==="STALE_REVISION" || code==="STALE_WAIT") this.refresh();
        return;
      }
      if (!("inputId" in reply.data) || reply.data.inputId!==inputId) throw Error("Mismatched receipt");
      if (body.taskId!==null && reply.data.links.some(link=>link.taskId!==body.taskId))
        throw Error("Mismatched task");
      if (reply.data.intake==="accepted" && body.waitId)
        this.settled.add(JSON.stringify([body.taskId,body.expectedRevision,body.waitId]));
      this.set({inputId,intent:body,status:reply.data.intake,receipt:reply.data});
      if (reply.data.intake==="accepted") {
        this.accepted(body);
        this.refresh();
      }
    } catch {
      if (this.active && this.get(body.taskId)===attempt)
        this.set({...attempt,status:"unknown",error:"UNCONFIRMED"});
    }
  }
}
