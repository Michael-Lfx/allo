import { z } from "zod";
import { request, type Port } from "@flowy/desktop-bridge";
import { currentReply, type Message } from "./decode";

const id = z.string().min(1);
const preview = z.object({
  v:z.literal(1), epoch:id, taskId:id.nullable(), turnId:id, messageId:id,
  part:z.string().regex(/^[0-9]+$/),text:z.string(),
});
type Page = {
  messages:Message[];
  previews:z.output<typeof preview>[];
  next:string|null;
  loading:boolean;
  unavailable:boolean;
};
const empty = ():Page => ({messages:[],previews:[],next:null,loading:false,unavailable:false});

export class Transcript {
  view = empty();
  private active = true;
  private release?:()=>void;
  private latest = "";
  private listeners = new Set<()=>void>();
  constructor(private port:Port, private epoch:string, readonly taskId:string|null,private invalidate:()=>void){}
  subscribe = (fn:()=>void) => {
    this.listeners.add(fn);
    return ()=>{this.listeners.delete(fn);};
  };
  private update(patch:Partial<Page>) {
    this.view = {...this.view,...patch};
    for(const fn of this.listeners) fn();
  }
  async start() {
    if (!this.active) return;
    this.update({loading:true});
    try {
      const release = await this.port.listen("pa-text",raw=>{
        if (!this.active) return;
        const parsed = preview.safeParse(raw);
        if (!parsed.success) return;
        const part = parsed.data;
        if (part.taskId!==this.taskId || part.epoch!==this.epoch ||
            this.view.messages.some(m=>m.messageId===part.messageId)) return;
        const previews = [...this.view.previews];
        const index = previews.findIndex(item=>item.messageId===part.messageId);
        if (index<0) previews.push(part);
        else if (previews[index].turnId===part.turnId && BigInt(part.part)>BigInt(previews[index].part))
          previews[index]=part;
        else return;
        this.update({previews});
      });
      if (!this.active) return release();
      this.release = release;
    } catch { /* Preview is optional. The persisted page remains authoritative. */ }
    await this.refresh();
  }
  async refresh(older=false):Promise<void> {
    if (!this.active || (older && (!this.view.next || this.view.loading))) return;
    const cursor = older ? this.view.next : null;
    const command = "pa_messages_get";
    const {envelope,result} = request(this.port,command,this.epoch,{taskId:this.taskId,cursor});
    this.latest = envelope.requestId;
    this.update({loading:true});
    try {
      const raw = await result;
      if (!this.active || this.latest!==envelope.requestId) return;
      const reply = currentReply(command,raw,envelope,this.epoch,this.latest);
      if (!reply) throw Error("Mismatched message page");
      if (!reply.ok) {
        if (reply.error.code==="AUTH_REQUIRED" || reply.error.code==="STALE_EPOCH") {
          this.close();
          this.invalidate();
          return;
        }
        if (older && reply.error.code==="CURSOR_EXPIRED") return this.refresh();
        throw Error("Messages unavailable");
      }
      if (!("items" in reply.data)) throw Error("Missing messages");
      const page = reply.data.items.filter((m):m is Message=>"origin" in m && m.taskId===this.taskId).reverse();
      if (page.length!==reply.data.items.length) throw Error("Wrong message target");
      const ordered = older ? [...page,...this.view.messages] : [...this.view.messages,...page];
      const unique = new Map(ordered.map(m=>[m.messageId,m]));
      const messages = [...unique.values()].sort((a,b)=>Date.parse(a.createdAt)-Date.parse(b.createdAt));
      const previews = this.view.previews.filter(item=>!unique.has(item.messageId));
      this.update({messages,previews,next:reply.data.nextCursor,loading:false,unavailable:false});
    } catch {
      if (this.active && this.latest===envelope.requestId) this.update({loading:false,unavailable:true});
    }
  }
  close() {
    this.active=false;
    this.release?.();
    this.release=undefined;
    this.update(empty());
    this.listeners.clear();
  }
}
