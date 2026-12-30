import {useTranslation} from "react-i18next";
import {figures} from "./metrics";
import {full,type Usage,type Details,type Period} from "./model";

export function UsageSummaryView({current,totals,period}:{current?:Usage;totals?:Details["totals"];period:Period}) {
  const {t}=useTranslation("usage");
  const values=figures(full(totals?.inputTokens),full(totals?.outputTokens),full(totals?.cachedTokens));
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
      <div className="grid grid-cols-1 gap-x-4 gap-y-2 @min-[18rem]:grid-cols-2">
        {(["input","cached","output"] as const).map(key=>
          <div key={key} className="flex min-w-0 items-baseline justify-between gap-3">
            <span className="truncate text-aux text-muted-foreground" title={t(key)}>{t(key)}</span>
            <span className="min-w-0 font-mono text-aux text-foreground tabular-nums [overflow-wrap:anywhere]">{values[key]??"—"}</span>
          </div>)}
      </div>
    </div>
  </section>;
}
