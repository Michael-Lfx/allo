import {useContext,useEffect,useId,useState} from "react";
import {useNavigate} from "react-router-dom";
import {useTranslation} from "react-i18next";
import {Button, SegmentedControl, Skeleton, Table, TableBody, TableRow, TableHeader, TableCell, TableHead} from "@flowy/design-system";
import {BarChart,Bar,Cell,ResponsiveContainer,Tooltip,XAxis,YAxis} from "recharts";
import type {SessionController} from "../assistant-api/session";
import {DetailContext,useUsageDetail,full,type Period,type Usage} from "./model";
import {figures,localDay,series,shares} from "./metrics";
import {UsageSummaryView} from "./UsageSummaryView";

const dashboardClassName =
  "@container/project-dashboard flex h-full min-h-0 flex-col bg-surface font-sans text-ui text-foreground antialiased [text-rendering:optimizeLegibility]";
const dashboardBodyClassName =
  "flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-8 pt-5 pb-6 @max-[640px]/project-dashboard:px-6 @max-[640px]/project-dashboard:py-5 @max-[480px]/project-dashboard:p-5";
const panelGridClassName =
  "grid shrink-0 grid-cols-[minmax(280px,1fr)_minmax(320px,1.4fr)] gap-4 @max-[640px]/project-dashboard:grid-cols-1";
const heroClassName = "flex shrink-0 items-start gap-3 py-1";
const heroTitleClassName = "m-0 truncate text-title text-foreground";
const panelHeaderClassName = "flex shrink-0 items-end justify-between gap-3";
const sectionTitleClassName = "m-0 text-section whitespace-nowrap text-foreground";
const sectionSubtitleClassName = "mt-1 text-aux whitespace-nowrap text-subtle-foreground";
const panelClassName = "flex h-[280px] flex-col rounded-12 border border-border bg-surface p-4";
const axisNumberFormat = new Intl.NumberFormat("en", {
  maximumSignificantDigits: 3,
  notation: "compact",
});

// Keep all PA columns scrollable, including the breakdown on narrow screens.
const providerCellClassName = "h-11 border-t border-border px-2 py-0 align-middle";
const providerRowLabelClassName = providerCellClassName + " text-left text-ui font-normal text-foreground";
const providerNumericCellClassName =
  providerCellClassName + " text-right font-mono tabular-nums whitespace-nowrap text-foreground";
const providerHeaderCellClassName =
  "h-8 px-2 align-middle text-aux font-normal whitespace-nowrap text-muted-foreground";

const AUXILIARY_CHART_TEXT = {
  fill: "var(--subtle-foreground)",
  fontFamily: "var(--font-mono)",
  fontSize: "var(--text-aux)",
  fontWeight: "var(--text-aux--font-weight)",
  letterSpacing: "var(--text-aux--letter-spacing)",
  lineHeight: "var(--text-aux--line-height)",
};

function ShareBar({ value }: { value: string }) {
  // Display the percentage already calculated by PA, never recompute totals here.
  const share = Number.parseFloat(value) / 100;
  return (
    <span className="flex min-w-28 items-center gap-3 @max-[480px]/project-dashboard:gap-2">
      <span className="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-surface-muted @max-[340px]/project-dashboard:hidden">
        <span
          className="block h-full w-full origin-left rounded-full transition-transform duration-200 ease-in-out motion-reduce:transition-none"
          style={{ background: "var(--primary)", transform: `scaleX(${Math.min(1, share)})` }}
        />
      </span>
      <span className="w-10 shrink-0 text-right font-mono text-aux text-muted-foreground">
        {value}
      </span>
    </span>
  );
}

// Only a dated, strictly newer snapshot may supersede the session projection.
function latestBalance(base?:Usage,candidate?:Usage) {
  if (!base) return candidate;
  if (!candidate?.asOf) return base;
  return !base.asOf || Date.parse(candidate.asOf)>Date.parse(base.asOf)?candidate:base;
}

