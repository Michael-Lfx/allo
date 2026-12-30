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
export function details(epoch) {
  const zero={state:"complete",value:"0"}, partial={state:"partial",value:"71234567890123456"};
  const unknown={state:"unknown",value:null};
  const days=Array.from({length:14},(_,i)=>({day:"2026-04-"+String(i+1).padStart(2,"0"),
    spent:i===13?partial:i===1?unknown:zero,totalTokens:unknown}));
  pending.get(epoch+"days14trend")?.({trend:{from:days[0].day,days}});
  pending.get(epoch+"days14tasks")?.({taskUsage:{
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
