import { Check, ChevronLeft, cn } from "@flowy/design-system";
import { type ReactNode, useState } from "react";
import { useTranslation } from "react-i18next";

const CARD =
  "flex w-full min-w-0 flex-col gap-0.5 rounded-12 border border-border bg-surface px-4 py-2 text-left";

export interface SettledCardProps {
  /** What the folded wait asked, muted on the first line. */
  title?: string | null;
  /** Settled intake copy; defaults to authoritative accepted-awaiting-update copy without implying execution. */
  outcome?: string;
  /** Read-only view of the original wait card when expanded. */
  full?: ReactNode;
  /** Optional navigation handler instead of inline expansion. */
  onOpen?: () => void;
  /** Show trailing chevron cue. */
  chevron?: boolean;
  className?: string;
}

/**
 * A waiting question or approval whose response has been accepted by the host,
 * folded to Rome's compact two-line card. Shows intake only — never claims
 * execution or delivery — and optionally opens the original prompt read-only.
 */
export function SettledCard({
  title = null,
  outcome,
  full,
  onOpen,
  chevron = false,
  className,
}: SettledCardProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const resolvedOutcome = outcome ?? t("waitSubmitted");

  if (!full && !onOpen) {
    return (
      <div
        data-settled-card=""
        data-chat-settled-card=""
        role="status"
        className={cn(CARD, "max-w-md", className)}
      >
        {title ? (
          <span className="w-full truncate text-aux text-muted-foreground">{title}</span>
        ) : null}
        <span className="flex items-center gap-1.5 text-ui text-foreground wrap-anywhere">
          <Check className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
          <span>{resolvedOutcome}</span>
        </span>
      </div>
    );
  }

  return (
    <div
      data-settled-card=""
      data-chat-settled-card=""
      className={cn("flex w-full min-w-0 max-w-md flex-col gap-2", className)}
    >
      <button
        type="button"
        aria-expanded={onOpen ? false : open}
        onClick={() => (onOpen ? onOpen() : setOpen((current) => !current))}
        className={cn(
          CARD,
          "outline-1 -outline-offset-1 outline-transparent transition-colors hover:bg-surface-hover focus-visible:outline-solid focus-visible:outline-ring/50 motion-reduce:transition-none",
        )}
      >
        {title ? (
          <span className="w-full truncate text-aux text-muted-foreground">{title}</span>
        ) : null}
        <span
          role="status"
          className="flex w-full items-center gap-1.5 text-ui text-foreground wrap-anywhere"
        >
          <Check className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
          <span className="min-w-0 flex-1">{resolvedOutcome}</span>
          {chevron || full ? (
            <ChevronLeft
              aria-hidden
              className={cn(
                "size-3.5 shrink-0 text-subtle-foreground transition-transform duration-200 motion-reduce:transition-none",
                full && open ? "-rotate-90" : "rotate-180",
              )}
            />
          ) : null}
        </span>
      </button>
      {open ? (
        <div data-settled-card-detail="" className="min-w-0">
          {full}
        </div>
      ) : null}
    </div>
  );
}
