import { useRef, useState } from "react";
import { ThumbsDown, ThumbsUp } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
const TURN_FEEDBACK_COMMENT_MAX_LENGTH = 2000;
type TurnFeedbackRating = "positive" | "negative";
import { CHAT_POPOVER_FIT } from "./chat-overlay";
import { Button } from "@flowy/design-system";
import { IconButton } from "@flowy/design-system";
import { Popover, PopoverAnchor, PopoverContent } from "@flowy/design-system";
import { Textarea } from "@flowy/design-system";
import { cn } from "@flowy/design-system";

// Inline turn feedback: thumbs up/down icon buttons that sit in the same
// action row as the copy button under an agent turn. Either thumb opens a
// small popover with an optional comment before submitting. Each turn gets
// exactly one feedback record (the server answers 409 once a record exists),
// so after submit the buttons lock with the recorded rating shown.
// `data-state` on the row is `open` while the comment popover is, so a toolbar
// that hides the row can stay up meanwhile.
export function TurnFeedbackButtons({
  size = "sm",
}: {
  sessionId: string;
  turnId: string;
  size?: "xs" | "sm";
}) {
  const { t } = useTranslation("chat");
  // The recorded rating (submitted now, or hydrated from an existing record).
  const [rating] = useState<TurnFeedbackRating | null>(null);
  const submitted = false;
  const submitting = false;
  const error = false;
  // Draft: the comment popover is open for this rating, nothing submitted yet.
  const [draftRating, setDraftRating] = useState<TurnFeedbackRating | null>(null);
  const [comment, setComment] = useState("");
  const containerRef = useRef<HTMLDivElement>(null);

  const locked = submitted;
  const upActive = (rating === "positive" && locked) || draftRating === "positive";
  const downActive = (rating === "negative" && locked) || draftRating === "negative";

  const toggleDraft = (nextRating: TurnFeedbackRating) => {
    setComment("");
    setDraftRating((current) => (current === nextRating ? null : nextRating));
  };

  return (
    <Popover
      open={draftRating !== null}
      onOpenChange={(open) => {
        if (!open) setDraftRating(null);
      }}
    >
      <PopoverAnchor asChild>
        <div
          ref={containerRef}
          data-state={draftRating !== null ? "open" : "closed"}
          className="flex items-center"
        >
          <IconButton
            size={size}
            label={locked ? t("message.feedback.recorded") : t("message.feedback.thumbsUp")}
            icon={<ThumbsUp className={cn(upActive && "fill-current")} />}
            aria-pressed={upActive}
            disabled
            onClick={() => toggleDraft("positive")}
            className={cn(
              "text-muted-foreground hover:text-foreground",
              upActive && "text-foreground disabled:opacity-100",
            )}
          />
          <IconButton
            size={size}
            label={locked ? t("message.feedback.recorded") : t("message.feedback.thumbsDown")}
            icon={<ThumbsDown className={cn(downActive && "fill-current")} />}
            aria-pressed={downActive}
            disabled
            onClick={() => toggleDraft("negative")}
            className={cn(
              "text-muted-foreground hover:text-foreground",
              downActive && "text-foreground disabled:opacity-100",
            )}
          />
          {error && (
            <span aria-live="polite" className="ml-1 text-aux text-destructive">
              {t("message.feedback.submitFailed")}
            </span>
          )}
        </div>
      </PopoverAnchor>
      <PopoverContent
        align="start"
        collisionPadding={CHAT_POPOVER_FIT.collisionPadding}
        className={cn("w-80", CHAT_POPOVER_FIT.className)}
      >
        <Textarea
          value={comment}
          onChange={(e) => setComment(e.target.value)}
          maxLength={TURN_FEEDBACK_COMMENT_MAX_LENGTH}
          rows={2}
          disabled
          placeholder={t("message.feedback.commentPlaceholder")}
          className="text-aux md:text-aux"
          autoFocus
        />
        <div className="flex justify-end">
          <Button
            size="sm"
            disabled
          >
            {submitting ? t("message.feedback.submitting") : t("message.feedback.submit")}
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  );
}
