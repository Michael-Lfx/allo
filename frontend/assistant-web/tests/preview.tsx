import {assetPreview} from "../src/mount";
import {AssetPreview} from "../src/files/OutputsPanel";
import {SessionController} from "../src/assistant-api/session";
import { createRoot } from "react-dom/client";
import type { Port } from "@flowy/desktop-bridge";
import "@flowy/design-system/styles.css";
import "../src/i18n";
import { DetailContext, type Details } from "../src/usage-dashboard/model";
import { Workspace } from "../src/Workspace";
import examples from "../../../docs/contract-v1.examples.json";

if (!import.meta.env.DEV) throw Error("Development preview only");
function fixture(id:string) {
  return examples.cases.find(c => c.caseId === id)!.response;
}
let signedIn = false;
const messages:{taskId:unknown;[key:string]:unknown}[]=[];
const pending = new Map<unknown,unknown>();
const port: Port = {
  async listen() { return () => {}; },
  async send(name,{v,epoch,requestId,body}) {
    const header = {v,epoch,requestId};
    let data:unknown;
    switch (name) {
      case "pa_login_begin": data=fixture("L1").data; break;
      case "pa_login_finish":
        if (body.code !== "000000") return {...header,ok:false,error:fixture("L4").error};
        signedIn=true; data=fixture("L2").data; break;
      case "pa_logout": signedIn=false; messages.length=0; pending.clear(); data=fixture("L3").data; break;
      case "pa_upload_select": data=fixture("F1").data; break;
      case "pa_upload_accept": case "pa_upload_get": case "pa_upload_cancel":
        data={...fixture(name==="pa_upload_cancel"?"F4":name==="pa_upload_get"?"F3":"F2").data,uploadId:body.uploadId};break;
      case "pa_upload_open": data={ref:{...fixture("F3").data,uploadId:body.uploadId},text:"**Original**"};break;
      case "pa_library_get": {
        const items=["D4","D3"].map(id=>({kind:"output",messageId:id==="D4"?"m-b1":"m-b2",ref:fixture(id).data?.ref}));
        const match=!body.query || "shenzhen.html".includes(String(body.query));
        data={items:match?[items[body.cursor?1:0]]:[],nextCursor:match && !body.cursor?"p2":null};
        break;
      }
      case "pa_asset_open": data=body.assetId==="asset-b1"?fixture("D4").data:{...fixture("D3").data,
        text:'<script>parent.postMessage("bad","*")</script><img src="https://example.invalid/x"><p>Safe</p>'}; break;
      case "pa_messages_get": data={items:messages.filter(m=>m.taskId===body.taskId).reverse(),nextCursor:null}; break;
      case "pa_input_submit": {
        const messageId=body.text==="[files]"?"m-b1":crypto.randomUUID();
        messages.push({messageId,taskId:body.taskId,turnId:null,replyTo:null,origin:"user",
          text:body.text,uploadIds:body.uploadIds,assets:[],createdAt:new Date().toISOString()});
        data={inputId:body.inputId,messageId,intake:"accepted",turnId:null,disposition:null,links:[]};
        pending.set(body.inputId,data);
        if(body.text==="[files]") messages.push({
          messageId:"m-b2",taskId:null,turnId:null,replyTo:messageId,origin:"report",
          uploadIds:[],assets:[fixture("D3").data?.ref],createdAt:new Date().toISOString(),text:"Report"
        });
        if(body.text==="[markdown]") messages.push({
          messageId:crypto.randomUUID(),taskId:body.taskId,turnId:"md",replyTo:messageId,origin:"main",
          uploadIds:[],assets:[],createdAt:new Date().toISOString(),
          text:"**Local** ![No load](https://example.invalid/no.png) [No link](https://example.invalid/a?x=1&b=2#c) https://example.invalid/b [bad](javascript:alert) [file](file:///tmp/x) [data](data:text/html,abc) <iframe src='https://example.invalid'></iframe>\n\n```js\nconst n = 3;\n```\n\n$$\na^2 + b^2\n$$\n\n```mermaid\ngraph LR\nA --> B\n```"
        });
        if(body.text==="[drop]") throw Error("Simulated lost response");
        break;
      }
      case "pa_input_get": data=pending.get(body.inputId); break;
      case "pa_session_get": data=signedIn?fixture("A1").data:fixture("L3").data; break;
      case "pa_usage_get": data={...fixture("U1").data,...totals,timeZone:"Asia/Shanghai",asOf:"2026-02-14T03:00:00Z"}; break;
      case "pa_capabilities_get": data={...fixture("M1").data,taskId:body.taskId}; break;
      case "pa_snapshot_get": data=fixture("H1").data; break;
      default: throw Error("Unexpected request");
    }
    return {...header,ok:true,data};
  },
};
const exact=(value:string)=>({state:"complete" as const,value});
const totals={inputTokens:exact("400"),outputTokens:exact("50"),cachedTokens:exact("140"),spent:exact("20")};
function period(monthly:boolean):Details {
  const keys=Array.from({length:monthly?6:14},(_,i)=>monthly?"2025-"+(7+i).toString().padStart(2,"0"):
    "2026-02-"+(i+1).toString().padStart(2,"0"));
  const points=(values:number[])=>Object.fromEntries(keys.map((key,i)=>[key,values[i]===-1?null:String(values[i])]));
  return {totals,keys,complete:!monthly,
    spent:points([1,2,0,1,3,-1,2,0,1,2,1,2,3,2]),
    tokens:points([10,20,0,20,70,-1,50,0,20,50,20,50,80,60]),
    sources:[{...totals,source:"cloud"}],tasks:[{taskId:"task-b",spent:"20"}]};
}
const app=new SessionController(port);
createRoot(document.getElementById("root")!).render(
  <DetailContext.Provider value={{epoch:"e1",periods:{month:period(false),days14:period(false),all:period(true)}}}>
    <AssetPreview.Provider value={assetPreview(app,port)}><Workspace app={app}/></AssetPreview.Provider>
  </DetailContext.Provider>);
