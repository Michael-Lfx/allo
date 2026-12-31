import { Badge, Button, cn } from "@flowy/design-system";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";

export interface ApprovalCardProps {
  prompt: string;
  disabled: boolean;
  answer: (choice: "approve" | "decline") => void;
  waitId?: string;
  revision?: string;
  header?: ReactNode;
  readOnly?: boolean;
  showBadge?: boolean;
  className?: string;
}

/**
 * Explicit approval request card following Rome's warning-framed layout.
 * Requires an explicit user click on Approve or Decline (never implicit consent),
 * and strips all interactive controls in `readOnly` mode.
 */
export function ApprovalCard({
  prompt,
  disabled,
  answer,
  waitId,
  revision,
  header,
  readOnly = false,
  showBadge = true,
  className,
}: ApprovalCardProps) {
  const { t } = useTranslation();
  return (
    <div
      tabIndex={-1}
      data-approval-card=""
      data-chat-card=""
      data-chat-pending-card={readOnly ? undefined : "approval"}
      data-wait-id={waitId}
      className={cn(
        "w-full min-w-0 overflow-hidden rounded-12 border border-warning-border bg-warning-bg/60",
        className,
      )}
    >
      {header ? (
        <div className="flex min-w-0 flex-col bg-surface px-4 pt-2">{header}</div>
      ) : null}
      <div className="flex items-center justify-between gap-2 border-b border-warning-border bg-warning-bg px-4 py-2">
        <div className="flex min-w-0 items-center gap-2 text-ui font-medium text-warning-fg">
          <svg
            className="size-4 shrink-0"
            fill="none"
            stroke="currentColor"
            viewBox="0 0 24 24"
            aria-hidden
          >
            <path
              strokeLinecap="round"
              strokeLinejoin="round"
              strokeWidth={2}
              d="M12 9v2m0 4h.01m-6.938 4h13.856c1.54 0 2.502-1.667 1.732-3L13.732 4c-.77-1.333-2.694-1.333-3.464 0L3.34 17c-.77 1.333.192 3 1.732 3z"
            />
          </svg>
          <strong className="truncate font-medium">{t("approval")}</strong>
        </div>
        {showBadge ? (
          <Badge variant="warning" className="shrink-0 border-warning-border">
            {readOnly ? t("submission.accepted") : t("states.waiting")}
          </Badge>
        ) : null}
      </div>
      <div data-approval-preview className="space-y-2 px-4 py-3 text-ui text-foreground">
        <p className="whitespace-pre-wrap wrap-anywhere">{prompt}</p>
        {!readOnly && (
          <details key={waitId} className="text-aux text-muted-foreground">
            <summary className="cursor-pointer">
              {t("chat:review.scope")}{revision && " · v" + revision}
            </summary>
            <p className="mt-1">{t("chat:review.limits")}</p>
          </details>
        )}
      </div>
      {!readOnly ? (
        <div className="flex flex-wrap items-center justify-end gap-2 border-t border-warning-border bg-surface/60 px-4 py-2">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={disabled}
            onClick={() => answer("decline")}
          >
            {t("action.decline")}
          </Button>
          <Button
            type="button"
            size="sm"
            disabled={disabled}
            onClick={() => answer("approve")}
          >
            {t("action.approve")}
          </Button>
        </div>
      ) : null}
    </div>
  );
}
