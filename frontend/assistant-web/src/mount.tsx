import {workspaceSession} from "./assistant-api/workspace-reads";
import {createRoot} from "react-dom/client";
import type {Port} from "@flowy/desktop-bridge";
import {SessionController} from "./assistant-api/session";
import {DetailContext,type Details,type Period} from "./usage-dashboard/model";
import {Workspace} from "./Workspace";
import "./i18n";
import "@flowy/design-system/styles.css";

type Projection={epoch:string;periods:Partial<Record<Period,Details>>};
export function mountIdentity(node:HTMLElement,port:Port) {
  return renderWorkspace(node,new SessionController(port,"p0"),null);
}
export function mount(node:HTMLElement,port:Port,details:Projection|null=null) {
  return renderWorkspace(node,workspaceSession(port),details);
}
function renderWorkspace(node:HTMLElement,app:SessionController,details:Projection|null) {
  const root=createRoot(node);
  root.render(<DetailContext.Provider value={details}><Workspace app={app}/></DetailContext.Provider>);
  return ()=>{root.unmount();app.stop();};
}
