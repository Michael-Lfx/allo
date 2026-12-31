import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, IconButton, Sheet, SheetDescription, SheetTitle, X } from "@flowy/design-system";
import { useBackendStubs, type TraceRunSummary } from "../../backend-stubs";

export function TraceBody({ run }: { run: TraceRunSummary }) {
  const { t } = useTranslation();
  return (
    <div className="min-h-0 overflow-y-auto p-4 text-ui wrap-anywhere">
      <p className="text-aux text-muted-foreground">{t("chat:trace." + run.status)}</p>
      <p className="mt-1 whitespace-pre-wrap">{run.summary}</p>
      <ol className="mt-4 space-y-3 border-l border-border pl-4">
        {run.steps.map(step => (
          <li key={step.stepId}>
            <details className="rounded-12 border border-border p-3">
              <summary className="cursor-pointer">
                <span className="text-aux text-muted-foreground">
                  {t("chat:trace." + step.kind)} · {t("chat:trace." + step.status)}
                </span>
                <p className="font-medium">{step.title}</p>
              </summary>
              <p className="mt-2 whitespace-pre-wrap">{step.detail || t("chat:trace.redacted")}</p>
            </details>
          </li>
        ))}
      </ol>
    </div>
  );
}

function TraceRequest({ turnId }: { turnId: string }) {
  const backend = useBackendStubs();
  const { t } = useTranslation();
  const [run, setRun] = useState<TraceRunSummary | null>();
  useEffect(() => {
    let current = true;
    setRun(undefined);
    void backend.readTurnTrace({ turnId }).then(result => {
      if (current) setRun(result.ok && result.data.turnId === turnId ? result.data : null);
    }).catch(() => { if (current) setRun(null); });
    return () => { current = false; };
  }, [backend, turnId]);
  if (run && run.turnId === turnId) return <TraceBody run={run} />;
  return <p role="status" data-trace-unavailable={run === null || undefined}
    className="p-4 text-ui text-muted-foreground">
    {t(run === undefined ? "chat:trace.loading" : "chat:trace.unavailable")}
  </p>;
}

export function TraceDrawer({ turnId }: { turnId: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button type="button" size="xs" variant="ghost" data-trace-trigger
        onMouseDown={event => event.preventDefault()}
        className="text-muted-foreground" onClick={() => setOpen(true)}>
        {t("chat:trace.title")}
      </Button>
      {open && (
        <Sheet open onClose={() => setOpen(false)} widthClassName="w-full max-w-md">
          <header className="flex items-center justify-between border-b border-border p-4">
            <SheetTitle className="text-section">{t("chat:trace.title")}</SheetTitle>
            <IconButton icon={<X />} label={t("chat:trace.close")} onClick={() => setOpen(false)} />
          </header>
          <SheetDescription className="px-4 pt-4 text-aux text-muted-foreground">
            {t("chat:trace.description")}
          </SheetDescription>
          <TraceRequest key={turnId} turnId={turnId} />
        </Sheet>
      )}
    </>
  );
}
