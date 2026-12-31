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