export function ProjectDashboard({app}:{app:SessionController}) {
  const {t}=useTranslation("usage");
  const navigate=useNavigate();
  const patternId=useId();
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
  const daily=useUsageDetail(app,period,"trend",!data);
  const tasks=useUsageDetail(app,period,"tasks",!data)?.taskUsage;
  const days=daily?.trend?.days??[];
  const timeZone=(daily??selected?.value??usage)?.timeZone??null;
  const today=localDay(new Date().toISOString(),timeZone);
  const values=days.map(d=>metric==="spent"?d.spent:d.totalTokens);
  const points=data?series(data.keys,data[metric],today):
    series(days.map(d=>d.day),Object.fromEntries(days.map((d,i)=>[d.day,values[i].value])),today)
      .map((point,i)=>({...point,state:values[i].state}));
  const parts=data?shares(data.sources.map(s=>full(s.spent)),data.complete):null;

  const loading=remote && !selected;
  const fallback=loading
    ? <Skeleton data-usage-placeholder="" aria-hidden="true" className="h-12 w-full shrink-0" />
    : <p className="text-ui text-subtle-foreground">{t("empty")}</p>;
  return <section className={"usage-dashboard "+dashboardClassName}>
    <div className={dashboardBodyClassName}>
      <header className={heroClassName+" flex-wrap justify-between"}>
        <h1 className={heroTitleClassName}>{t("title")}</h1>
        {app.phase==="p1" && <div role="group" className="flex flex-wrap items-center gap-2" aria-label={t("period")}>
          {(["days14","month","all"] as const).map(key=>
            <Button key={key} size="sm" variant={period===key?"default":"ghost"} aria-pressed={period===key}
              onClick={()=>setPeriod(key)}>{t(key)}</Button>)}
        </div>}
      </header>
      {loading && (
        <div data-usage-loading className="flex shrink-0 items-center gap-3">
          <progress className="sr-only" aria-label={t("period")}/>
          <Skeleton className="size-9 shrink-0" />
          <div className="flex min-w-0 flex-1 flex-col gap-2">
            <Skeleton className="h-5 w-40 max-w-full" />
            <Skeleton className="h-4 w-56 max-w-full" />
          </div>
        </div>
      )}
      {period==="all" && !data?.complete && <p>{t("limited")}</p>}
      <div className={panelGridClassName}>
        <UsageSummaryView current={current} totals={totals} period={period}/>
        <section className={panelClassName+" min-w-0 gap-2 @max-[640px]/project-dashboard:h-auto"}>
          <header className={panelHeaderClassName+" flex-wrap"}>
            <div>
              <h2 className={sectionTitleClassName}>{t("trend")}</h2>
              <div className={sectionSubtitleClassName}>{t(metric==="spent"?"charged":"called")} · {timeZone??"—"}
                {days.length>0 && <div>{days[0].day} – {days[days.length-1].day}</div>}</div>
            </div>
            <div className="max-w-full overflow-x-auto" role="group" aria-label={t("trend")}>
              <SegmentedControl<"spent" | "tokens">
                size="sm"
                aria-label={t("trend")}
                value={metric}
                onValueChange={setMetric}
                options={(["spent","tokens"] as const).map(key=>({value:key,label:t(key)}))}
              />
            </div>
          </header>
          {points.some(p=>p.y!==null) && (
            <div data-usage-legend className="flex flex-wrap items-center gap-3 text-aux text-muted-foreground">
              <span className="flex items-center gap-1"><span aria-hidden className="size-2 rounded-2 bg-primary"/>{t(metric)}</span>
              {points.some(p=>p.today && p.y!==null) && <span className="flex items-center gap-1">
                <span aria-hidden className="size-2 rounded-2 bg-primary" style={{backgroundImage:"repeating-linear-gradient(135deg, transparent 0 3px, var(--background) 3px 4px)"}}/>{t("today")}
              </span>}
            </div>
          )}
          {points.some(p=>p.y!==null)?<div className="min-h-[120px] min-w-0 flex-1" role="img" aria-label={t(metric)}>
            <ResponsiveContainer width="100%" height="100%" minWidth={0} initialDimension={{width:560,height:150}}>
              <BarChart data={points} margin={{top:6,right:40,bottom:0,left:0}} barCategoryGap={4} barGap={0} accessibilityLayer>
                <defs>
                  <pattern id={patternId} width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
                    <rect width="6" height="6" fill="var(--primary)"/>
                    <rect width="2" height="6" fill="color-mix(in oklch, var(--background) 65%, transparent)"/>
                  </pattern>
                </defs>
                <XAxis dataKey="key" axisLine={false} tickLine={false} tickMargin={8} tick={AUXILIARY_CHART_TEXT}
                  tickFormatter={key=>points.find(p=>p.key===key)?.today?t("today"):key} minTickGap={22}/>
                <YAxis axisLine={false} tickLine={false} tickMargin={8} width={52} allowDecimals={false}
                  domain={[0,"auto"]} tick={AUXILIARY_CHART_TEXT} tickFormatter={value=>axisNumberFormat.format(value)}/>
                <Tooltip filterNull={false} isAnimationActive={false} cursor={{fill:"var(--surface-hover)",radius:4}}
                  wrapperStyle={{outline:"none",zIndex:10}} content={({active,payload})=>{
                    const point=payload?.[0]?.payload;
                    if(!active || !point)return null;
                    return <div className="pointer-events-none rounded-8 border border-border bg-popover px-2 py-1 text-aux whitespace-nowrap text-popover-foreground shadow-4" role="status">
                      <div className="mb-1 text-aux text-muted-foreground">{point.key}</div>
                      <span className="font-mono text-popover-foreground">{point.exact??t("unknown")}</span>{point.state==="partial" && " · "+t("partial")}
                    </div>;
                  }}/>
                <Bar dataKey="y" name={t(metric)} fill="var(--primary)" radius={[3,3,2,2]} isAnimationActive={false}>
                  {points.map(point=><Cell key={point.key} fill={point.today?"url(#"+patternId+")":"var(--primary)"}/>)}
                </Bar>
              </BarChart>
            </ResponsiveContainer>
          </div>:loading
            ? <Skeleton data-usage-placeholder="" aria-hidden="true" className="min-h-[120px] flex-1" />
            : fallback}
        </section>
      </div>
      <section className="flex shrink-0 flex-col gap-2 rounded-12 border border-border bg-surface p-4">
        <h2 className={sectionTitleClassName}>{t("sources")}</h2>
        {data?.sources.length?<div className="usage-scroll"><Table>
          <TableHeader><TableRow>{["source","input","output","cached","tokens","spent",...(parts?["share"]:[])].map((key,i)=>
            <TableHead key={key} scope="col" className={providerHeaderCellClassName+(i?" text-right":" text-left")}>{t(key)}</TableHead>)}</TableRow></TableHeader>
          <TableBody>{data.sources.map((s,i)=>{
            const f=figures(full(s.inputTokens),full(s.outputTokens),full(s.cachedTokens));
            return <TableRow key={s.source}><TableHead scope="row" className={providerRowLabelClassName}>{t(s.source)}</TableHead>
              {[f.input,f.output,f.cached,f.tokens,full(s.spent)].map((v,j)=><TableCell className={providerNumericCellClassName} key={j}>{v??"—"}</TableCell>)}
              {parts && <TableCell className={providerNumericCellClassName}><ShareBar value={parts[i]}/></TableCell>}</TableRow>;
          })}</TableBody>
        </Table></div>:fallback}
      </section>
      <section className="flex shrink-0 flex-col gap-2 rounded-12 border border-border bg-surface p-4">
        <h2 className={sectionTitleClassName}>{t("local")}</h2>
        {tasks?<div className="usage-scroll">
          <Table>
            <caption className="text-left text-aux text-subtle-foreground">{t("called")}</caption>
            <TableHeader><TableRow>{["task","calls","spent","share"].map((key,i)=>
              <TableHead key={key} scope="col" className={providerHeaderCellClassName+(i?" text-right":" text-left")}>{t(key)}</TableHead>)}</TableRow></TableHeader>
            <TableBody>{[...tasks.items,{...tasks.unassigned,taskId:null,sharePercent:null}].map(row=>{
              const task=snapshot?.tasks.find(item=>item.taskId===row.taskId);
              return <TableRow key={JSON.stringify(row.taskId)}>
                <TableHead scope="row" className={providerRowLabelClassName}>{task?<Button variant="ghost" onClick={()=>{app.selectTask(task.taskId);navigate("/");}}>
                  {task.title} · {task.taskId}</Button>:row.taskId??t("other")}</TableHead>
                {[row.calls,row.spent].map(({state,value},i)=><TableCell className={providerNumericCellClassName} key={i}>
                  {value??t("unknown")}{state==="partial" && " · "+t("partial")}
                </TableCell>)}
                <TableCell className={providerNumericCellClassName}>{row.sharePercent===null?"—":<ShareBar value={row.sharePercent+"%"}/>}</TableCell>
              </TableRow>;
            })}</TableBody>
          </Table>
        </div>:data?.tasks.length?data.tasks.map(row=>{
          const task=snapshot?.tasks.find(item=>item.taskId===row.taskId);
          return <div className="usage-task" key={row.taskId??"unmapped"}>
            {task?<Button variant="ghost" onClick={()=>{app.selectTask(task.taskId);navigate("/");}}>
              {task.title} · {task.taskId}</Button>:t("other")} <span>{row.spent??"—"}</span>
          </div>;
        }):fallback}
      </section>
    </div>
  </section>;
}
