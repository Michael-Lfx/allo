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
export function useUsageDetail(app:SessionController,period:Period,detail:"tasks"|"trend",enabled:boolean) {
  const port=enabled && app.phase==="p1"?app.briefPort:undefined;
  const epoch=app.view.session?.epoch;
  const [result,setResult]=useState<{port:typeof port;epoch:string;value:Usage}>();
  useEffect(()=>{
    setResult(undefined);
    if(!port || !epoch)return;
    let live=true;
    const request={v:1 as const,requestId:crypto.randomUUID(),epoch,body:{period,detail}};
    void port.send("pa_usage_get",request).then(raw=>{
      if(!live || app.briefPort!==port)return;
      const reply=currentReply("pa_usage_get",raw,request,app.view.session?.epoch??null,request.requestId);
      if(reply?.ok && "period" in reply.data)setResult({port,epoch,value:reply.data});
      else if(reply && !reply.ok && ["AUTH_REQUIRED","STALE_EPOCH"].includes(reply.error.code))void app.start();
    }).catch(()=>{/* Leave this section unavailable without dropping the other projection. */});
    return ()=>{live=false;};
  },[app,epoch,port,period,detail]);
  return result && result.port===port && result.epoch===epoch && result.value.period===period?result.value:undefined;
}
