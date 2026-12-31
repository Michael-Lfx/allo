// One file opened on its own, wherever it opens: a chat's Outputs tab and the
// projects and memory browsers. Each host reads the file its own way and fills
// the header's parts; the layout and the header are this one.
// docs/domains/chats.md#outputs

import { useState, type ReactNode } from "react";
import { Button } from "@flowy/design-system";
import { useCopyFeedback } from "../chat/use-copy-feedback";
import { useTranslation } from "react-i18next";
import { Markdown } from "@flowy/design-system/markdown";
import { type FileAction, FileActionsMenu } from "./file-actions";

/**
 * A file's header above the file. Fills its parent's height; the file below
 * the header scrolls when it is taller than the rest.
 */
export function FileDetail({ header, children }: { header: ReactNode; children: ReactNode }) {
  return (
    <div data-file-detail className="flex h-full min-h-0 flex-1 flex-col">
      {header}
      <div className="min-h-0 flex-1 overflow-y-auto">{children}</div>
    </div>
  );
}

export interface FileDetailHeaderProps {
  /** The way back to the list the file opened from, where there is one. */
  back?: ReactNode;
  /** The file's name; absent where the host names the file itself. */
  title?: ReactNode;
  /** Shown on hover over the title, such as the file's full path. */
  titleHint?: string;
  /** One line under the title, such as the file's type or folder. */
  subtitle?: ReactNode;
  /** What acts on the file in place while it is edited, such as Save. */
  controls?: ReactNode;
  /** The file's ⋯ menu, Edit first where it can be edited, then Copy path and Download. */
  actions?: FileAction[];
  /** Names the ⋯ button to assistive tech. */
  actionsLabel?: string;
  /** Told each time the ⋯ menu opens, so a host can read what it offers again. */
  onActionsOpen?: () => void;
}

/** The one header a file has, in every host. */
export function FileDetailHeader({
  back,
  title,
  titleHint,
  subtitle,
  controls,
  actions = [],
  actionsLabel = "",
  onActionsOpen,
}: FileDetailHeaderProps) {
  return (
    // Where the name and what acts on the file do not fit on one line, the
    // controls and the menu wrap to a second line rather than cut the name.
    <div className="flex min-h-14 shrink-0 flex-wrap items-center gap-2 border-b border-border bg-surface px-3 py-2">
      {back}
      <div className="min-w-32 flex-1">
        {title ? (
          <div className="truncate text-ui text-foreground" title={titleHint}>
            {title}
          </div>
        ) : null}
        {subtitle ? (
          <div className="flex min-w-0 items-center gap-1 overflow-hidden whitespace-nowrap text-aux text-muted-foreground">
            {subtitle}
          </div>
        ) : null}
      </div>
      {/* Bounded and wrapping, so a long save state never pushes the menu out of sight. */}
      <div className="ml-auto flex max-w-full flex-wrap items-center justify-end gap-2">
        {controls}
        <FileActionsMenu actions={actions} label={actionsLabel} onOpen={onActionsOpen} />
      </div>
    </div>
  );
}

const codeExtensions = new Set("js jsx ts tsx css py rs java cpp c go sh sql json yaml yml xml toml".split(" "));

export function TextReader({ text, markdown, extension }: { text: string; markdown: boolean; extension: string }) {
  const { t } = useTranslation();
  const { copy, copiedText } = useCopyFeedback();
  const [source, setSource] = useState(false);
  const language = markdown ? "markdown" : codeExtensions.has(extension) ? extension : null;
  // A source file can itself contain closing fences. Fall back to escaped
  // plain text when highlighting would create an oversized document.
  let code: string | undefined;
  if (language && (!markdown || source) && text.length <= 131072) {
    let size = 3;
    for (const match of text.matchAll(/~{3,}/g)) size = Math.max(size, match[0].length + 1);
    if (size < 100) {
      const fence = "~".repeat(size);
      code = fence + language + "\n" + text + "\n" + fence;
    }
  }
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 justify-end gap-2 border-b border-border px-3 py-1">
        {markdown && <Button size="xs" variant="ghost" data-toggle-source aria-pressed={source}
          onClick={() => setSource(!source)}>{t(source ? "files.preview" : "files:pane.source")}</Button>}
        <Button size="xs" variant="ghost" data-copy-source onClick={() => void copy(text)}>
          {t(copiedText === text ? "message.copied" : "files:view.copy")}
        </Button>
      </div>
      <div className="min-h-0 flex-1 overflow-auto bg-surface p-4 md:p-6">
        {markdown && !source ? (
          <Markdown className="text-foreground" complete inert allowMermaid copyUrlLabel={t("chat:markdown.copyUrl")} controls={false}>
            {text}
          </Markdown>
        ) : code ? (
          <Markdown complete inert lineNumbers controls={false}>{code}</Markdown>
        ) : <pre>{text}</pre>}
      </div>
    </div>
  );
}
