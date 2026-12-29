import {useTranslation} from "react-i18next";
import {figures} from "../../usage-dashboard/metrics";
import {full,type Usage,type Details,type Period} from "../../usage-dashboard/model";

export function UsageSummaryView({current,totals,period}:{current?:Usage;totals?:Details["totals"];period:Period}) {
  const {t}=useTranslation("usage");
  const values=figures(full(totals?.inputTokens),full(totals?.outputTokens),full(totals?.cachedTokens));
  const cards=[
    ["now",current?.balance.value,current?.balance.state],
    ["spent",totals?.spent.value,totals?.spent.state],
    ["tokens",values.tokens],["hit",values.hit],
  ] as const;
  return <div className="usage-cards">{cards.map(([key,value,state])=>
    <section key={key}>
      <span>{t(key)}</span>
      {key==="now"?<output>{value??"—"}</output>:<strong title={value??undefined}>{value??"—"}</strong>}
      <small>{key==="now"?t("at")+" "+(current?.asOf??"—"):t(period)}
        {state==="partial"?" · "+t("partial"):value==null?" · "+t("unknown"):""}</small>
    </section>)}</div>;
}
