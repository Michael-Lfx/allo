import { ExternalLink, X } from "@flowy/design-system";
import { useRef } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import type { MemoryItem } from "../backend-stubs";
import { Button, Input, Textarea, SheetDescription } from "@flowy/design-system";
import { IconButton } from "@flowy/design-system";
import { Sheet, SheetTitle } from "@flowy/design-system";
export function MemoryFileSheet({
  item,
  href,
  onClose,
}: {
  item: MemoryItem | null;
  href: string;
  onClose: () => void;
}) {
  const { t } = useTranslation("chat");
  const { t: tFiles } = useTranslation("files");

  const leaveGuard = useRef<(() => Promise<boolean>) | null>(null);
  const close = () => {
    const guard = leaveGuard.current;
    if (!guard) return onClose();
    void guard().then((canLeave) => {
      if (canLeave) onClose();
    });
  };
  return (
    // The sheet is drawn in a portal, but React still passes its clicks up to
    // the message the link sits in, where a tap opens the message's menu.
    <span className="contents" onClick={(event) => event.stopPropagation()}>
      <Sheet
        open
        onClose={close}
        ariaLabel={tFiles("memory.title")}
        widthClassName="w-full max-w-3xl"
      >
        {/* Its height is the row's, with the status bar's inset on top. */}
        <div className="box-content flex h-12 shrink-0 items-center gap-2 border-b border-border px-3 pt-safe">
          <SheetTitle className="flex-1 truncate text-title text-foreground">
            {item?.title ?? tFiles("memory.new")}
          </SheetTitle>
          <Link
            to={href}
            // Only a plain click leaves for the page. One that opens a new tab
            // keeps the sheet, and its edits, here; a plain click with unsaved
            // edits is held by the browser's own leave check before this runs.
            onClick={(event) => {
              if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
              if (event.button === 0) onClose();
            }}
            className="flex shrink-0 items-center gap-1 text-ui text-muted-foreground hover:text-foreground"
          >
            <ExternalLink className="size-4" aria-hidden />
            {t("memoryFile.openPage")}
          </Link>
          <IconButton size="sm" label={t("memoryFile.close")} icon={<X />} onClick={close} />
        </div>
        <div className="min-h-0 flex-1">
          <div className="grid gap-4 overflow-y-auto p-5 text-ui">
            <SheetDescription>{tFiles("memory.draft")}</SheetDescription>
            {item && <p className="wrap-anywhere text-aux">{item.path} · {item.updatedAt}</p>}
            <label>{tFiles("memory.name")}<Input defaultValue={item?.title} /></label>
            <label>{tFiles("memory.content")}
              <Textarea rows={14} defaultValue={item?.content} />
            </label>
            <div className="flex justify-end gap-2">
              {item && <Button disabled variant="ghost">{tFiles("memory.delete")}</Button>}
              <Button disabled>{tFiles("memory.save")}</Button>
            </div>
          </div>
        </div>
      </Sheet>
    </span>
  );
}
