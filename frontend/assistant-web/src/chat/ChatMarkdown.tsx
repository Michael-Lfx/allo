import { useTranslation } from "react-i18next";
import type { ComponentPropsWithoutRef } from "react";
import { Markdown } from "@flowy/design-system/markdown";
import { cn } from "@flowy/design-system";
import { ChatCodeBlock, CompleteMessage, CodeMessage } from "./ChatCodeBlock";
type ChatInlineCodeProps = ComponentPropsWithoutRef<"code"> & { node?: unknown };

const HEX_COLOR_LITERAL = /^#[0-9a-f]{3}(?:[0-9a-f]{3})?$/i;

function ChatInlineCode({ children, className, node: _node, ...props }: ChatInlineCodeProps) {
  const color = typeof children === "string" && HEX_COLOR_LITERAL.test(children) ? children : null;

  return (
    <code {...props} className={cn("font-mono", className)} data-streamdown="inline-code">
      {children}
      {color ? (
        <span
          aria-hidden="true"
          className="ml-1 inline-block size-3 rounded-4 border border-border-strong align-middle"
          data-chat-color-preview={color}
          style={{ backgroundColor: color }}
        />
      ) : null}
    </code>
  );
}

export function ChatMarkdown({ text, complete, messageId }: { messageId?: string; text: string; complete: boolean }) {
  const { t } = useTranslation();
  return (
    <CodeMessage.Provider value={{messageId, text}}>
      <CompleteMessage.Provider value={complete}>
        <Markdown
          className="rome-markdown-message min-w-0 text-foreground"
          compact={false}
          preserveSoftBreaks
          complete={complete}
          inert
          allowMermaid
          copyUrlLabel={t("chat:markdown.copyUrl")}
          controls={false}
          inlineCodeComponent={ChatInlineCode}
          preComponent={ChatCodeBlock}
        >
          {text}
        </Markdown>
      </CompleteMessage.Provider>
    </CodeMessage.Provider>
  );
}
