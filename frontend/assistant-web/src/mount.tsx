import {FileStore} from "./assistant-api/files";
import {AssetPreview,type PreviewAsset} from "./files/OutputsPanel";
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
  return renderWorkspace(node,new SessionController(port),details,port);
}
function renderWorkspace(node:HTMLElement,app:SessionController,details:Projection|null,port?:Port) {
  const root=createRoot(node);
  const preview=port && assetPreview(app,port);
  root.render(<DetailContext.Provider value={details}><AssetPreview.Provider value={preview}>
    <Workspace app={app}/>
  </AssetPreview.Provider></DetailContext.Provider>);
  return ()=>{root.unmount();app.stop();};
}

export function assetPreview(app:SessionController,port:Port):PreviewAsset {
  return async asset=>{
    const session=app.files;
    const epoch=app.view.session?.epoch;
    if (!session || !epoch || !app.briefPort) return;
    const current=()=>app.files===session && app.view.session?.epoch===epoch && !!app.briefPort;
    const reader=new FileStore(port,epoch,()=>{if(current())void app.start()});
    try {
      await reader.open(asset);
      if (!current()) return;
      if (!reader.view.reading) throw Error(reader.view.readError??"UNAVAILABLE");
      return reader.view.reading;
    } finally {reader.close()}
  };
}
