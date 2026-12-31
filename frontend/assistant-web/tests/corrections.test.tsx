import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { existsSync, readFileSync } from "node:fs";
import { useKeepApiProvider, usePatchSettings, useSystemUpgrade, useDeviceManage, revealMicrophones } from "../src/shell/settings/lib/settings-offline";
import { addAppToDesktop, assignShareShortcut } from "../src/apps/lib/apps-offline";
import { useTeamSlack } from "../src/connections/lib/connections-offline";
import { SetupRenderer } from "../src/onboard/setup-renderer";
import {projectOutputs} from "../src/files/outputs/project-outputs";
import { Transcript } from "../src/assistant-api/transcript";
import { FileContext, OutputsPanel } from "../src/files/OutputsPanel";
import type { SessionController } from "../src/assistant-api/session";
import type { Port } from "../../desktop-bridge/src/protocol";

const path = (name:string) => "frontend/assistant-web/src/"+name;
test("R01 no parallel session coordinator",()=>{
  expect(existsSync(path("assistant-api/workspace-reads.ts"))).toBe(false);
});
test("R04 setup never publishes an external link",()=>{
  const url="https://example.invalid/unauthorized";
  const html=renderToStaticMarkup(<SetupRenderer state={{status:"awaiting-redirect",url}}
    busy={false} error={null} onSubmit={()=>{}} onCancel={()=>{}} onRetry={()=>{}}/>);
  expect(html).not.toContain(url);
  expect(html).toContain("disabled");
});
for(const [name,call] of Object.entries({
  remove:()=>useDeviceManage().remove("device"),
  rename:()=>useDeviceManage().rename("device","name"),
  connect:()=>useTeamSlack().connect(),
  disconnect:()=>useTeamSlack().disconnect(),
  revealMicrophones,
  addAppToDesktop:()=>addAppToDesktop({} as Parameters<typeof addAppToDesktop>[0]),
  assignShareShortcut:()=>assignShareShortcut({} as Parameters<typeof assignShareShortcut>[0]),
})) test("R05 reject "+name,async()=>{await expect(call()).rejects.toMatchObject({status:501,code:"UNAVAILABLE"})});
test("R06 trend cannot obtain raw charts through usage",()=>{
  expect(readFileSync(path("sessions/SessionsTrendChart.tsx"),"utf8").includes("usage-dashboard/ProjectDashboard")).toBe(false);
});
test("R07 no excluded zoom package",()=>{
  expect(readFileSync("frontend/design-system/package.json","utf8")).not.toContain("react-medium-image-zoom");
});

for(const [taskId,assetTask,visible] of [
  ["task-a","task-a",true],["task-a","task-b",false],[null,"task-b",true],
] as const) test("R03 "+taskId+" / "+assetTask,async()=>{
  const name=assetTask==="task-b"?"B-only.txt":"A-only.txt";
  const message={messageId:"message-a",taskId,turnId:null,replyTo:null,origin:taskId?"work":"main",
    text:"synthetic",uploadIds:[],assets:[{taskId:assetTask,parentId:"parent-b",assetId:"asset-b",
    revision:"1",name,mediaType:"text/plain",sha256:"1".repeat(64)}],createdAt:"2026-01-01T00:00:00Z"};
  const port:Port={listen:async()=>()=>{},send:async(_command,{v,requestId,epoch})=>
    ({v,requestId,epoch,ok:true,data:{items:[message],nextCursor:null}})};
  const chat=new Transcript(port,"e1",taskId,()=>{});
  await chat.refresh();
  expect(chat.view.messages).toHaveLength(1);
  expect(chat.view.messages[0].assets).toEqual(visible ? message.assets : []);
  const app={files:{},view:{}} as SessionController;
  const html=renderToStaticMarkup(<FileContext.Provider value={app}>
    <OutputsPanel message={chat.view.messages[0]}/></FileContext.Provider>);
  expect(html.includes(name)).toBe(visible);
  if(!visible)expect(html).not.toContain("<button");
  expect(projectOutputs(chat.view.messages,[],null).length).toBe(visible?1:0);
  chat.close();
});

test("R03 aggregate cannot promote a foreign latest asset",()=>{
  const latest={taskId:"task-b",parentId:"parent-b",assetId:"asset-b",revision:"2",
    name:"B-only.txt",mediaType:"text/plain",sha256:"1".repeat(64)};
  expect(projectOutputs([],[{taskId:"task-a",title:"A",latest}],null)).toEqual([]);
});

test("R05 synchronous offline settings mutations cannot report success",()=>{
  const calls:Array<()=>void>=[];
  function Controls(){
    const keep=useKeepApiProvider(), patch=usePatchSettings(), system=useSystemUpgrade();
    calls.push(()=>keep(null),()=>patch({}),()=>system.upgrade("next"));
    return null;
  }
  renderToStaticMarkup(<Controls/>);
  expect(calls.map(call=>{
    try {call();return 200;} catch(error){return (error as {status:number}).status;}
  })).toEqual([501,501,501]);
});
