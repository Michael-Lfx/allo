import { cn, MessageCircle } from "@flowy/design-system";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";

export interface QuestionCardProps {
  prompt: string;
  waitId?: string;
  header?: ReactNode;
  settled?: boolean;
  className?: string;
}

/**
 * Displays the current authoritative information question for a waiting task.
 * Answers flow through the task composer (`bindTask(task, "message", text)`),
 * so this card renders inert text only and never initiates independent writes.
 */
export function QuestionCard({
  prompt,
  waitId,
  header,
  settled = false,
  className,
}: QuestionCardProps) {
  const { t } = useTranslation();
  return (
    <div
      data-question-card=""
      data-chat-card=""
      data-chat-pending-card={settled ? undefined : "question"}
      data-wait-id={waitId}
      className={cn(
        "w-full min-w-0 overflow-hidden rounded-12 border border-border bg-surface",
        className,
      )}
    >
      {header ? (
        <div className="flex min-w-0 flex-col border-b border-border px-4 py-2">{header}</div>
      ) : null}
      <div className="flex items-center justify-between gap-2 border-b border-border bg-surface-muted/60 px-4 py-2">
        <div className="flex min-w-0 items-center gap-2 text-ui font-medium text-foreground">
          <MessageCircle className="size-4 shrink-0 text-info-fg" aria-hidden />
          <strong className="truncate font-medium">{t("question")}</strong>
        </div>
      </div>
      <div className="px-4 py-3 text-ui text-foreground">
        <p className="whitespace-pre-wrap wrap-anywhere">{prompt}</p>
        {!settled && <p data-structured-unavailable className="mt-2 text-aux text-muted-foreground">
          {t("chat:review.single")}
        </p>}
      </div>
    </div>
  );
}
