import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, Input, SegmentedControl } from "@flowy/design-system";
import { useBackendStubs, type SessionActivitySummary } from "../backend-stubs";
import { PageShell, PageBody, PageHeader } from "../shell/PageShell";

type Period = "week" | "month" | "all";

export function SessionsPaBridge() {
  const { t } = useTranslation("activity");
  const [period, setPeriod] = useState<Period>("week");
  const [refresh, setRefresh] = useState(0);
  const [query, setQuery] = useState("");
  const backend = useBackendStubs();
  const [result, setResult] = useState<{
    period: Period;
    rows: readonly SessionActivitySummary[] | null;
  }>();
  useEffect(() => {
    let live = true;
    setResult(undefined);
    void backend
      .listSessions({ period })
      .then((r) => {
        if (live) setResult({ period, rows: r.ok ? r.data : null });
      })
      .catch(() => {
        if (live) setResult({ period, rows: null });
      });
    return () => {
      live = false;
    };
  }, [backend, period, refresh]);
  const rows = result?.period === period ? result.rows : undefined;
  const filtered = rows?.filter((row) =>
    row.title.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()),
  );
  const counts = new Map<string, number>();
  for (const row of rows ?? []) {
    const time = Date.parse(row.updatedAt);
    if (!Number.isFinite(time)) continue;
    const day = new Date(time).toISOString().slice(0, 10);
    counts.set(day, (counts.get(day) ?? 0) + 1);
  }
  const days = Array.from(counts).sort(([a], [b]) => a.localeCompare(b));
  const max = days.reduce((n, [, v]) => Math.max(n, v), 1);
  return (
    <PageShell>
      <PageBody>
        <PageHeader
          title={t("title")}
          actions={
            <Button variant="outline" disabled={rows === undefined} onClick={() => setRefresh((n) => n + 1)}>
              {t("refresh")}
            </Button>
          }
        />
        <div data-activity className="space-y-5">
          <SegmentedControl<Period>
            aria-label={t("period")}
            value={period}
            onValueChange={setPeriod}
            options={(["week", "month", "all"] as const).map((value) => ({
              value,
              label: t(value),
            }))}
          />
          <dl className="grid gap-3 sm:grid-cols-3">
            {(["sessions", "turnCount", "toolCount"] as const).map((key) => (
              <div key={key} className="rounded-12 bg-surface-muted p-4">
                <dt className="text-aux text-muted-foreground">{t(key)}</dt>
                <dd className="font-mono text-title">
                  {rows
                    ? key === "sessions"
                      ? rows.length
                      : rows.reduce((n, r) => n + r[key], 0)
                    : "—"}
                </dd>
              </div>
            ))}
          </dl>
          <section className="space-y-4 rounded-12 border border-border p-4">
            <h2 className="text-section">{t("trend")}</h2>
            <div className="flex min-h-36 items-center justify-center gap-2 overflow-x-auto text-muted-foreground">
              {rows === undefined ? (
                <progress aria-label={t("title")} />
              ) : rows === null ? (
                <p data-activity-unavailable>{t("unavailable")}</p>
              ) : !days.length ? (
                <p>{t("empty")}</p>
              ) : (
                <div className="flex min-w-full items-end gap-3">
                  {days.map(([day, count]) => (
                    <div key={day} className="flex flex-1 flex-col items-center gap-1 text-aux">
                      {count}
                      <div className="w-5 rounded-t bg-primary" style={{ height: (100 * count) / max }} />
                      <time dateTime={day}>{day}</time>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </section>
          <Input
            type="search"
            value={query}
            className="max-w-xs"
            placeholder={t("search")}
            aria-label={t("search")}
            onChange={(e) => setQuery(e.target.value)}
          />
          <ul className="divide-y divide-border">
            {filtered?.map((row) => (
              <li key={row.sessionId} className="flex flex-wrap justify-between gap-2 py-3 wrap-anywhere">
                <span>{row.title}</span>
                <time className="text-aux text-muted-foreground">{row.updatedAt}</time>
              </li>
            ))}
          </ul>
          {!!rows?.length && !filtered?.length && <p>{t("empty")}</p>}
        </div>
      </PageBody>
    </PageShell>
  );
}
