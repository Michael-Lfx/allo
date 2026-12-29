import { useEffect, useRef, useState } from "react";
import { Rejected, type Brief, type BriefUsage, type Source, type UsagePeriod } from "./morning-brief-api";

export type OpenSource = (source: Source) => void | Promise<void>;

const periods = [["month", "本月"], ["days14", "近 14 天"], ["all", "全部时间"]] as const;
type Query = {
  period: UsagePeriod;
  result?: BriefUsage;
  failed?: boolean;
};

function amount(metric: BriefUsage["spent"], unit: string) {
  if (metric.state === "unknown") return "待核实";
  return (metric.state === "partial" ? "已核 " : "") + metric.value + " " + unit;
}

export function Publication({ brief, latest, openSource, lookupUsage, onError }: {
  brief: Brief; latest: boolean; openSource: OpenSource;
  lookupUsage: (messageId: string, period: UsagePeriod) => Promise<BriefUsage>;
  onError: (error: unknown, message: string) => void;
}) {
  const [missing, setMissing] = useState(false);
  const [query, setQuery] = useState<Query>();
  const sequence = useRef(0);
  useEffect(() => () => { sequence.current++; }, []);
  const close = () => {
    sequence.current++;
    setQuery(undefined);
  };
  const inspect = async (period: UsagePeriod) => {
    const order = ++sequence.current;
    setQuery({ period });
    try {
      const result = await lookupUsage(brief.messageId, period);
      if (sequence.current === order) setQuery({ period, result });
    } catch (error) {
      if (sequence.current !== order) return;
      if (error instanceof Rejected && error.failure.scope === "session") {
        close();
        onError(error, "请重新确认登录。");
        return;
      }
      setQuery({ period, failed: true });
    }
  };
  const view = async (source: Source) => {
    setMissing(false);
    try {
      await openSource(source);
    } catch {
      setMissing(true);
    }
  };
  const [year, month, day] = brief.period.split("-").map(Number);
  return (
    <details className="mb-issue" data-message-id={brief.messageId} open={latest}
      onToggle={event => { if (!event.currentTarget.open) close(); }}>
      <summary>
        <time dateTime={brief.period}>{year} 年 {month} 月 {day} 日</time>
        <span className="mb-muted">{latest && "最新 · "}{brief.sources.length} 项</span>
      </summary>
      <div className="mb-paper">
        <p className="mb-text">{brief.text}</p>
        <div className="mb-links">
          {brief.sources.map((source, index) =>
            <button type="button" key={source.waitId} className="mb-link"
              title={source.prompt}
              onClick={() => void view(source)}>
              查看来源 {index + 1}
              <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
                <path d="M4 12 12 4M5 4h7v7" />
              </svg>
            </button>
          )}
          <button type="button" className="mb-quiet mb-usage-toggle" aria-expanded={!!query}
            onClick={() => query ? close() : void inspect("month")}>
            {query ? "收起用量" : "查看用量"}
          </button>
        </div>
        {query && <section aria-label="本份晨报的个人用量" className="mb-usage">
          <div className="mb-row" role="group" aria-label="调用周期">
            {periods.map(([period, title]) =>
              <button key={period} type="button" aria-pressed={period === query.period}
                onClick={() => { if (period !== query.period) void inspect(period); }}>
                {title}
              </button>
            )}
          </div>
          {query.failed ? <div className="mb-row">
            <p role="alert">暂时无法核对用量。</p>
            <button className="mb-link" type="button" onClick={() => void inspect(query.period)}>重试</button>
          </div> : <div role="status">
            {!query.result ? "正在核对用量…" : query.result.calls.state === "unknown"
              ? "当前账号在此期间暂无可核实的调用记录。"
              : <dl>
                <div><dt>个人消费</dt><dd>{amount(query.result.spent, "积分")}</dd></div>
                <div><dt>模型调用</dt><dd>{amount(query.result.calls, "次")}</dd></div>
              </dl>}
          </div>}
          <p className="mb-muted">
            {query.period === "all" ? "仅可核对近 14 天的调用。" : "按调用日统计本份晨报的用量。"}
          </p>
        </section>}
        {missing && <p role="alert">无法打开原任务。请回到任务列表核对最新状态。</p>}
      </div>
    </details>
  );
}
