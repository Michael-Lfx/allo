import type { BriefPort, Source } from "@flowy/morning-brief";
import { briefCommands, request, type Port } from "@flowy/desktop-bridge";
import { QueryClient } from "@tanstack/react-query";
import { currentReply, notification, success } from "./decode";
import type { z } from "zod";
import { FileStore } from "./files";
import { InputQueue } from "./inputs";
import { Transcript } from "./transcript";
import { matchesTarget } from "./task";

type Data<C extends keyof typeof success> = z.output<typeof success[C]>;
type View = {
  session?: Data<"pa_session_get">;
  snapshot?: Data<"pa_snapshot_get">;
  usage?: Data<"pa_usage_get">;
  capabilities?: Data<"pa_capabilities_get">;
  error?: string;
  busy?: boolean;
  challengeId?: string;
};
export class SessionController {
  readonly cache = new QueryClient({defaultOptions:{
    queries:{retry:false, refetchOnWindowFocus:false, refetchOnReconnect:false},
    mutations:{retry:false,networkMode:"always"},
  }});
  private saved?:{
    epoch:string; target?:string; drafts:Map<string|null,string>;
    inputs:ReturnType<InputQueue["checkpoint"]>;
    files:ReturnType<FileStore["checkpoint"]>;
  };
  private polling?:number;
  private unread=new Set<Transcript>();
  private generation = 0;
  private epoch:string|null = null;
  private release?: () => void;
  private listeners = new Set<() => void>();
  private latest = new Map<string,string>();
  private high = -1n;
  private pending = new Map<string,bigint>();
  view:View = {};
  targetTask?:string;
  selectTask(id?:string) {
    if (id!==undefined && !this.view.snapshot?.tasks.some(t=>t.taskId===id)) return;
    this.anchor=undefined;
    this.targetTask=id;
    this.publish({...this.view});
  }
  anchor?:{taskId:string|null;messageId:string;uploadId?:string};

