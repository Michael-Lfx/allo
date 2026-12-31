import {useBackendStubs} from "../backend-stubs";
import {useContext,useEffect,useId,useState} from "react";
import {useNavigate} from "react-router-dom";
import {useTranslation} from "react-i18next";
import {Button, SegmentedControl, Skeleton, Table, TableBody, TableRow, TableHeader, TableCell, TableHead} from "@flowy/design-system";
import {BarChart,Bar,Cell,ResponsiveContainer,Tooltip,XAxis,YAxis} from "recharts";
import type {SessionController} from "../assistant-api/session";
import {DetailContext,useUsageDetail,full,type Details,type Period,type Usage} from "./model";
import {figures,localDay,series,shares} from "./metrics";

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
  const backend=useBackendStubs();
  const [period,setPeriod]=useState<Period>("month");
  const [refresh,setRefresh]=useState(0);
  const [metric,setMetric]=useState<"spent"|"tokens">("spent");
  const context=useContext(DetailContext);
  const {usage,session,snapshot}=app.view;
  const data=context && context.epoch===session?.epoch?context.periods[period]:undefined;
  const [result,setResult]=useState<{epoch:string;period:Period;refresh:number;value?:Usage}>();
  const epoch=session?.epoch;
  const [balance,setBalance]=useState<{epoch:string;value:Usage}>();
  const [monthly,setMonthly]=useState<{epoch:string;value:Usage}>();
  useEffect(()=>{setBalance(undefined);setMonthly(undefined);},[app,epoch]);
  // IPC U: the existing trend response includes the authoritative period totals.
  const dailyProjection=useUsageDetail(app,period,"trend",!data,refresh);
  const monthResult=period==="month"?dailyProjection:undefined;
  const remote=app.phase==="p1" && (period!=="month" || refresh>0 || !usage) && !data && !!epoch;
  useEffect(()=>{
    setResult(undefined);
    if(!remote || !epoch || (period==="month" && monthResult===undefined))return;
    let live=true;
    void (period==="month"?Promise.resolve(monthResult??undefined):app.readUsagePeriod(period)).then(value=>{
      if(!live || app.view.session?.epoch!==epoch)return;
      setResult({epoch,period,refresh,value});
      if(period==="month" && value) setMonthly(previous=>({
        epoch,value:latestBalance(previous && previous.epoch===epoch?previous.value:undefined,value)??value,
      }));
      if(value?.asOf) setBalance(previous=>{
        if(previous?.epoch===epoch && latestBalance(previous.value,value)===previous.value)return previous;
        return {epoch,value};
      });
    });
    return ()=>{live=false;};
  },[app,epoch,period,remote,refresh,monthResult]);
  const selected=remote && result?.epoch===epoch && result?.period===period && result.refresh===refresh?result:undefined;
  const totals=period==="month"?latestBalance(usage,monthly && monthly.epoch===epoch?monthly.value:undefined):data?.totals??selected?.value;
  const current=latestBalance(usage,balance && balance.epoch===epoch?balance.value:undefined)??selected?.value;
  const detailKey=JSON.stringify([epoch,period,refresh]);
  const expandable=app.phase==="p1" && !!epoch && !data;
  return <UsageDetails daily={dailyProjection??undefined} key={detailKey} app={app} period={period} enabled={!data}>
    {(daily,tasks)=>{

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
        {app.phase==="p1" && <div className="flex min-w-0 flex-wrap items-center gap-2">
          <div data-usage-period className="max-w-full overflow-x-auto">
            <SegmentedControl<Period> size="sm" aria-label={t("period")} value={period}
              onValueChange={next=>{setPeriod(next);setRefresh(0);}}
              options={(["days14","month","all"] as const).map(value=>({value,label:t(value)}))}/>
          </div>
          {!data && <Button size="sm" variant="outline" disabled={loading}
            onClick={()=>setRefresh(n=>n+1)}>{t(selected && !selected.value?"retry":"refresh")}</Button>}
        </div>}
      </header>
      {selected && !selected.value && <p role="alert" className="text-ui text-muted-foreground">{t("failed")}</p>}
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
        <PeriodMetrics current={current} totals={totals} period={period}/>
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
        {expandable && backend.isSupported("BG-017")?<SourceDetails key={detailKey} period={period}/>:data?.sources.length?<div className="usage-scroll"><Table>
          <TableHeader><TableRow>{["source","input","output","cached","tokens","spent",...(parts?["share"]:[])].map((key,i)=>
            <TableHead key={key} scope="col" className={providerHeaderCellClassName+(i?" text-right":" text-left")}>{t(key)}</TableHead>)}</TableRow></TableHeader>
          <TableBody>{data.sources.map((s,i)=>{
            const f=figures(full(s.inputTokens),full(s.outputTokens),full(s.cachedTokens));
            return <TableRow key={s.source}><TableHead scope="row" className={providerRowLabelClassName}>{t(s.source)}</TableHead>
              {[f.input,f.output,f.cached,f.tokens,full(s.spent)].map((v,j)=><TableCell className={providerNumericCellClassName} key={j}>{v??"—"}</TableCell>)}
              {parts && <TableCell className={providerNumericCellClassName}><ShareBar value={parts[i]}/></TableCell>}</TableRow>;
          })}</TableBody>
        </Table></div>:<p className="text-ui text-subtle-foreground">{t("sourcesUnavailable")}</p>}
      </section>
      <section className="flex shrink-0 flex-col gap-2 rounded-12 border border-border bg-surface p-4">
        <h2 className={sectionTitleClassName}>{t("local")}</h2>
        {expandable && (backend.isSupported("BG-018")?
          <TaskPages key={detailKey} app={app} period={period}/>:
          <p className="text-aux text-muted-foreground">{t("pageLimit")}</p>)}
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
    }}
  </UsageDetails>;
}

