import { useState } from "react";
import type { Brief, Source } from "./morning-brief-api";

export type OpenSource = (source: Source) => void | Promise<void>;

export function Publication({ brief, latest, openSource }: {
  brief: Brief; latest: boolean; openSource: OpenSource;
}) {
  const [missing, setMissing] = useState(false);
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
    <details className="mb-issue" data-message-id={brief.messageId} open={latest}>
      <summary>
        <time dateTime={brief.period}>{year} 年 {month} 月 {day} 日</time>
        <span className="mb-muted">{latest && "最新 · "}{brief.sources.length} 项</span>
      </summary>
      <div className="mb-paper">
        <p className="mb-text">{brief.text}</p>
        <div className="mb-links" aria-label="原始任务">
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
        </div>
        {missing && <p role="alert">无法打开原任务。请回到任务列表核对最新状态。</p>}
      </div>
    </details>
  );
}
