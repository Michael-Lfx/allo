import {
  cloneElement, createContext, isValidElement, useContext, useState, type ComponentProps,
} from "react";
import { useTranslation } from "react-i18next";
import { Check, Copy, IconButton } from "@flowy/design-system";
import { CollapsibleCard, CollapsibleSection } from "./CollapsibleCard";
import { useCopyFeedback } from "./use-copy-feedback";

export const CompleteMessage = createContext(false);

export function ChatCodeBlock({ children }: ComponentProps<"pre">) {
  const { t } = useTranslation();
  const complete = useContext(CompleteMessage);
  const { copy, copiedText } = useCopyFeedback();
  const code = isValidElement<{
    className?: string;
    "data-block"?: string;
    children?: unknown;
  }>(children) ? children : null;
  const language = /(?:^|\s)language-([^\s]+)/.exec(code?.props.className ?? "")?.[1];
  const [open, setOpen] = useState(language !== "element_pick");
  // Keep diagrams and other special fences as inert source. Streamdown adds
  // one terminating newline to the code element, including unlabelled fences.
  const source = typeof code?.props.children === "string"
    ? code.props.children.replace(/\n$/, "")
    : null;
  const copied = copiedText !== null && copiedText === source;

  return (
    <CollapsibleCard className="min-w-0" data-chat-code-block={language === "mermaid" ? "mermaid" : "code"}>
      <CollapsibleSection
        open={open}
        onOpenChange={setOpen}
        title={<span className="truncate text-aux text-muted-foreground">{language ?? t("message.code", "Code")}</span>}
        bodyClassName="relative"
        className="group/code relative [&>button]:pr-9"
      >
        {open && (code ? cloneElement(code, { "data-block": "true" }) : children)}
        {open && complete && source && (
          <IconButton
            data-copy-code
            label={copied ? t("message.copied") : t("message.copyCode", "Copy code")}
            icon={copied ? <Check /> : <Copy />}
            size="xs"
            className="absolute bottom-full right-1 -translate-y-0.5 text-muted-foreground hover:text-foreground [@media(hover:hover)]:opacity-0 group-hover/code:opacity-100 group-focus-within/code:opacity-100"
            onClick={() => void copy(source)}
          />
        )}
      </CollapsibleSection>
    </CollapsibleCard>
  );
}
