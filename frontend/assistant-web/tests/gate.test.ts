import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router-dom";
import "../src/i18n";
import { AuthGate } from "../src/rome/AuthGate";
import { SessionController } from "../src/assistant-api/session";

function render(state:string, path:string) {
  const app = new SessionController({send:async()=>{throw Error("render invoked IPC")},listen:async()=>()=>{}});
  app.view = {session:{state, epoch:"guest",profile:null}};
  return renderToStaticMarkup(createElement(MemoryRouter, {initialEntries:[path]},createElement(AuthGate,{app})));
}
test("PV02 all deep links remain behind the identity gate",()=>{
  for(const path of ["/","/settings","/library","/usage","/apps/morning-brief"]) {
    expect(render("signedOut",path)).toContain('type="email"');
    for(const state of ["checking","unverified"]) expect(render(state,path)).not.toContain("type=\"email\"");
    expect(render("signedOut",path)).not.toContain("<nav");
  }
});

import { FlowyShellLayout } from "../src/rome/FlowyShellLayout";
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
