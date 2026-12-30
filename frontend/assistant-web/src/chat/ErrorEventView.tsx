import { Button, cn } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { ProviderFailureCard, resolveFailure } from "./ProviderFailureCard";

export interface ErrorEventViewProps {
  code: string;
  presentation?: "inline" | "block" | "status";
  onAction?: () => void;
  className?: string;
}

function StatusAlertIcon({ className }: { className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
    >
      <circle cx="12" cy="12" r="10" />
      <line x1="12" x2="12" y1="8" y2="12" />
      <line x1="12" x2="12.01" y1="16" y2="16" />
    </svg>
  );
}

/**
 * Only a structured PA E code may annotate the corresponding input or surface.
 * In the default `inline` mode, `INPUT_CONFLICT` and `UNCONFIRMED` return null
 * so `ChatComposer`'s status bar remains the single source of truth (PV07).
 */
export function ErrorEventView({
  code,
  presentation = "inline",
  onAction,
  className,
}: ErrorEventViewProps) {
  const { t } = useTranslation();

  if (presentation === "inline") {
    if (code === "INPUT_CONFLICT" || code === "UNCONFIRMED") return null;
    return <ProviderFailureCard code={code} presentation="inline" className={className} />;
  }

  if (presentation === "block") {
    return (
      <ProviderFailureCard
        code={code}
        presentation="block"
        onAction={onAction}
        className={className}
      />
    );
  }

  const failure = resolveFailure(code, t, true);
  if (!failure) return null;

  const warning = failure.tone === "warning";
  const sameLine = failure.statusLabel === failure.reasonText;

  return (
    <div
      role="alert"
      data-error-event={code}
      data-error-presentation="status"
      className={cn(
        "flex w-full flex-col gap-2 rounded-12 border border-border bg-surface/95 px-3 py-2 text-ui text-foreground shadow-1 backdrop-blur-md sm:flex-row sm:items-center supports-[backdrop-filter]:bg-surface/85",
        className,
      )}
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        <span
          className={cn(
            "flex size-7 shrink-0 items-center justify-center rounded-full",
            warning ? "bg-warning-bg text-warning-fg" : "bg-destructive/10 text-destructive",
          )}
        >
          <StatusAlertIcon className="size-4" />
        </span>
        <div className="min-w-0 flex-1 sm:flex sm:items-baseline sm:gap-2">
          {!sameLine ? (
            <div className="shrink-0 text-ui font-medium text-foreground">
              {failure.statusLabel}
            </div>
          ) : null}
          <div className="min-w-0 wrap-anywhere text-aux text-muted-foreground sm:text-ui sm:text-foreground">
            {failure.reasonText}
          </div>
        </div>
      </div>
      {failure.actionLabel && onAction ? (
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="w-full shrink-0 sm:w-auto"
          onClick={onAction}
        >
          {failure.actionLabel}
        </Button>
      ) : null}
    </div>
  );
}
