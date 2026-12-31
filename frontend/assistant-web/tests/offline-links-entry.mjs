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
