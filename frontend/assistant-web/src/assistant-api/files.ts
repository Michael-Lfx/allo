import { request, type Port } from "@flowy/desktop-bridge";
import { v7 } from "uuid";
import type { z } from "zod";
import { currentReply, selected, success, type Asset, type LibraryItem, type Upload } from "./decode";

type Target=string|null;
type FileCommand=Extract<keyof typeof success,`pa_upload_${string}`|"pa_library_get"|"pa_asset_open">;
type Draft=Upload & {target:Target; cancelling?:boolean};
export type Reading={name:string; text:string; type:string; revision?:string};
type View={
  drafts:Draft[];
  query:string;
  items:LibraryItem[];
  cursor:string|null;
  searching?:boolean;
  searchFailed?:boolean;
  reading?:Reading;
  readError?:string;
  loading?:boolean;
  selectionError?:{target:Target};
};
const empty=():View=>({drafts:[],query:"",items:[],cursor:null});

export class FileStore {
  private active=true;
  private latest=new Map<string,string>();
  private listeners=new Set<()=>void>();
  private release?:()=>void;
  private selectedIds=new Set<string>();
  dropTarget:Target|undefined;
  view=empty();
  constructor(private port:Port,private epoch:string,private invalidate:()=>void) {}
  subscribe=(fn:()=>void)=>{
    this.listeners.add(fn);
    return ()=>{this.listeners.delete(fn);};
  };
  private update(patch:Partial<View>) {
    if (!this.active) return;
    this.view={...this.view,...patch};
    for (const listener of this.listeners) listener();
  }
  checkpoint() {return this.view.drafts;}
  restore(drafts:Draft[]) {
    this.update({drafts:drafts.map(d=>({...d,state:"unknown",cancelling:false}))});
    return Promise.all(drafts.map(d=>this.check(d.uploadId)));
  }
  close() {
    this.view=empty();
    this.update({});
    this.active=false;
    this.latest.clear();
    this.selectedIds.clear();
    this.listeners.clear();
    this.release?.();
    this.release=undefined;
  }
  async listen(resolveTarget:()=>Target|undefined) {
    const off=await this.port.listen("pa-selected",raw=>{
      if (!this.active) return;
      const event=selected.safeParse(raw);
      const target=resolveTarget();
      if (target!==undefined && event.success && event.data.epoch===this.epoch)
        void this.accept(target,event.data.selections);
    });
    if (!this.active) return off();
    this.release?.();
    this.release=off;
  }
  private async call<C extends FileCommand>(key:string,command:C,body:Record<string,unknown>)
    :Promise<z.output<typeof success[C]>|undefined> {
    if (!this.active) return;
    const {envelope,result}=request(this.port,command,this.epoch,body);
    this.latest.set(key,envelope.requestId);
    try {
      const raw=await result;
      if (this.latest.get(key)!==envelope.requestId) return;
      const reply=currentReply(command,raw,envelope,this.epoch,envelope.requestId);
      if (!reply) throw Error("UNCONFIRMED");
      if (!reply.ok) {
        if (["AUTH_REQUIRED","STALE_EPOCH"].includes(reply.error.code)) {
          this.close();
          this.invalidate();
          return;
        }
        throw Error(reply.error.code);
      }
      return reply.data as z.output<typeof success[C]>;
    } catch(error) {
      if(this.latest.get(key)===envelope.requestId) throw error;
    }
  }
  pending(target:Target) {return this.view.drafts.filter(d=>d.target===target);}
  ready(target:Target,ids:string[]) {
    const pending=this.pending(target);
    return pending.length===ids.length && new Set(ids).size===ids.length &&
      pending.every(d=>ids.includes(d.uploadId) && d.state==="accepted" && !d.cancelling);
  }
  async pick(target:Target,source:"picker"|"paste") {
    this.update({selectionError:undefined});
    try {
      const result=await this.call("selection","pa_upload_select",{source});
      if (result) await this.accept(target,result.selections);
    } catch { this.update({selectionError:{target}}); }
  }
  private async accept(target:Target,selections:{selectionId:string;name:string}[]) {
    await Promise.all(selections.map(async({selectionId,name})=>{
      if (this.selectedIds.has(selectionId)) return;
      this.selectedIds.add(selectionId);
      const uploadId=v7();
      const draft:Draft={target,uploadId,name,state:"receiving",parseState:"pending"};
      this.update({drafts:[...this.view.drafts,draft]});
      await this.apply(uploadId,"pa_upload_accept",{uploadId,selectionId});
    }));
  }
  private replace(uploadId:string,patch:Partial<Draft>) {
    this.update({drafts:this.view.drafts.map(d=>d.uploadId===uploadId?{...d,...patch}:d)});
  }
  private async apply(uploadId:string,command:"pa_upload_accept"|"pa_upload_get"|"pa_upload_cancel",body:{uploadId:string;selectionId?:string}) {
    try {
      const result=await this.call(uploadId,command,body);
      if (!result) return;
      if (result.uploadId!==uploadId) throw Error("Mismatched upload");
      if (result.state==="cancelled") return this.detach([uploadId]);
      if (command==="pa_upload_cancel") throw Error("Cancellation unconfirmed");
      this.replace(uploadId,{...result,cancelling:false});
    } catch { this.replace(uploadId,{state:"unknown",cancelling:false}); }
  }
  detach(ids:string[]) {
    for(const id of ids) this.latest.delete(id);
    this.update({drafts:this.view.drafts.filter(d=>!ids.includes(d.uploadId))});
  }
  async check(uploadId:string) {
    if (this.view.drafts.some(d=>d.uploadId===uploadId && !d.cancelling))
      await this.apply(uploadId,"pa_upload_get",{uploadId});
  }
  async cancel(uploadId:string) {
    if (!this.view.drafts.some(d=>d.uploadId===uploadId && !d.cancelling)) return;
    this.replace(uploadId,{cancelling:true});
    await this.apply(uploadId,"pa_upload_cancel",{uploadId});
  }
  private seenCursors=new Set<string>();
  async search(query:string,more=false):Promise<void> {
    if (more && (!this.view.cursor || this.view.query!==query || this.view.searching)) return;
    if (!more) this.seenCursors.clear();
    const cursor=more?this.view.cursor:null;
    this.update({query,searching:true,searchFailed:false,...(more?{}:{items:[],cursor:null})});
    try {
      const page=await this.call("library","pa_library_get",{query:query||null,cursor});
      if (!page) return;
      if (page.nextCursor && this.seenCursors.has(page.nextCursor)) {
        this.update({searching:false,searchFailed:true,cursor:null});
        return;
      }
      if (page.nextCursor) this.seenCursors.add(page.nextCursor);
      this.update({items:[...this.view.items,...page.items],cursor:page.nextCursor,searching:false});
    } catch (error) {
      if (cursor && error instanceof Error && error.message==="CURSOR_EXPIRED") return this.search(query);
      this.update({searching:false,searchFailed:true});
    }
  }
  dismiss() {
    this.latest.delete("preview");
    this.update({reading:undefined,readError:undefined,loading:false});
  }
  private readAsset(key:string,ref:Asset) {
    return this.call(key,"pa_asset_open",{parentId:ref.parentId,assetId:ref.assetId});
  }
  private verifyAsset(ref:Asset,item:{ref:Asset}) {
    if (item.ref.parentId!==ref.parentId || item.ref.assetId!==ref.assetId ||
        item.ref.taskId!==ref.taskId || item.ref.revision!==ref.revision ||
        item.ref.sha256!==ref.sha256 || item.ref.name!==ref.name || item.ref.mediaType!==ref.mediaType)
      throw Error("ASSET_CHANGED");
  }
  async compare(before:Asset,after:Asset):Promise<[string,string]|undefined> {
    if (before.taskId!==after.taskId || before.name!==after.name ||
        BigInt(before.revision)>=BigInt(after.revision)) throw Error("ASSET_CHANGED");
    const [a,b]=await Promise.all([this.readAsset("compare-before",before),this.readAsset("compare-after",after)]);
    if (!this.active || !a || !b) return;
    this.verifyAsset(before,a);
    this.verifyAsset(after,b);
    return [a.text,b.text];
  }
  async open(ref:Asset|{messageId:string;uploadId:string}) {
    this.update({loading:true,reading:undefined,readError:undefined});
    try {
      if ("assetId" in ref) {
        const item=await this.readAsset("preview",ref);
        if (!item) return;
        this.verifyAsset(ref,item);
        this.update({loading:false,reading:{name:ref.name,type:ref.mediaType,revision:ref.revision,text:item.text}});
      } else {
        const item=await this.call("preview","pa_upload_open",{messageId:ref.messageId,uploadId:ref.uploadId});
        if (!item) return;
        if(item.ref.uploadId!==ref.uploadId) throw Error("ASSET_CHANGED");
        this.update({loading:false,reading:{name:item.ref.name,text:item.text,type:""}});
      }
    } catch(error) {
      const code=error instanceof Error ? error.message : "";
      this.update({loading:false,readError:["NOT_FOUND","ASSET_CHANGED","UNSUPPORTED","PREVIEW_LIMIT"].includes(code)?code:"UNAVAILABLE"});
    }
  }
}
