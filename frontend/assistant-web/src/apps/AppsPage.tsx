import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams } from "react-router-dom";
import { Button, Input, LayoutGrid, Sun } from "@flowy/design-system";
import { useBackendStubs, type InstalledAppSummary } from "../backend-stubs";
import { PageShell, PageBody, PageHeader } from "../shell/PageShell";

const action = "inline-flex min-h-9 items-center rounded-8 bg-primary px-4 text-ui text-primary-foreground hover:opacity-90";
const secondary = "inline-flex min-h-9 items-center rounded-8 px-3 text-ui hover:bg-surface-hover";

export function AppsPage() {
  const {t} = useTranslation("apps");
  const {pathname} = useLocation();
  const {appId,handle,slug} = useParams();
  const backend = useBackendStubs();
  const [external,setExternal] = useState<readonly InstalledAppSummary[] | null>();
  const [query,setQuery] = useState("");
  const index = !handle && !appId && pathname !== "/remix-app";
  const detail = pathname.startsWith("/app-details/");
  useEffect(() => {
    if (!index && !detail) return;
    let current = true;
    setExternal(undefined);
    void backend.listApps().then(result => {
      if (current) setExternal(result.ok ? result.data : null);
    }).catch(() => { if (current) setExternal(null); });
    return () => { current = false; };
  },[backend,index,detail]);
  // Only the statically registered route can execute. Catalog metadata
  // cannot override this entry or supply executable URLs.
  const brief = {appId:"morning-brief", name:t("brief"), summary:t("summary")};
  const apps = [brief,...(external ?? []).filter(row => row.appId !== brief.appId)];
  const filtered = apps.filter(row => [row.name,row.summary].some(value =>
    value.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())));
  const item = detail ? apps.find(row => row.appId === appId) : undefined;
  const back = <Link className={secondary} to="/apps">← {t("back")}</Link>;
  if (index) return (
    <PageShell><PageBody>
      <PageHeader title={t("title")} actions={<Link className={secondary} to="/settings/connections">{t("connections")}</Link>} />
      <div data-apps-index className="space-y-4">
        <Input type="search" className="max-w-md" value={query} onChange={e => setQuery(e.target.value)}
          placeholder={t("pa.search")} aria-label={t("pa.search")} />
        <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-3">
          {filtered.map(row => {
            const Icon = row === brief ? Sun : LayoutGrid;
            return (
              <article key={row.appId} className="flex min-w-0 flex-col gap-3 rounded-16 border border-border bg-surface p-5 shadow-1">
                <div className="flex items-center gap-3">
                  <span className="rounded-12 bg-surface-muted p-3"><Icon className="size-6" /></span>
                  <div className="min-w-0">
                    <h2 className="truncate text-section">{row.name}</h2>
                    {row === brief && <p className="text-aux text-muted-foreground">{t("builtin")}</p>}
                  </div>
                </div>
                <p className="flex-1 wrap-anywhere text-ui text-muted-foreground">{row.summary}</p>
                <div className="flex flex-wrap gap-2">
                  {row === brief ? <Link className={action} to="/apps/morning-brief">{t("open")}</Link>
                    : <Button disabled>{t("open")}</Button>}
                  <Link className={secondary} to={"/app-details/" + encodeURIComponent(row.appId)}>{t("details")}</Link>
                </div>
              </article>
            );
          })}
        </div>
        {!filtered.length && external !== undefined && <p>{t("empty")}</p>}
        {!external && <p role="status" data-apps-unavailable={external === null || undefined}
          className="text-ui text-muted-foreground">{t(external === null ? "unavailable" : "loading")}</p>}
      </div>
    </PageBody></PageShell>
  );
  if (handle || pathname === "/remix-app") return (
    <PageShell><PageBody>
      {back}
      <PageHeader title={t(handle ? "pa.install" : "remix")} />
      <section className="space-y-3 rounded-12 border border-border p-5 text-ui">
        <p className="wrap-anywhere">{[handle,slug].filter(Boolean).join("/")}</p>
        <h2 className="text-section">{t("permissions")}</h2>
        <p>{t("noAccess")}</p>
        <Button disabled>{t(handle ? "pa.install" : "remix")}</Button>
        <p role="status">{t("disabled")}</p>
      </section>
    </PageBody></PageShell>
  );
  return (
    <PageShell><PageBody>
      {back}
      {item ? <div data-app-details className="space-y-5">
        <PageHeader title={item.name} description={item.summary} />
        <section className="space-y-3 rounded-12 border border-border p-5">
          <h2 className="text-section">{t("permissions")}</h2>
          <p className="text-ui">{t(item === brief ? "briefAccess" : "noAccess")}</p>
        </section>
        {item === brief ? <div className="flex flex-wrap gap-2">
          <Link className={action} to="/apps/morning-brief">{t("open")}</Link>
          <Link className={secondary} to="/full/apps/morning-brief">{t("pa.full")}</Link>
        </div> : <><Button disabled>{t("enable")}</Button><p>{t("disabled")}</p></>}
      </div> : <p role="status" data-app-unavailable>{t(detail && external === undefined ? "loading" : "missing")}</p>}
    </PageBody></PageShell>
  );
}
