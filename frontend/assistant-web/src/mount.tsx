import {createRoot} from "react-dom/client";
import type {Port} from "@flowy/desktop-bridge";
import {SessionController} from "./assistant-api/session";
import {DetailContext,type Details,type Period} from "./usage-dashboard/model";
import {Workspace} from "./Workspace";
import "./i18n";
import "@flowy/design-system/styles.css";

export function mount(node:HTMLElement,port:Port,details:{epoch:string;periods:Partial<Record<Period,Details>>}|null=null) {
  const root=createRoot(node);
  const app=new SessionController(port);
  root.render(<DetailContext.Provider value={details}><Workspace app={app}/></DetailContext.Provider>);
  return ()=>{root.unmount();app.stop();};
}
