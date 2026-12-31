import {
  cloneElement, createContext, isValidElement, useContext, useState, type ComponentProps,
} from "react";
import { useTranslation } from "react-i18next";
import { Check, Copy, IconButton } from "@flowy/design-system";
import { CollapsibleCard, CollapsibleSection } from "./CollapsibleCard";
import { useCopyFeedback } from "./use-copy-feedback";

export const CompleteMessage = createContext(false);

export const ChatCodeBlockStateContext = createContext<Map<string, boolean> | null>(null);
export const CodeMessage = createContext<{ messageId?: string; text: string }>({ text: "" });

function fenceStart(text: string, language: string | undefined, source: string | null) {
  if (source === null) return;
  let found: number | undefined;
  for (const match of text.matchAll(/^ {0,3}(?:\x60{3,}|~{3,})[ \t]*([^\s]*)[^\n]*\n/gm)) {
    if ((match[1] || undefined) !== language || !text.startsWith(source, match.index + match[0].length)) continue;
    if (found !== undefined) return;
    found = match.index;
  }
  return found;
}

export function ChatCodeBlock({ children, node }: ComponentProps<"pre"> & {
  node?: { position?: { start?: { offset?: number } } };
}) {
  const { t } = useTranslation();
  const complete = useContext(CompleteMessage);
  const { copy, copiedText } = useCopyFeedback();
  const code = isValidElement<{
    className?: string;
    "data-block"?: string;
    children?: unknown;
  }>(children) ? children : null;
  const language = /(?:^|\s)language-([^\s]+)/.exec(code?.props.className ?? "")?.[1];
  const saved = useContext(ChatCodeBlockStateContext);
  // Streamdown adds
  // one terminating newline to the code element, including unlabelled fences.
  const source = typeof code?.props.children === "string"
    ? code.props.children.replace(/\n$/, "")
    : null;
  const {messageId, text} = useContext(CodeMessage);
  // Sanitized previews can omit source positions. Recover a unique opening
  // fence from the plain source, never share state between ambiguous matches.
  const offset = node?.position?.start?.offset ?? fenceStart(text, language, source);
  const key = messageId && offset !== undefined ? messageId + ":" + offset : undefined;
  const [open, setOpen] = useState(() => (key ? saved?.get(key) : undefined) ?? (language !== "element_pick"));
  const copied = copiedText !== null && copiedText === source;

  return (
    <CollapsibleCard className="min-w-0" data-chat-code-block={language === "mermaid" ? "mermaid" : "code"}>
      <CollapsibleSection
        open={open}
        onOpenChange={next => {
          if (key) saved?.set(key, next);
          setOpen(next);
        }}
        title={<span className="truncate text-aux text-muted-foreground">{language === "mermaid" ? t("chat:markdown.mermaid") : language ?? t("chat:markdown.code")}</span>}
        bodyClassName="relative"
        className="group/code relative [&>button]:pr-9"
      >
        {open && (code ? cloneElement(code, { "data-block": "true" }) : children)}
        {open && complete && language === "mermaid" && source && (
          <details className="text-aux text-muted-foreground">
            <summary className="cursor-pointer">{t("chat:markdown.code")}</summary>
            <pre className="overflow-auto">{source}</pre>
          </details>
        )}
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