function UsageDetails({app,period,enabled,children,daily}:{
  daily?:Usage;
  app:SessionController; period:Period; enabled:boolean;
  children:(daily:Usage|undefined,tasks:Usage["taskUsage"])=>React.ReactNode;
}) {
  const tasks=useUsageDetail(app,period,"tasks",enabled);
  return children(daily,tasks?.taskUsage);
}

// Each instance belongs to just one epoch, period and refresh. These
// optional projections never replace the verified charge and call rows.
function SourceDetails({period}:{period:Period}) {
  const backend=useBackendStubs();
  const {t}=useTranslation("usage");
  const [rows,setRows]=useState<readonly {source:string;tokens:number;cost:number}[]|null>();
  useEffect(()=>{
    let active=true;
    void backend.readUsageSources({period}).then(reply=>{
      if(active)setRows(reply.ok?reply.data:null);
    }).catch(()=>{if(active)setRows(null);});
    return ()=>{active=false;};
  },[backend,period]);
  if(!rows?.length)return <p>{t(rows===undefined?"loading":rows===null?"sourcesUnavailable":"empty")}</p>;
  const amounts=rows.map(row=>checkedCount(row.tokens));
  const fractions=shares(amounts,true);
  return <div className="usage-scroll"><Table>
    <TableHeader><TableRow>{["source","tokens","spent",...(fractions?["tokenShare"]:[])].map(key=>
      <TableHead key={key} scope="col" className={providerHeaderCellClassName}>{t(key)}</TableHead>)}</TableRow></TableHeader>
    <TableBody>{rows.map((row,i)=><TableRow key={row.source}>
      <TableHead scope="row" className={providerRowLabelClassName}>{row.source}</TableHead>
      <TableCell className={providerNumericCellClassName}>{amounts[i]??t("unknown")}</TableCell>
      <TableCell className={providerNumericCellClassName}>{checkedCount(row.cost)??t("unknown")}</TableCell>
      {fractions && <TableCell className={providerNumericCellClassName}><ShareBar value={fractions[i]}/></TableCell>}
    </TableRow>)}</TableBody>
  </Table></div>;
}

function checkedCount(value:number) {
  return Number.isSafeInteger(value) && value>=0?String(value):null;
}

