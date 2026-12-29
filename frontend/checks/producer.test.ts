import { expect,test } from "bun:test";
import { projections } from "./producer";

test("PV01 no credit for empty, incomplete, duplicated or malformed Rust output",()=>{
  const line='pa_case={"caseId":"A1","command":"pa_session_get","response":{}}';
  for(const log of ["test result: ok",line,line+"\n"+line,"pa_case={"]) {
    expect(()=>projections(log)).toThrow();
  }
});
