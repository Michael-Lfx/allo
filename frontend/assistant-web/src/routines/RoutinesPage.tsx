import { PageShell, PageBody, PageHeader } from "../shell/PageShell";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router-dom";
import { Button, IconButton, Input, Sheet, SheetDescription, SheetTitle, X } from "@flowy/design-system";
import { useBackendStubs, type RoutineSummary } from "../backend-stubs";

const selectClass = "rounded-8 border border-border bg-surface p-2 text-ui";

function RoutineEditor({ routine, close }: { routine?: RoutineSummary; close: () => void }) {
  const { t } = useTranslation("routines");
  const [title, setTitle] = useState(routine?.title ?? "");
  const [kind, setKind] = useState(routine?.kind === "reminder" ? "reminder" : routine?.cronExpression ? "cron" : "daily");
  const [cron, setCron] = useState(routine?.cronExpression ?? "");
  const [time, setTime] = useState("");
  const [date, setDate] = useState("");
  const [enabled, setEnabled] = useState(routine?.enabled ?? true);
  const schedule = kind === "cron" ? cron : kind === "reminder" ? date.replace("T", " ") : time;
  return (
    <Sheet open onClose={close} widthClassName="w-full max-w-md">
      <div className="flex items-center justify-between border-b border-border p-4">
        <SheetTitle className="text-section">{t(routine ? "edit" : "create")}</SheetTitle>
        <IconButton icon={<X />} label={t("close")} onClick={close} />
      </div>
      <form className="grid gap-5 overflow-y-auto p-5 text-ui" onSubmit={e => e.preventDefault()}>
        <SheetDescription className="text-muted-foreground">{t("description")}</SheetDescription>
        <label className="grid gap-2">{t("name")}
          <Input name="title" value={title} onChange={e => setTitle(e.target.value)} />
        </label>
        <label className="grid gap-2">{t("pa.schedule")}
          <select className={selectClass} value={kind} onChange={e => setKind(e.target.value)}>
            {["daily", "reminder", "cron"].map(value => <option key={value} value={value}>{t(value)}</option>)}
          </select>
        </label>
        <label className="grid gap-2">{t(kind === "cron" ? "cron" : "localTime")}
          {kind === "cron" ? <Input name="cron" placeholder="0 8 * * 1-5" value={cron} onChange={e => setCron(e.target.value)} />
            : kind === "reminder" ? <Input type="datetime-local" value={date} onChange={e => setDate(e.target.value)} />
            : <Input type="time" value={time} onChange={e => setTime(e.target.value)} />}
        </label>
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={enabled} onChange={e => setEnabled(e.target.checked)} />{t("enabled")}
        </label>
        <section className="rounded-12 border border-border bg-muted p-3 wrap-anywhere">
          <h3 className="text-aux text-muted-foreground">{t("preview")}</h3>
          <strong>{title.trim() || t("untitled")}</strong>
          <p>{t(kind)} · {schedule || "—"}</p>
        </section>
        <p role="status" className="text-aux text-muted-foreground">{t("unavailable")}</p>
        <Button type="submit" disabled>{t("save")}</Button>
      </form>
    </Sheet>
  );
}

export function RoutinesPage() {
  const { id } = useParams();
  const { t } = useTranslation("routines");
  const backend = useBackendStubs();
  const [rows, setRows] = useState<readonly RoutineSummary[] | null>();
  const [filter, setFilter] = useState("");
  const [editing, setEditing] = useState(false);
  useEffect(() => {
    let current = true;
    setRows(undefined);
    void backend.listRoutines().then(result => {
      if (current) setRows(result.ok ? result.data : null);
    }).catch(() => { if (current) setRows(null); });
    return () => { current = false; };
  }, [backend]);
  useEffect(() => setEditing(false), [id]);
  const selected = rows?.find(row => row.routineId === id);
  const items = id ? (selected ? [selected] : []) : rows?.filter(row => !filter || row.kind === filter);
  return (
    <PageShell><PageBody><section data-routine-detail={id ? true : undefined} className="space-y-5">
      {id && <Link className="text-ui text-muted-foreground" to="/routines">{t("back")}</Link>}
      <PageHeader title={selected?.title ?? t("title")} actions={(!id || selected) && (
        <Button data-new-routine onClick={() => setEditing(true)}>{t(id ? "editAction" : "create")}</Button>
      )} />
      {!id && (
        <select aria-label={t("pa.schedule")} className={selectClass} value={filter} onChange={e => setFilter(e.target.value)}>
          <option value="">{t("all")}</option>
          <option value="recurring">{t("recurring")}</option>
          <option value="reminder">{t("reminder")}</option>
        </select>
      )}
      {!items?.length && <p role="status" className="text-ui text-muted-foreground"
        data-routines-unavailable={rows === null || undefined}>
        {t(rows === undefined ? "loading" : rows === null ? "unavailable" : id ? "missing" : "empty")}
      </p>}
      {items?.map(row => (
        <article key={row.routineId} className="flex items-center justify-between gap-2 rounded-12 border border-border p-4">
          <div className="min-w-0">
            <Link className="block truncate font-medium" to={"/routines/" + encodeURIComponent(row.routineId)}>{row.title}</Link>
            <p className="text-aux text-muted-foreground">{row.scheduleLabel}</p>
          </div>
          <input type="checkbox" aria-label={t("enabled")} checked={row.enabled} disabled />
        </article>
      ))}
      {selected && <section><h2 className="text-section">{t("pa.history")}</h2><p>{t("noHistory")}</p></section>}
      {editing && <RoutineEditor routine={selected} close={() => setEditing(false)} />}
    </section></PageBody></PageShell>
  );
}
