import { expect,test } from "bun:test";
import { projections } from "./producer";

test("PV01 no credit for empty, incomplete, duplicated or malformed Rust output",()=>{
  const line='pa_case={"caseId":"A1","command":"pa_session_get","response":{}}';
  for(const log of ["test result: ok",line,line+"\n"+line,"pa_case={"]) {
    expect(()=>projections(log)).toThrow();
  }
});

import { workspaceProjections } from "./producer";

test("workspace producer cannot substitute P0, missing, malformed or repeated rows for real facts",()=>{
  const line="pa_workspace_case="+JSON.stringify({caseId:"F1",command:"pa_upload_select",
    response:{v:1,epoch:"x",requestId:"r",ok:true,data:{selections:[]}}});
  for (const log of ["pa_case={}","pa_workspace_case={",line,line+"\n"+line,
      line.replace("pa_upload_select","pa_library_get"),line.replace('"x"','"accessToken"')]) {
    expect(()=>workspaceProjections(log)).toThrow(/P1/);
  }
});

test("scenario records cannot replace workspace records or carry malformed data",()=>{
  expect(()=>workspaceProjections("pa_scenario_case={")).toThrow(/malformed/);
  expect(()=>workspaceProjections('pa_scenario_case={"caseId":"F1","command":"pa_upload_select"}')).toThrow(/case list/);
  expect(()=>workspaceProjections('pa_workspace_case={"caseId":"CC01-full","command":"pa_snapshot_get"}')).toThrow(/case list/);
});
