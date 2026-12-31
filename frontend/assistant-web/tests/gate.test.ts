import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router-dom";
import "../src/i18n";
import { AuthGate } from "../src/auth/AuthGate";
import { SessionController } from "../src/assistant-api/session";

function render(state:string, path:string) {
  const app = new SessionController({send:async()=>{throw Error("render invoked IPC")},listen:async()=>()=>{}});
  app.view = {session:{state, epoch:"guest",profile:null}};
  return renderToStaticMarkup(createElement(MemoryRouter, {initialEntries:[path]},createElement(AuthGate,{app})));
}
test("PV02 all deep links remain behind the identity gate",()=>{
  for(const path of ["/","/settings","/library","/tasks","/routines","/routines/example","/usage","/apps/morning-brief","/apps","/app-details/morning-brief","/settings/connections","/full/apps/morning-brief","/install-app/example","/remix-app","/onboard","/assistants","/sessions","/settings/models","/settings/advanced","/settings/shortcuts"]) {
    expect(render("signedOut",path)).toContain('type="email"');
    for(const state of ["checking","unverified"]) expect(render(state,path)).not.toContain("type=\"email\"");
    expect(render("signedOut",path)).not.toContain("<nav");
  }
});

import { FlowyShellLayout } from "../src/shell/FlowyShellLayout";
test("signed-in shell keeps personal usage separate from account and chat",()=>{
  const app = new SessionController({send:async()=>undefined,listen:async()=>()=>{}});
  app.view = {session:{state:"signedIn",epoch:"one",profile:{displayName:"Test A",plan:null}}};
  const output = renderToStaticMarkup(createElement(MemoryRouter,{initialEntries:["/usage"]},createElement(FlowyShellLayout,{app})));
  expect(output).toContain("Test A");
  expect(output).toContain("—");
  expect(output).not.toContain("Rome");
});

import {checkSource} from "../../checks/boundaries";
test("scale preference permits only the literal designated key",()=>{
  expect(()=>checkSource("assistant-web","prefs.ts",'localStorage.setItem("flowy-ui-scale-secret","large")')).toThrow();
  checkSource("assistant-web","prefs.ts",'localStorage.setItem("flowy-ui-scale","large")');
});

import { ConciergeGroup } from "../src/chat/ConciergeGroup";
test("PV07 formatted main responses are inert and preserve visible fault text",()=>{
  const html=renderToStaticMarkup(createElement(ConciergeGroup,{message:{
    messageId:"one",taskId:null,turnId:null,replyTo:null,origin:"main",createdAt:"2026-01-01T00:00:00Z",
    text:"**provider_failure** [example](https://example.invalid) ![photo](https://example.invalid/p.png) <iframe src='https://example.invalid'></iframe>",
    uploadIds:[],assets:[],
  }}));
  expect(html).toContain('data-streamdown="strong"');
  expect(html).toContain("provider_failure");
  expect(html).not.toMatch(/<(img|iframe|script|a)\b/i);
});

import {readFileSync} from "node:fs";
import {FileContext,OutputsPanel} from "../src/files/OutputsPanel";
import {FileStore} from "../src/assistant-api/files";
test("task forward retains source identity without repeating main's latest file or task action",()=>{
  const port={send:async()=>undefined,listen:async()=>()=>{}};
  const app=new SessionController(port);
  const cases=JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
  const snapshot=cases.find((c:{caseId:string})=>c.caseId==="D2").response.data;
  const task=snapshot.tasks[1];
  app.view={snapshot};
  app.files=new FileStore(port,"one",()=>{});
  function render(forward:boolean){
    return renderToStaticMarkup(createElement(FileContext.Provider,{value:app},createElement(OutputsPanel,{
      message:{messageId:task.sourceId,taskId:forward?task.taskId:null,turnId:null,replyTo:null,
        origin:forward?"forward":"user",text:"request",uploadIds:[],assets:[],createdAt:"2026-12-01T00:00:00Z"},
    })));
  }
  expect(render(false)).toContain("open-source-task");
  expect(render(false)).toContain(task.latest.name);
  expect(render(true)).not.toContain("<button");
  app.stop();
});