  // LibraryItem has no taskId for uploads. Inspect public messages only, without
  // opening other chats, attaching listeners or retaining unrelated pages.
  async *locateUpload(messageId:string,uploadId:string,signal:AbortSignal):
    AsyncGenerator<void,{taskId:string|null}|undefined> {
    const gen=this.generation;
    const active=()=>!signal.aborted && gen===this.generation && this.view.session?.state==="signedIn" && !!this.files;
    const matches=(m:Data<"pa_messages_get">["items"][number])=>
      m.origin==="user" && m.messageId===messageId && m.uploadIds.includes(uploadId);
    if (!active() || !this.view.snapshot) return;
    const targets=[null,...this.view.snapshot.tasks.map(t=>t.taskId)];
    for (const taskId of targets)
      if (this.chats.get(taskId)?.view.messages.some(matches)) return {taskId};
    let pages=0;
    let failure:Error|undefined;
    for (const taskId of targets) {
      let cursor:string|null=null;
      const seen=new Set<string>();
      let restarted=false;
      while (true) {
        if (!active()) return;
        if (pages===20) {
          yield;
          if (!active()) return;
          pages=0;
        }
        pages++;
        let page:Data<"pa_messages_get">|undefined;
        try { page=await this.read("pa_messages_get",{taskId,cursor}); }
        catch (error) {
          if (!active()) return;
          if (!restarted && cursor && error instanceof Error && error.message==="CURSOR_EXPIRED") {
            restarted=true;
            seen.clear();
            cursor=null;
            // Resume with the first page of this conversation.
            continue;
          }
          failure=error instanceof Error?error:Error("Messages unavailable");
          break;
        }
        if (!active() || !page) return;
        if (page.items.some(m=>m.taskId!==taskId)) throw Error("Wrong conversation");
        if (page.items.some(matches)) return {taskId};
        cursor=page.nextCursor;
        if (!cursor) break;
        if (seen.has(cursor)) { failure=Error("Repeated message cursor"); break; }
        seen.add(cursor);
      }
    }
    if (failure) throw failure;
  }
  files?:FileStore;
  inputs?:InputQueue;
  private taskFeatures=new Map<string,Data<"pa_capabilities_get">["features"]>();
  features(target:string|null) {
    return target===null?this.view.capabilities?.features:this.taskFeatures.get(target);
  }
  async loadFeatures(taskId:string) {
    const gen=this.generation;
    if (this.view.session?.state!=="signedIn") return;
    try {
      const data=await this.read("pa_capabilities_get",{taskId});
      if (!data || gen!==this.generation) return;
      this.taskFeatures.set(taskId,data.features);
    } catch {
      if(gen!==this.generation) return;
      this.taskFeatures.delete(taskId);
    }
    this.publish({...this.view});
  }
  private chats = new Map<string|null,Transcript>();
  readonly drafts = new Map<string|null,string>();
  openChat(taskId:string|null) {
    if (this.phase==="p0" || !this.epoch || this.view.session?.state!=="signedIn") return;
    if (taskId!==null && !this.view.snapshot?.tasks.some(t=>t.taskId===taskId)) return;
    const existing = this.chats.get(taskId);
    if (existing) return existing;
    const chat = new Transcript(this.port,this.epoch,taskId,()=>void this.start());
    this.chats.set(taskId,chat);
    void chat.start();
    return chat;
  }
  private brief?:{epoch:string;port:BriefPort};
  get briefPort() {
    return this.view.session?.state==="signedIn" && this.epoch===this.brief?.epoch && !this.exiting
      ? this.brief?.port : undefined;
  }
  private bindBrief(epoch:string) {
    if (this.brief?.epoch===epoch) return;
    const port:BriefPort={send:async (name,envelope)=>{
      if (this.briefPort!==port || envelope.epoch!==epoch ||
          (name!=="pa_usage_get" && !briefCommands.includes(name))) throw Error("Invalid app request");
      return this.port.send(name,envelope);
    }};
    this.brief={epoch,port};
  }
  async openBriefSource(source:Source,active:()=>boolean) {
    const gen=this.generation;
    if (!this.briefPort || !active()) throw Error("Inactive brief");
    const snapshot=await this.snapshotPages();
    const task=snapshot?.tasks.find(row=>row.taskId===source.taskId);
    if (gen!==this.generation || !active() || !this.briefPort || !snapshot || BigInt(snapshot.seq)<this.high ||
        task?.state!=="waiting" || task.revision!==source.revision || task.waiting?.waitId!==source.waitId)
      throw Error("Stale brief source");
    this.high=BigInt(snapshot.seq);
    this.anchor=undefined;
    this.targetTask=task.taskId;
    this.publish({...this.view,snapshot});
  }
  private confirm(session:Data<"pa_session_get">) {
    if (this.phase==="p1" && session.state==="signedIn") {
      this.bindBrief(session.epoch);
      this.files=new FileStore(this.port,session.epoch,()=>void this.start());
      this.inputs = new InputQueue(this.port,session.epoch,()=>void this.start(),intent=>{
        if (intent.uploadIds.length && (this.features(intent.taskId)?.upload.state!=="available" ||
            !this.files?.ready(intent.taskId,intent.uploadIds))) return false;
        if (intent.kind==="message" && this.features(intent.taskId)?.text.state!=="available") return false;
        if (intent.taskId===null) return true;
        const task=this.view.snapshot?.tasks.find(row=>row.taskId===intent.taskId);
        return !!task && matchesTarget(task,intent);
      },()=>{
        const gen=this.generation;
        for (const chat of this.chats.values()) this.unread.add(chat);
        void this.refreshTasks().then(()=>{if (gen===this.generation) return this.readReports();});
      },intent=>{
        if (intent.kind!=="message") return;
        if (this.drafts.get(intent.taskId)===intent.text) this.drafts.delete(intent.taskId);
        this.files?.detach(intent.uploadIds);
      });
    }
    this.publish({session});
  }
  constructor(private readonly port:Port,readonly phase:"p0"|"p1"="p1") {}
  private exiting = false;
  private get mayLogin() {
    return !this.view.busy && !this.exiting &&
      ["signedOut","reauthRequired"].includes(this.view.session?.state ?? "");
  }
  async begin(email:string) {
    if (!this.mayLogin || !email.trim()) return;
    const gen = this.generation;
    this.publish({session:this.view.session,busy:true});
    try {
      const challenge = await this.read("pa_login_begin",{email:email.trim()});
      if (challenge && gen === this.generation)
        this.publish({session:this.view.session,challengeId:challenge.challengeId});
    } catch (e) {
      if (gen === this.generation) this.publish({session:this.view.session,
        error:e instanceof Error && e.message === "INVALID_INPUT" ? "invalidEmail" : "unavailable"});
    }
  }
  resetChallenge() {
    if (this.mayLogin) this.publish({session:this.view.session});
  }
  async finish(code:string) {
    const {challengeId} = this.view;
    if (!this.mayLogin || !challengeId || !code) return;
    const gen = this.generation;
    this.publish({...this.view,busy:true,error:undefined});
    try {
      const session = await this.read("pa_login_finish",{challengeId,code});
      if (gen !== this.generation || !session) return;
      this.resetScope(session.epoch);
      this.confirm(session);
      if (session.state === "signedIn") await this.hydrate();
    } catch (e) {
      if (gen === this.generation) this.publish({session:this.view.session,
        error:e instanceof Error && e.message === "INVALID_INPUT" ? "invalid" : "unavailable"});
    }
  }
  private exitStatus:"logout"|"exitProbe"|"exitChanged"="exitProbe";
  private async confirmCleanup(gen:number,expected?:string|null) {
    // The host rotates its epoch before it attempts disk cleanup. Never
    // authorize a second write with a signed-in or a guessed generation.
    this.epoch=null;
    let current:Data<"pa_session_get">|undefined;
    try {current=await this.read("pa_session_get",{});}
    catch { /* A failed probe offers only another read. */ }
    if (gen!==this.generation) return false;
    if (current?.state==="signedOut") {
      this.epoch=current.epoch;
      if (expected===current.epoch) return true;
      this.exitStatus="logout";
    } else {
      this.exitStatus=current?.state==="signedIn" || current?.state==="reauthRequired"
        ? "exitChanged":"exitProbe";
    }
    this.publish({error:this.exitStatus});
    return false;
  }
  async retryIdentity() {
    if (this.view.busy) return;
    if (this.exiting && this.exitStatus!=="exitChanged") return this.logout();
    this.exiting=false;
    return this.start();
  }
  async logout() {
    if (this.view.busy || (!this.exiting && (!this.epoch || this.view.session?.state!=="signedIn"))) return;
    const retry=this.exiting;
    if (retry && this.exitStatus==="exitChanged") return;
    const expected=retry && this.exitStatus==="logout"?this.epoch:null;
    this.exiting = true;
    this.exitStatus="exitProbe";
    const gen = ++this.generation;
    this.release?.();
    this.release = undefined;
    this.resetScope(this.epoch);
    this.publish({busy:true});
    if (retry && !await this.confirmCleanup(gen,expected)) return;
    if (gen!==this.generation) return;
    try {
      const session = await this.read("pa_logout",{});
      if (gen !== this.generation) return;
      if (session?.state !== "signedOut") throw Error("Exit not confirmed");
      this.exiting = false;
      this.resetScope(session.epoch);
      const release = await this.watch(gen);
      if (gen !== this.generation) return release();
      this.release = release;
      this.publish({session});
    } catch {
      if (gen!==this.generation) return;
      if (this.exiting) await this.confirmCleanup(gen);
      else this.publish({error:"unavailable"});
    }
  }