type TaskTokens={taskId:string;title:string;tokens:number};
function TaskPages({app,period}:{app:SessionController;period:Period}) {
  const backend=useBackendStubs();
  const {t}=useTranslation("usage");
  const navigate=useNavigate();
  const [rows,setRows]=useState<readonly TaskTokens[]>([]);
  const [seen,setSeen]=useState<readonly string[]>([]);
  const [next,setNext]=useState<string|null>(null);
  const [request,setRequest]=useState<{cursor:string|null}>({cursor:null});
  const [status,setStatus]=useState<"loading"|"failed"|"ready">("loading");
  useEffect(()=>{
    let active=true;
    setStatus("loading");
    void backend.readUsageTasksPage({period,cursor:request.cursor}).then(reply=>{
      if(!active)return;
      if(!reply.ok){setStatus("failed");return;}
      const {items,nextCursor}=reply.data;
      const combined=[...rows,...items];
      if((nextCursor!==null && (!nextCursor || seen.includes(nextCursor))) ||
          new Set(combined.map(row=>row.taskId)).size!==combined.length) {
        setStatus("failed");
        return;
      }
      setRows(combined);
      if(nextCursor)setSeen([...seen,nextCursor]);
      setNext(nextCursor);
      setStatus("ready");
    }).catch(()=>{if(active)setStatus("failed");});
    return ()=>{active=false;};
    // A click creates a new request. Appending rows must never trigger a read.
  },[backend,period,request]);
  return <section className="space-y-2">
    <h3 className="text-ui">{t("taskTokens")}</h3>
    <ul className="divide-y divide-border">{rows.map(row=>{
      const task=app.view.snapshot?.tasks.find(item=>item.taskId===row.taskId);
      return <li data-page-task key={row.taskId} className="flex items-center justify-between gap-2 py-2">
        {task?<Button variant="ghost" className="min-w-0" onClick={()=>{app.selectTask(task.taskId);navigate("/");}}>
          <span className="truncate">{task.title}</span></Button>:<span className="wrap-anywhere">{row.title}</span>}
        <span className="font-mono">{checkedCount(row.tokens)??t("unknown")}</span>
      </li>;
    })}</ul>
    {status==="loading"?<p>{t("loading")}</p>:status==="failed"?<>
      <p>{t("pageFailed")}</p><Button variant="outline" onClick={()=>setRequest({...request})}>{t("retry")}</Button>
    </>:next?<Button variant="outline" onClick={()=>setRequest({cursor:next})}>{t("moreTasks")}</Button>:
      !rows.length?<p>{t("empty")}</p>:null}
  </section>;
}

function PeriodMetrics({current,totals,period}:{current?:Usage;totals?:Details["totals"];period:Period}) {
  const {t}=useTranslation("usage");
  const values=figures(full(totals?.inputTokens),full(totals?.outputTokens),full(totals?.cachedTokens));
  const composition=shares([values.input,values.cached,values.output],true);
  const colors=["bg-primary","bg-primary/50","bg-foreground/70"];
  const cards=[
    ["now",current?.balance.value,current?.balance.state],
    ["spent",totals?.spent.value,totals?.spent.state],
    ["tokens",values.tokens],["hit",values.hit],
  ] as const;
  return <section className="flex min-h-[280px] min-w-0 flex-col gap-3 rounded-12 border border-border bg-surface p-4">
    <div className="usage-cards grid flex-1 grid-cols-2 gap-2">
      {cards.map(([key,value,state])=>
        <section key={key} className="flex min-w-0 flex-col justify-center gap-1 rounded-8 bg-surface-muted p-3 [overflow-wrap:anywhere]">
          <div className="text-aux text-muted-foreground">{t(key)}</div>
          <div className="font-mono text-title text-foreground">
            {key==="now"?<output>{value??"—"}</output>:<strong className="font-normal" title={value??undefined}>{value??"—"}</strong>}
          </div>
          <small className="text-aux text-subtle-foreground">{key==="now"?t("at")+" "+(current?.asOf??"—"):t(period)}
            {state==="partial"?" · "+t("partial"):value==null?" · "+t("unknown"):""}</small>
        </section>)}
    </div>
    <div className="@container">
      {composition && <div data-token-composition aria-hidden className="mb-2 flex h-1.5 overflow-hidden rounded-full">
        {composition.map((width,i)=><span key={i} className={colors[i]} style={{width}}/>)}
      </div>}
      <div className="grid grid-cols-1 gap-x-4 gap-y-2 @min-[18rem]:grid-cols-2">
        {(["input","cached","output"] as const).map((key,i)=>
          <div key={key} className="flex min-w-0 items-baseline justify-between gap-3">
            <span className="truncate text-aux text-muted-foreground" title={t(key)}>{composition && <span aria-hidden className={"mr-1 inline-block size-2 rounded-full "+colors[i]}/>}{t(key)}</span>
            <span className="min-w-0 font-mono text-aux text-foreground tabular-nums [overflow-wrap:anywhere]">{values[key]??"—"}</span>
          </div>)}
      </div>
    </div>
  </section>;
}

export {
  Area,
  CartesianGrid,
  ComposedChart,
  Line,
  ResponsiveContainer,
  Tooltip as ChartTooltip,
  XAxis,
  YAxis,
} from "recharts";
