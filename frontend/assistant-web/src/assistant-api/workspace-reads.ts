import type {Port} from "@flowy/desktop-bridge";
import {SessionController} from "./session";
import {FileStore} from "./files";
import {currentReply,type Asset} from "./decode";
import type {Transcript} from "./transcript";

// Keep references only for transcripts the UI has already opened. Never
// trigger a transcript load in response to a search.
const opened=new WeakMap<FileStore,Map<string|null,Transcript>>();
export function openVisibleChat(app:SessionController,id:string|null) {
  const chat=app.openChat(id);
  if(chat && app.files){
    const index=opened.get(app.files)??new Map<string|null,Transcript>();
    index.set(id,chat);
    opened.set(app.files,index);
  }
  return chat;
}
export function loadedMessages(app:SessionController) {
  if(!app.files || !app.briefPort || !app.view.snapshot)return [];
  const visible=new Set(app.view.snapshot.tasks.map(task=>task.taskId));
  return Array.from(opened.get(app.files)?.values()??[]).flatMap(chat=>
    (chat.taskId===null || visible.has(chat.taskId)) && !chat.view.unavailable
      ?chat.view.messages.filter(message=>message.taskId===chat.taskId):[]);
}

// The signed-in workspace supplies a read-only comparison operation. Each
// temporary reader uses FileStore.open's exact version checks and cannot
// replace the document in the active reader.
type Compare=(a:Asset,b:Asset)=>Promise<[string,string]|undefined>;
const comparisons=new WeakMap<FileStore,Compare>();
// The outputs sheet owns its reader so it cannot steal the library dialog.
const outputReaders = new WeakMap<FileStore, () => FileStore | undefined>();
export function outputReader(app: SessionController) {
  return app.files ? outputReaders.get(app.files)?.() : undefined;
}
export function workspaceSession(port:Port) {
  const app=new SessionController(port);
  app.subscribe(()=>{
    const files=app.files;
    const epoch=app.view.session?.epoch;
    if(!files || !epoch || comparisons.has(files))return;
    const active=()=>app.files===files && !!app.briefPort && app.view.session?.epoch===epoch;
    outputReaders.set(files,()=>active()?new FileStore(port,epoch,()=>{if(active())void app.start();}):undefined);
    comparisons.set(files,revisionReader(port,epoch,
      active,
      ()=>void app.start()));
  });
  return app;
}
export function compareRevisions(files:FileStore,a:Asset,b:Asset){
  return comparisons.get(files)?.(a,b);
}
export function revisionReader(port:Port,epoch:string,active:()=>boolean,invalidate:()=>void):Compare {
  let sequence=0;
  return async(a,b)=>{
    if(!active())return;
    if(a.taskId!==b.taskId || a.name!==b.name || BigInt(a.revision)>=BigInt(b.revision))
      throw Error("ASSET_CHANGED");
    const current=++sequence;
    const read=async(ref:Asset)=>{
      const reader=new FileStore(port,epoch,()=>{if(active())invalidate();});
      try{
        await reader.open(ref);
        return reader.view;
      } finally {reader.close();}
    };
    const [first,second]=await Promise.all([read(a),read(b)]);
    if(!active() || current!==sequence)return;
    if(!first.reading || !second.reading)throw Error(first.readError??second.readError??"UNAVAILABLE");
    return [first.reading.text,second.reading.text];
  };
}

export async function readMonthlyUsage(app:SessionController) {
  const port=app.briefPort;
  const epoch=app.view.session?.epoch;
  if(!port || !epoch)return;
  const request={v:1 as const,requestId:crypto.randomUUID(),epoch,body:{period:"month"}};
  try{
    const raw=await port.send("pa_usage_get",request);
    if(port!==app.briefPort)return;
    const reply=currentReply("pa_usage_get",raw,request,app.view.session?.epoch??null,request.requestId);
    if(reply?.ok && "period" in reply.data)return reply.data;
    if(reply && !reply.ok && ["AUTH_REQUIRED","STALE_EPOCH"].includes(reply.error.code))void app.start();
  }catch{return undefined;}
}
