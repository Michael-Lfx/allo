import { Check, Copy } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { IconButton } from "@flowy/design-system";
import { cn } from "@flowy/design-system";
import { useCopyFeedback } from "./use-copy-feedback";

// Under-message copy affordance: copies the turn's raw text (the markdown
// source, not the rendered HTML). Swaps to a check for a beat as feedback.
export function CopyMessageButton({
  text,
  size = "sm",
  className,
}: {
  text: string;
  size?: "xs" | "sm";
  className?: string;
}) {
  const { t } = useTranslation();
  const { copiedText, copy } = useCopyFeedback();
  const copied = copiedText !== null;

  return (
    <IconButton
      size={size}
      label={copied ? t("message.copied", "Copied") : t("message.copy", "Copy message")}
      icon={copied ? <Check /> : <Copy />}
      onClick={() => void copy(text)}
      className={cn("text-muted-foreground hover:text-foreground", className)}
    />
  );
}
