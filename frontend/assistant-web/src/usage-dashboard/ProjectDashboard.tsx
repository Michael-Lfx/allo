import {useContext,useEffect,useState} from "react";
import {useNavigate} from "react-router-dom";
import {useTranslation} from "react-i18next";
import {Button} from "@flowy/design-system";
import {LineChart,Line,ResponsiveContainer,Tooltip,XAxis,YAxis} from "recharts";
import type {SessionController} from "../assistant-api/session";
import {DetailContext,full,type Period,type Usage} from "./model";
import {figures,localDay,series,shares} from "./metrics";
import {UsageSummaryView} from "./UsageSummaryView";

// Only a dated, strictly newer snapshot may supersede the session projection.
function latestBalance(base?:Usage,candidate?:Usage) {
  if (!base) return candidate;
  if (!candidate?.asOf) return base;
  return !base.asOf || Date.parse(candidate.asOf)>Date.parse(base.asOf)?candidate:base;
}

export function ProjectDashboard({app}:{app:SessionController}) {
  const {t}=useTranslation("usage");
  const navigate=useNavigate();
  const [period,setPeriod]=useState<Period>("month");
  const [metric,setMetric]=useState<"spent"|"tokens">("spent");
  const context=useContext(DetailContext);
  const {usage,session,snapshot}=app.view;
  const data=context && context.epoch===session?.epoch?context.periods[period]:undefined;
  const [result,setResult]=useState<{epoch:string;period:Period;value?:Usage}>();
  const epoch=session?.epoch;
  const [balance,setBalance]=useState<{epoch:string;value:Usage}>();
  useEffect(()=>setBalance(undefined),[app,epoch]);
  const remote=app.phase==="p1" && period!=="month" && !data && !!epoch;
  useEffect(()=>{
    setResult(undefined);
    if(!remote || !epoch)return;
    let live=true;
    void app.readUsagePeriod(period).then(value=>{
      if(!live || app.view.session?.epoch!==epoch)return;
      setResult({epoch,period,value});
      if(value?.asOf) setBalance(previous=>{
        if(previous?.epoch===epoch && latestBalance(previous.value,value)===previous.value)return previous;
        return {epoch,value};
      });
    });
    return ()=>{live=false;};
  },[app,epoch,period,remote]);
  const selected=remote && result?.epoch===epoch && result?.period===period?result:undefined;
  const totals=period==="month"?usage:data?.totals??selected?.value;
  const current=latestBalance(usage,balance && balance.epoch===epoch?balance.value:undefined)??selected?.value;
  const timeZone=(selected?.value??usage)?.timeZone??null;
  const today=localDay(new Date().toISOString(),timeZone);
  const points=data?series(data.keys,data[metric],today):[];
  const parts=data?shares(data.sources.map(s=>full(s.spent)),data.complete):null;
  const empty=<p>{t("empty")}</p>;
  return <article className="usage-dashboard">
    <h1>{t("title")}</h1>
    {app.phase==="p1" && <div role="group" aria-label={t("period")}>
      {(["days14","month","all"] as const).map(key=>
        <Button key={key} variant={period===key?"default":"ghost"} aria-pressed={period===key}
          onClick={()=>setPeriod(key)}>{t(key)}</Button>)}
    </div>}
    {remote && !selected && <progress aria-label={t("period")}/>}
    {period==="all" && !data?.complete && <p>{t("limited")}</p>}
    <UsageSummaryView current={current} totals={totals} period={period}/>
    <h2>{t("trend")}</h2>
    <div role="group" aria-label={t("trend")}>
      {(["spent","tokens"] as const).map(key=><Button key={key} variant="outline"
        aria-pressed={metric===key} onClick={()=>setMetric(key)}>{t(key)}</Button>)}
    </div>
    <p>{t(metric==="spent"?"charged":"called")} · {timeZone??"—"}</p>
    {points.some(p=>p.exact!==null)?<ResponsiveContainer width="100%" height={200} minWidth={0}>
      <LineChart data={points} margin={{left:12,right:18,top:14}}>
        <XAxis dataKey="key" tickFormatter={key=>points.find(p=>p.key===key)?.today?t("today"):key} minTickGap={22}/>
        <YAxis hide domain={[0,"auto"]}/>
        <Tooltip content={({active,payload})=>{
          const p=payload?.[0]?.payload;
          return active && p?<div className="usage-tip">{p.key} · {p.exact}</div>:null;
        }}/>
        <Line dataKey="y" stroke="var(--primary)" strokeWidth={2} connectNulls={false} isAnimationActive={false}/>
      </LineChart>
    </ResponsiveContainer>:empty}
    <h2>{t("sources")}</h2>
    {data?.sources.length?<div className="usage-scroll"><table>
      <thead><tr>{["source","input","output","cached","tokens","spent",...(parts?["share"]:[])].map(k=>
        <th key={k}>{t(k)}</th>)}</tr></thead>
      <tbody>{data.sources.map((s,i)=>{
        const f=figures(full(s.inputTokens),full(s.outputTokens),full(s.cachedTokens));
        return <tr key={s.source}><td>{t(s.source)}</td>
          {[f.input,f.output,f.cached,f.tokens,full(s.spent)].map((v,j)=><td key={j}>{v??"—"}</td>)}
          {parts && <td>{parts[i]}</td>}</tr>;
      })}</tbody>
    </table></div>:empty}
    <h2>{t("local")}</h2>
    {data?.tasks.length?data.tasks.map(row=>{
      const task=snapshot?.tasks.find(item=>item.taskId===row.taskId);
      return <div className="usage-task" key={row.taskId??"unmapped"}>
        {task?<Button variant="ghost" onClick={()=>{app.selectTask(task.taskId);navigate("/");}}>
          {task.title} · {task.taskId}</Button>:t("other")} <span>{row.spent??"—"}</span>
      </div>;
    }):empty}
  </article>;
}
