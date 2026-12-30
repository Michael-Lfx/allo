import { Button, cn } from "@flowy/design-system";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

export type FailureTone = "warning" | "destructive";
type FailureActionKind = "lookup" | "retryRead" | null;

interface FailureSpec {
  reason: string | readonly string[];
  status: string;
  tone: FailureTone;
  /** Lawful read-only verification/refresh actions only; never write replay or provider switch. */
  action: FailureActionKind;
}

const FAILURE_SPECS: Record<string, FailureSpec> = {
  STALE_REVISION: {
    reason: "staleRevision",
    status: "submission.notAccepted",
    tone: "warning",
    action: null,
  },
  STALE_WAIT: {
    reason: "staleWait",
    status: "submission.notAccepted",
    tone: "warning",
    action: null,
  },
  INPUT_CONFLICT: {
    reason: "submission.conflict",
    status: "submission.conflict",
    tone: "warning",
    action: "lookup",
  },
  UNCONFIRMED: {
    reason: "submission.unknown",
    status: "submission.unknown",
    tone: "warning",
    action: "lookup",
  },
  INVALID_INPUT: {
    reason: "invalidRequest",
    status: "submission.notAccepted",
    tone: "destructive",
    action: null,
  },
  FORBIDDEN: {
    reason: "pa.feature.denied",
    status: "pa.feature.denied",
    tone: "destructive",
    action: null,
  },
  UNSUPPORTED: {
    reason: "unsupportedRequest",
    status: "pa.feature.denied",
    tone: "destructive",
    action: null,
  },
  UNAVAILABLE: {
    reason: ["unavailable", "pa.feature.denied"],
    status: "pa.feature.denied",
    tone: "warning",
    action: "retryRead",
  },
  AUTH_REQUIRED: {
    reason: "pa.error.stale_epoch",
    status: "shell.locked",
    tone: "destructive",
    action: null,
  },
  STALE_EPOCH: {
    reason: "pa.error.stale_epoch",
    status: "shell.locked",
    tone: "destructive",
    action: null,
  },
  NOT_FOUND: {
    reason: "files.NOT_FOUND",
    status: "files.UNAVAILABLE",
    tone: "destructive",
    action: null,
  },
  PREVIEW_LIMIT: {
    reason: "files.PREVIEW_LIMIT",
    status: "files.UNAVAILABLE",
    tone: "warning",
    action: null,
  },
  ASSET_CHANGED: {
    reason: "files.ASSET_CHANGED",
    status: "files.UNAVAILABLE",
    tone: "warning",
    action: null,
  },
  CURSOR_EXPIRED: {
    reason: "messagesUnavailable",
    status: "pa.feature.denied",
    tone: "warning",
    action: "retryRead",
  },
};

const STRUCTURED_CODE = /^[A-Z][A-Z0-9_]+$/;

export interface ResolvedFailure {
  code: string;
  tone: FailureTone;
  statusLabel: string;
  reasonText: string;
  actionLabel: string | null;
}

export function resolveFailure(
  code: string,
  t: TFunction,
  allowStructuredFallback = false,
): ResolvedFailure | null {
  if (!code) return null;
  const spec = Object.hasOwn(FAILURE_SPECS, code)
    ? FAILURE_SPECS[code]
    : allowStructuredFallback && STRUCTURED_CODE.test(code)
      ? {
          reason: "pa.feature.denied",
          status: "submission.unknown",
          tone: "warning" as const,
          action: null,
        }
      : null;
  if (!spec) return null;
  const reasonText = Array.isArray(spec.reason)
    ? t([...spec.reason])
    : t(spec.reason as string);
  const statusLabel = t(spec.status);
  const actionLabel = spec.action ? t(spec.action) : null;
  return { code, tone: spec.tone, statusLabel, reasonText, actionLabel };
}

function FailureIcon({ tone }: { tone: FailureTone }) {
  if (tone === "warning") {
    return (
      <svg
        className="size-3.5 shrink-0"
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
  return (
    <svg
      className="size-3.5 shrink-0"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2.25}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
    >
      <path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z" />
      <path d="M12 9v4" />
      <path d="M12 17h.01" />
    </svg>
  );
}

export interface ProviderFailureCardProps {
  code: string;
  presentation?: "inline" | "block";
  onAction?: () => void;
  className?: string;
}

/**
 * Maps structured PA E codes to localized explanations using Rome's card
 * grammar, without upstream provider switching or unauthorized write retries.
 */
export function ProviderFailureCard({
  code,
  presentation = "inline",
  onAction,
  className,
}: ProviderFailureCardProps) {
  const { t } = useTranslation();
  const failure = resolveFailure(code, t, presentation === "block");
  if (!failure) return null;

  if (presentation === "inline") {
    return (
      <span
        data-provider-failure={code}
        data-error-event={code}
        className={className}
      >
        {" · "}
        {failure.reasonText}
      </span>
    );
  }

  const warning = failure.tone === "warning";
  const sameLine = failure.statusLabel === failure.reasonText;

  return (
    <div
      role="alert"
      data-provider-failure={code}
      data-error-event={code}
      data-error-presentation="block"
      data-card={warning ? "wait" : "account"}
      className={cn(
        "w-full max-w-md rounded-12 border border-border bg-surface p-4 border-l-3",
        warning ? "border-l-warning" : "border-l-destructive",
        className,
      )}
    >
      <p
        className={cn(
          "flex items-center gap-1.5 text-aux font-medium",
          !sameLine && "mb-1",
          warning ? "text-warning-fg" : "text-destructive-fg",
        )}
      >
        <FailureIcon tone={failure.tone} />
        <span className="min-w-0 wrap-anywhere">{failure.statusLabel}</span>
      </p>
      {!sameLine ? (
        <p className="text-ui text-foreground wrap-anywhere">{failure.reasonText}</p>
      ) : null}
      {failure.actionLabel && onAction ? (
        <div className="mt-3 flex flex-wrap items-center gap-2">
          <Button type="button" variant="outline" size="sm" onClick={onAction}>
            {failure.actionLabel}
          </Button>
        </div>
      ) : null}
    </div>
  );
}
