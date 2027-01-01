import {createElement} from "react";
import {createRoot} from "react-dom/client";
import {flushSync} from "react-dom";
import {MemoryRouter} from "react-router-dom";
import "../src/i18n";
import {ProjectDashboard} from "../src/usage-dashboard/ProjectDashboard";

const root=createRoot(document.getElementById("root"));
const pending=new Map();
const app={
  briefPort:{send:(_,request)=>new Promise(resolve=>{
    const {epoch,body:{period,detail}}=request;
    if(!detail) throw Error("Unexpected extra usage request");
    if(period==="month" && detail==="trend"){
      pending.set(epoch+period,data=>resolve(data?{...request,ok:true,data:{
        ...data,trend:{from:null,days:[]}}}:null));
      return;
    }
    pending.set(epoch+period+detail,data=>resolve({...request,ok:true,data:{
      ...projection(period,"222","12","2026-04-14T00:00:00Z"),...data}}));
  })},
  phase:"p1",
  readUsagePeriod:period=>new Promise(resolve=>pending.set(app.view.session.epoch+period,resolve)),
};
function projection(period,balance,spent,asOf) {
  const amount=value=>({state:"complete",value});
  return {period,scope:"personal",asOf,timeZone:"UTC",balance:amount(balance),spent:amount(spent),
    inputTokens:amount("0"),outputTokens:amount("0"),cachedTokens:amount("0")};
}
export function login(epoch,balance) {
  app.view={snapshot:{tasks:[{taskId:"a",title:"Draft"}]},session:{epoch,state:"signedIn"},usage:projection("month",balance,"18","2026-04-02T02:00:00Z")};
  flushSync(()=>root.render(createElement(MemoryRouter,null,createElement(ProjectDashboard,{app}))));
}
export function reply(epoch,period,balance,spent,asOf) {
  pending.get(epoch+period)(projection(period,balance,spent,asOf));
}

import {DetailContext} from "../src/usage-dashboard/model";
export function details(epoch,taskUsage) {
  const zero={state:"complete",value:"0"}, partial={state:"partial",value:"71234567890123456"};
  const unknown={state:"unknown",value:null};
  const days=Array.from({length:14},(_,i)=>({day:"2026-04-"+String(i+1).padStart(2,"0"),
    spent:i===13?partial:i===1?unknown:zero,totalTokens:unknown}));
  pending.get(epoch+"days14trend")?.({trend:{from:days[0].day,days}});
  pending.get(epoch+"days14tasks")?.({taskUsage:taskUsage??{
    items:[{taskId:"a",calls:zero,spent:partial,sharePercent:null}],
    unassigned:{calls:unknown,spent:zero}}});
}

export function trend() {
  const keys=["2026-04-01","2026-04-02","2026-04-03"];
  const details={totals:app.view.usage,complete:false,keys,
    spent:Object.fromEntries(keys.map((k,i)=>[k,["0",null,"71234567890123456"][i]])),
    tokens:{},tasks:[],sources:[]};
  const value={epoch:app.view.session.epoch,periods:{month:details}};
  flushSync(()=>root.render(createElement(MemoryRouter,null,
    createElement(DetailContext.Provider,{value},createElement(ProjectDashboard,{app})))));
}

export function fail(epoch,period) { pending.get(epoch+period)(undefined); }

import {BackendStubsProvider,createBackendStubs} from "../src/backend-stubs";
let resolveNext;
export function pages() {
  const backend=createBackendStubs({
    supportedGaps:new Set(["BG-017","BG-018"]),
    readUsageSources:async()=>({ok:true,status:"ok",data:[{source:"Source A",tokens:800,cost:20}]}),
    readUsageTasksPage:async({period,cursor})=>{
      if(period!=="month")return {ok:true,status:"ok",data:{items:[],nextCursor:null}};
      if(cursor==="second")return new Promise(resolve=>{resolveNext=resolve;});
      return {ok:true,status:"ok",data:{items:Array.from({length:16},(_,i)=>({
        taskId:"id-"+i,title:"Item "+i,tokens:i+1})),nextCursor:"second"}};
    }
  });
  flushSync(()=>root.render(createElement(MemoryRouter,null,
    createElement(BackendStubsProvider,{value:backend},createElement(ProjectDashboard,{app})))));
}
export function next() {
  resolveNext({ok:true,status:"ok",data:{items:[{taskId:"id-16",title:"Item 16",tokens:160}],nextCursor:null}});
}