  subscribe = (notify:()=>void) => {
    this.listeners.add(notify);
    return () => { this.listeners.delete(notify); };
  };
  private publish(view:View) {
    this.view = view;
    for (const notify of this.listeners) notify();
  }
  suspend() {
    if (this.epoch && this.inputs && this.files && this.view.session?.state==="signedIn")
      this.saved={epoch:this.epoch,target:this.targetTask,drafts:new Map(this.drafts),inputs:this.inputs.checkpoint(),files:this.files.checkpoint()};
    this.stop(true);
  }
  stop(preserve=false) {
    if (!preserve) { this.saved=undefined; this.brief=undefined; }
    ++this.generation;
    this.release?.();
    this.release = undefined;
    this.resetScope(this.exiting ? this.epoch : null);
    this.publish(this.exiting ? {error:this.exitStatus} : {});
  }
  private resetScope(epoch:string|null) {
    this.targetTask=undefined;
    this.anchor=undefined;
    this.files?.close();
    this.files=undefined;
    this.taskFeatures.clear();
    this.inputs?.close();
    this.inputs=undefined;
    for(const chat of this.chats.values()) chat.close();
    this.chats.clear();
    this.unread.clear();
    this.drafts.clear();
    this.cache.clear();
    this.latest.clear();
    this.high = -1n;
    this.pending.clear();
    this.epoch = epoch;
  }
  private watch(gen:number) {
      return this.port.listen("pa-changed", raw => {
        if (this.generation !== gen) return;
        const parsed = notification.safeParse(raw);
        if (!parsed.success) return;
        const {epoch,seq,kind} = parsed.data;
        if (this.epoch && epoch !== this.epoch) return;
        if (kind === "session") {
          // Lock now. A live listener set must not see our replacement during this dispatch.
          this.suspend();
          const next=this.generation;
          queueMicrotask(()=>{if (this.generation===next) void this.connect(next);});
          return;
        }
        const marker = BigInt(seq);
        if (!this.epoch) {
          if (marker > (this.pending.get(epoch) ?? -1n)) this.pending.set(epoch,marker);
          return;
        }
        if (marker <= this.high || this.view.session?.state !== "signedIn") return;
        this.high = marker;
        for (const chat of this.chats.values()) {
          this.unread.add(chat);
          if (chat.taskId!==null) void this.loadFeatures(chat.taskId);
        }
        void this.hydrate();
      });
  }
  async start() {
    if (this.exiting) return;
    const {challengeId,session}=this.view;
    const challenge=challengeId && session && !this.view.busy
      ? {challengeId,epoch:session.epoch,state:session.state}:undefined;
    this.suspend();
    await this.connect(this.generation,challenge);
  }
  private async connect(gen:number,challenge?:{challengeId:string;epoch:string;state:string}) {
    try {
      const release = await this.watch(gen);
      if (gen !== this.generation) return release();
      this.release = release;
      const files=this.saved?.files;
      if (files && (files.selection || files.writes.length)) {
        const pending:Promise<unknown>[]=[...files.writes];
        if (files.selection) pending.push(files.selection.request.result);
        let timer:ReturnType<typeof setTimeout>|undefined;
        try {
          await Promise.race([Promise.allSettled(pending),new Promise<void>(resolve=>{
            timer=setTimeout(()=>{files.selection=undefined;resolve();},30_000);
          })]);
        } finally { clearTimeout(timer); }
        if (gen!==this.generation) return;
      }
      const session = await this.read("pa_session_get",{});
      if (!session || gen !== this.generation) return;
      this.epoch = session.epoch;
      this.high = this.pending.get(session.epoch) ?? -1n;
      this.pending.clear();
      const saved=this.saved;
      this.saved=undefined;
      this.confirm(session);
      if (challenge?.epoch===session.epoch && challenge.state===session.state && this.mayLogin)
        this.publish({session,challengeId:challenge.challengeId});
      if (session.state === "signedIn") {
        const resume=saved?.epoch===session.epoch?saved:undefined;
        if (resume) {
          this.targetTask=resume.target;
          for (const [target,text] of resume.drafts) this.drafts.set(target,text);
          this.inputs?.restore(resume.inputs);
        }
        const uploads=resume?this.files?.restore(resume.files):undefined;
        await Promise.all([this.hydrate(!!resume),uploads]);
      }
    } catch {
      if (gen === this.generation) this.publish({error:"unavailable"});
    }
  }
  private async read<C extends keyof typeof success>(command:C, body:Record<string,unknown>): Promise<Data<C>|undefined> {
    const gen = this.generation;
    const {envelope,result} = request(this.port,command,this.epoch,body);
    const key=JSON.stringify([command,body.taskId,body.period]);
    this.latest.set(key,envelope.requestId);
    let raw;
    try { raw = await result; }
    catch {
      if (gen !== this.generation || this.latest.get(key) !== envelope.requestId) return;
      throw Error("Transport unavailable");
    }
    if (gen !== this.generation || this.latest.get(key) !== envelope.requestId) return;
    const reply = currentReply(command,raw,envelope,this.epoch,this.latest.get(key)!);
    if (!reply) throw Error("Mismatched response");
    if (!reply.ok) {
      if (["AUTH_REQUIRED","STALE_EPOCH"].includes(reply.error.code) &&
          command !== "pa_session_get" && command !== "pa_logout") {
        void this.start();
        return;
      }
      throw Error(reply.error.code);
    }
    return reply.data as Data<C>;
  }
  async readUsagePeriod(period:"days14"|"all") {
    if (this.phase!=="p1" || this.view.session?.state!=="signedIn" || !this.epoch || this.exiting) return;
    try {
      return await this.read("pa_usage_get",{period});
    } catch {
      // A failed read must not replace the monthly projection or affect chat.
      return undefined;
    }
  }
  private async snapshotPages(restart=true):Promise<Data<"pa_snapshot_get">|undefined> {
    const gen=this.generation;
    const first=await this.read("pa_snapshot_get",{});
    if (!first || gen!==this.generation) return;
    const tasks=[...first.tasks];
    const cursors=new Set<string>();
    let cursor=first.nextCursor;
    try {
      while (cursor) {
        if (cursors.has(cursor) || cursors.size>=100) throw Error("Invalid snapshot cursor");
        cursors.add(cursor);
        const page=await this.read("pa_snapshot_get",{cursor});
        if (!page || gen!==this.generation) return;
        if (page.seq!==first.seq || page.mainChatId!==first.mainChatId) throw Error("CURSOR_EXPIRED");
        tasks.push(...page.tasks);
        cursor=page.nextCursor;
      }
      if (new Set(tasks.map(t=>t.taskId)).size!==tasks.length) throw Error("Duplicate task");
      return {...first,tasks,nextCursor:null};
    } catch(error) {
      if (gen!==this.generation) return;
      if (restart && error instanceof Error && error.message==="CURSOR_EXPIRED") return this.snapshotPages(false);
      throw error;
    }
  }
  private async hydrate(recoverInputs=false) {
    if (this.view.session?.state!=="signedIn") return;
    const gen = this.generation;
    async function task<T>(key:keyof View, input:Promise<T|undefined>, apply:(v:T)=>void) {
      try {
        const value = await input;
        if (value && gen === self.generation) apply(value);
      } catch {
        if (gen === self.generation) self.publish({...self.view,[key]:undefined});
      }
    }
    const self = this;
    await Promise.all([
      task("snapshot",this.snapshotPages(),snapshot => {
        if (BigInt(snapshot.seq) < this.high) return;
        this.high = BigInt(snapshot.seq);
        this.publish({...this.view,snapshot});
        void this.readReports();
      }).then(()=>{if (recoverInputs && gen===this.generation) return this.inputs?.reconcile();}),
      task("usage",this.read("pa_usage_get",{period:"month"}),usage =>
        this.publish({...this.view,usage})),
      task("capabilities",this.read("pa_capabilities_get",{taskId:null}),capabilities =>
        this.publish({...this.view,capabilities})),
    ]);
  }
  private async readReports() {
    const reads=[];
    for (const chat of this.chats.values()) {
      if (chat.view.loading) continue;
      if (this.unread.delete(chat) || chat.view.unavailable || chat.view.previews.length)
        reads.push(chat.refresh());
    }
    await Promise.all(reads);
  }
  async reconcile() {
    const gen=this.generation;
    if (this.polling===gen || this.view.session?.state!=="signedIn") return;
    const running=!this.view.snapshot || BigInt(this.view.snapshot.seq)<this.high || this.view.snapshot.tasks.some(task=>
      task.state==="running" || task.state==="queued");
    const pending=this.inputs?.checkpoint().attempts.some(a=>a.status==="unknown");
    const uploads=this.files?.view.drafts.filter(d=>d.state==="receiving" || d.parseState==="pending");
    this.polling=gen;
    try {
      if (running || pending || uploads?.length) {
        await Promise.all([this.refreshTasks(),this.inputs?.reconcile(),
          ...(uploads??[]).map(d=>this.files?.check(d.uploadId))]);
        if (this.generation!==gen) return;
        if (running || pending) for (const chat of this.chats.values()) this.unread.add(chat);
      }
      // A final report may first become visible with the terminal snapshot.
      await this.readReports();
    } finally {if (this.polling===gen) this.polling=undefined;}
  }
  async refreshTasks() {
    if (this.view.session?.state!=="signedIn") return;
    const gen = this.generation;
    try {
      const snapshot = await this.snapshotPages();
      if (!snapshot || gen!==this.generation || BigInt(snapshot.seq)<this.high) return;
      this.high=BigInt(snapshot.seq);
      this.publish({...this.view,snapshot});
    } catch {
      if (gen===this.generation) this.publish({...this.view,snapshot:undefined});
    }
  }
}
