import {createElement as h} from "react";
import {createRoot} from "react-dom/client";
import {MemoryRouter} from "react-router-dom";
import {SetupRenderer} from "../src/onboard/setup-renderer";
import {useDocumentLinkInterceptor} from "../src/library/file-browser/hooks/useDocumentLinkInterceptor";
import {FileBrowserStoreProvider} from "../src/library/file-browser/store/context";

export function probe(kind){
  const url="https://example.invalid/unauthorized";
  function FileLink(){
    useDocumentLinkInterceptor();
    return h("a",{href:url,target:"_blank"},"Document");
  }
  const state=kind==="redirect"?{status:"awaiting-redirect",url}:
    {status:"presenting",view:{links:[{label:"Document",url},{label:"Internal",url:"/settings"}]}};
  const node=document.body.appendChild(document.createElement("div"));
  node.id="probe";
  createRoot(node).render(h(MemoryRouter,null,kind==="browser"?
    h(FileBrowserStoreProvider,{config:{getRouteSnapshot:()=>({pathname:"/library",search:"",hash:""})}},h(FileLink)):
    h(SetupRenderer,{state,busy:false,error:null})));
}

import {TraceImageView} from "../src/chat/entries/TracePayload";
export function preview(){
  const node=document.body.appendChild(document.createElement("div"));
  node.id="lightbox";
  const image=document.createElement("canvas");
  image.width=80;
  image.height=60;
  image.getContext("2d").fillRect(0,0,80,60);
  createRoot(node).render(h(TraceImageView,{src:image.toDataURL()}));
}

import {VoiceInputRow} from "../src/shell/settings/voice-input-row";
import {AppActionSheet,getAppActionMenuEntries} from "../src/apps/components/app-action-menu";
import {useAppLifecycle} from "../src/apps/lib/apps-offline";
export function offlineControls(){
  const node=document.body.appendChild(document.createElement("div"));
  node.id="controls";
  function Controls(){
    const lifecycle=useAppLifecycle(null);
    const app={id:"probe",version:"1",displayName:"Probe",hasFrontend:true,href:"/apps/probe",
      acceptsSharedText:true,canToggle:true,canRemix:true,canUninstall:true,canPublish:true,canManagePublicAccess:true};
    const entries=getAppActionMenuEntries({app,lifecycle,t:key=>key,disabled:false,pin:{}});
    return h(AppActionSheet,{app,entries,open:true,closeLabel:"Close",onClose:()=>root.render(
      h(VoiceInputRow,{failed:false,info:{available:true,place:"local"}}))});
  }
  const root=createRoot(node);
  root.render(h(MemoryRouter,null,h(Controls)));
}

import {SessionsTrendChart} from "../src/sessions/SessionsTrendChart";
export function sessionChart(){
  const node=document.body.appendChild(document.createElement("div"));
  node.id="chart-probe";
  node.style.cssText="width:600px;position:fixed;top:0;background:white;z-index:200";
  const series=[{key:"demo",label:"Synthetic",dimension:{dimension:"agent"}}];
  const buckets=[3,7,4].map((runCount,i)=>({bucket:"2026-02-0"+(i+1),runCount,values:[{key:"demo",runCount}]}));
  createRoot(node).render(h(SessionsTrendChart,{series,buckets,metric:"runs",onSeriesSelect:entry=>node.dataset.selected=entry.key}));
}
