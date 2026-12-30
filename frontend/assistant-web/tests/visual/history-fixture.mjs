import {readFileSync} from "node:fs";

const cases = JSON.parse(readFileSync("docs/contract-v1.examples.json","utf8")).cases;
const fixture = id => cases.find(c => c.caseId === id).response.data;
const history = [
  {role:"user", text:"保留原始文件", createdAt:"2026-12-30T01:51:00Z"},
  {role:"assistant", text:"**Local**\n\n```js\nconst n = 3;\n```", createdAt:"2026-12-30T01:52:00Z"},
];
export const selections = fixture("F1").selections;
export const romeHistory = history.map(({role,text,createdAt},i) => ({
  role,id:"m"+i,sessionId:"demo",content:JSON.stringify([{type:"text", content:text}]),createdAt,
}));
const items = history.map(({role,text,createdAt},i) => ({
  origin:role === "user" ? "user" : "main", messageId:"m"+i, taskId:null, text,createdAt,
  turnId:i ? "md" : null, replyTo:i ? "m0" : null, uploadIds:[], assets:[],
})).reverse();

export function isolatedPort(trace) {
  let signedIn = false;
  return async (name,{v,epoch,requestId,body}) => {
    trace.push(name);
    let data;
    switch (name) {
      case "pa_login_begin": data=fixture("L1"); break;
      case "pa_login_finish": signedIn=true; data=fixture("L2"); break;
      case "pa_session_get": data=fixture(signedIn ? "A1" : "L3"); break;
      case "pa_capabilities_get": data={...fixture("M1"),taskId:body.taskId}; break;
      case "pa_usage_get": data=fixture("U1"); break;
      case "pa_snapshot_get": data=fixture("H1"); break;
      case "pa_messages_get": data={items:body.taskId === null ? items : [],nextCursor:null}; break;
      case "pa_upload_select": data={selections}; break;
      case "pa_upload_accept": data={...fixture("F2"),uploadId:body.uploadId}; break;
      case "pa_input_submit": throw Error("Offline transport failure");
      default: throw Error("Unexpected request "+name);
    }
    return {v,epoch,requestId,ok:true,data};
  };
}
