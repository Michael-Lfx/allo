import {currentReply} from "../assistant-api/decode";
import {createContext,useEffect,useState} from "react";
import type {SessionController} from "../assistant-api/session";

export type Usage=NonNullable<SessionController["view"]["usage"]>;
export type Period="month"|"days14"|"all";
type Amounts=Pick<Usage,"spent"|"inputTokens"|"outputTokens"|"cachedTokens">;

// Optional presentation overrides used by the isolated preview.
export type Details={
  totals:Amounts;
  complete:boolean;
  keys:string[];
  spent:Record<string,string|null>;
  tokens:Record<string,string|null>;
  sources:(Amounts & {source:"cloud"|"other"})[];
  tasks:{taskId:string|null;spent:string|null}[];
};
export const DetailContext=createContext<{epoch:string;periods:Partial<Record<Period,Details>>}|null>(null);
export const full=(m?:Usage["spent"])=>m?.state==="complete"?m.value:null;

// The session exposes an epoch-bound port that permits pa_usage_get.
export function useUsageDetail(app:SessionController,period:Period,detail:"tasks"|"trend",enabled:boolean,refresh=0) {
  const port=enabled && app.phase==="p1"?app.briefPort:undefined;
  const epoch=app.view.session?.epoch;
  const [result,setResult]=useState<{port:typeof port;epoch:string;period:Period;refresh:number;value:Usage|null}>();
  useEffect(()=>{
    setResult(undefined);
    if(!port || !epoch)return;
    let live=true;
    const finish=(value:Usage|null)=>{
      if(live && app.briefPort===port && app.view.session?.epoch===epoch)
        setResult({port,epoch,period,refresh,value});
    };
    const request={v:1 as const,requestId:crypto.randomUUID(),epoch,body:{period,detail}};
    void port.send("pa_usage_get",request).then(raw=>{
      if(!live || app.briefPort!==port)return;
      const reply=currentReply("pa_usage_get",raw,request,app.view.session?.epoch??null,request.requestId);
      if(reply?.ok && "period" in reply.data && reply.data.period===period)finish(reply.data);
      else if(reply && !reply.ok && ["AUTH_REQUIRED","STALE_EPOCH"].includes(reply.error.code))void app.start();
      else finish(null);
    }).catch(()=>finish(null));
    return ()=>{live=false;};
  },[app,epoch,port,period,detail,refresh]);
  return result && result.port===port && result.epoch===epoch && result.period===period && result.refresh===refresh?result.value:undefined;
}
