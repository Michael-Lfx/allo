import { useState } from "react";
const TURN_BRANCH_PROMPT_MAX_LENGTH = 4000;
import { useTranslation } from "react-i18next";
import { BranchingChatBubbleIcon } from "./BranchingChatBubbleIcon";
import { CHAT_POPOVER_FIT } from "./chat-overlay";
import { Button } from "@flowy/design-system";
import { IconButton } from "@flowy/design-system";
import {
  Popover,
  PopoverAnchor,
  PopoverContent,
  PopoverDescription,
  PopoverHeader,
  PopoverTitle,
} from "@flowy/design-system";
import { Textarea } from "@flowy/design-system";
import { useCoarsePointer } from "../hooks/use-coarse-pointer";
import { shouldSubmitOnEnter } from "@flowy/design-system";
import { cn } from "@flowy/design-system";

const SUGGESTION_KEYS = [
  "message.branch.suggestions.mermaid",
  "message.branch.suggestions.simplify",
  "message.branch.suggestions.example",
] as const;

/** Opens a one-shot fork chat branched from a settled assistant turn. */
export function TurnBranchButton(_turn: { sessionId: string; turnId: string }) {
  const { t } = useTranslation("chat");
  const [open, setOpen] = useState(false);
  const [prompt, setPrompt] = useState("");
  const submitting = false;
  const [error] = useState<false | "generic" | "notBranchable">(false);
  const coarsePointer = useCoarsePointer();

  return (
    <Popover
      open={open}
      onOpenChange={(nextOpen) => {
        if (!submitting) setOpen(nextOpen);
      }}
    >
      <PopoverAnchor asChild>
        <div className="flex items-center">
          <IconButton
            size="sm"
            label={t("message.branch.open")}
            icon={<BranchingChatBubbleIcon />}
            aria-expanded={open}
            disabled
            onClick={() => setOpen((current) => !current)}
            className="text-muted-foreground hover:text-foreground"
          />
        </div>
      </PopoverAnchor>
      <PopoverContent
        align="start"
        collisionPadding={CHAT_POPOVER_FIT.collisionPadding}
        className={cn("w-80", CHAT_POPOVER_FIT.className)}
      >
        <PopoverHeader>
          <PopoverTitle>{t("message.branch.title")}</PopoverTitle>
          <PopoverDescription>{t("message.branch.description")}</PopoverDescription>
        </PopoverHeader>
        <div className="flex flex-wrap gap-2" aria-label={t("message.branch.suggestionsLabel")}>
          {SUGGESTION_KEYS.map((key) => {
            const suggestion = t(key);
            return (
              <Button
                key={key}
                type="button"
                size="xs"
                variant="outline"
                disabled
                className="h-auto min-h-6 whitespace-normal py-1 text-left"
              >
                {suggestion}
              </Button>
            );
          })}
        </div>
        <form
          className="flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault();
          }}
        >
          <Textarea
            value={prompt}
            onChange={(event) => setPrompt(event.target.value)}
            onKeyDown={(event) => {
              // Same Enter rule as the chat composer.
              if (shouldSubmitOnEnter(event, { enterSends: !coarsePointer })) {
                event.preventDefault();
              }
            }}
            maxLength={TURN_BRANCH_PROMPT_MAX_LENGTH}
            rows={3}
            disabled
            placeholder={t("message.branch.promptPlaceholder")}
            className="text-aux md:text-aux"
            autoFocus
          />
          <div className="flex items-center justify-between gap-2">
            {error ? (
              <span aria-live="polite" className="text-aux text-destructive">
                {t(
                  error === "notBranchable"
                    ? "message.branch.notBranchable"
                    : "message.branch.submitFailed",
                )}
              </span>
            ) : (
              <span />
            )}
            <Button type="submit" size="sm" disabled>
              {submitting ? t("message.branch.submitting") : t("message.branch.submit")}
            </Button>
          </div>
        </form>
      </PopoverContent>
    </Popover>
  );
}
