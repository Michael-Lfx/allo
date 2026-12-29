import { createRoot } from "react-dom/client";
import type { Port } from "@flowy/desktop-bridge";
import "@flowy/design-system/styles.css";
import "../src/i18n";
import { SessionController } from "../src/assistant-api/session";
import { Workspace } from "../src/Workspace";
import examples from "../../../docs/contract-v1.examples.json";

if (!import.meta.env.DEV) throw Error("Development preview only");
function fixture(id:string) {
  return examples.cases.find(c => c.caseId === id)!.response;
}
let signedIn = false;
const messages:unknown[]=[];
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
      case "pa_messages_get": data={items:messages.slice().reverse(),nextCursor:null}; break;
      case "pa_input_submit": {
        const messageId=crypto.randomUUID();
        messages.push({messageId,taskId:body.taskId,turnId:null,replyTo:null,origin:"user",
          text:body.text,uploadIds:[],assets:[],createdAt:new Date().toISOString()});
        data={inputId:body.inputId,messageId,intake:"accepted",turnId:null,disposition:null,links:[]};
        pending.set(body.inputId,data);
        if(body.text==="[drop]") throw Error("Simulated lost response");
        break;
      }
      case "pa_input_get": data=pending.get(body.inputId); break;
      case "pa_session_get": data=signedIn?fixture("A1").data:fixture("L3").data; break;
      case "pa_usage_get": data=fixture("U1").data; break;
      case "pa_capabilities_get": data={...fixture("M1").data,taskId:null}; break;
      case "pa_snapshot_get": data=fixture("H1").data; break;
      default: throw Error("Unexpected request");
    }
    return {...header,ok:true,data};
  },
};
createRoot(document.getElementById("root")!).render(<Workspace app={new SessionController(port)}/>);
