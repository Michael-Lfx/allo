import { KeyRound } from "@flowy/design-system";
import { type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "@flowy/design-system";
import { Button } from "@flowy/design-system";
import type { PreviewPayload } from "./ApprovalPreviewBody";
import { secretNamesText } from "./secret-names";

type SecretAccess = Extract<PreviewPayload, { kind: "secret_access" }>;
// No PA capability may collect a PIN or grant a secret.
export function SecretAccessCard({
  preview,
  header,
  pending,
  awaiting,
  failure,
  submitting,
  submitError,
}: {
  preview: SecretAccess;
  header?: ReactNode;
  /** The server confirmed the approval is pending, so the sidebar and tab may ask for the guardian. */
  pending: boolean;
  /** The card still takes an answer. */
  awaiting: boolean;
  failure?: string | null;
  submitting: "approve" | "reject" | null;
  submitError: string | null;
}) {
  const { t } = useTranslation("chat");
  const minutes = preview.ttlMinutes;
  const body = (
    <div className="flex items-start gap-3">
      <span className="flex h-5 shrink-0 items-center">
        <KeyRound className="size-4 text-subtle-foreground" aria-hidden />
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex items-start justify-between gap-3">
          <span className="min-w-0 font-mono text-section text-foreground wrap-anywhere">
            {secretNamesText(t, preview)}
          </span>
          <Badge variant="muted">{t("approvals.secretAccess.duration", { minutes })}</Badge>
        </div>
        <p className="mt-1 text-ui text-foreground wrap-anywhere">{preview.reason}</p>
        {awaiting && (
          <div className="mt-3">
            <p role="status">{t("picker.unavailable")}</p>
            {submitError && (
              <p role="alert" className="mt-2 text-aux text-destructive-fg">
                {submitError}
              </p>
            )}
          </div>
        )}
      </div>
    </div>
  );
  return (
    <div
      tabIndex={-1}
      data-chat-card
      data-chat-pending-card={pending ? "approval" : undefined}
      className="mb-3 w-full max-w-md rounded-12 border border-border bg-surface px-4 py-3"
    >
      {header ? <div className="flex min-w-0 flex-col pb-2">{header}</div> : null}
      {awaiting ? (
        <form
          onSubmit={(event) => {
            event.preventDefault();
          }}
        >
          {body}
          {/* The answers sit on their own row at every width. */}
          <div className="mt-3 flex items-center justify-end gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled
            >
              {submitting === "reject"
                ? t("approvals.actions.rejecting")
                : t("approvals.actions.reject")}
            </Button>
            <Button
              type="submit"
              size="sm"
              disabled
            >
              {submitting === "approve"
                ? t("approvals.actions.approving")
                : t("approvals.secretAccess.allow", { minutes })}
            </Button>
          </div>
        </form>
      ) : (
        body
      )}
      {failure && <p className="mt-2 text-aux text-destructive-fg wrap-anywhere">{failure}</p>}
    </div>
  );
}
