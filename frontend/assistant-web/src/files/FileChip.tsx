import { File as FileIcon, cn } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { FileStore } from "../assistant-api/files";


export function FileChip({
  files, item,
  label,
  className = "file-chip",
  onOpen,
}: {
  files: FileStore; item: Parameters<FileStore["open"]>[0];
  label?: string;
  className?: string;
  onOpen?: () => void;
}) {
  const {t} = useTranslation();
  label = "assetId" in item ? (label ?? "") + item.name + " · v" + item.revision : label ?? t("files.original");
  return (
    <button type="button" title={label}
      onClick={(event) => {
        if (
          event.defaultPrevented ||
          event.metaKey ||
          event.ctrlKey ||
          event.shiftKey ||
          event.altKey ||
          event.button !== 0
        )
          return;
        event.preventDefault();
        onOpen?.();
        void files.open(item);
      }}
      className={cn(
        "inline-flex max-w-full items-center gap-2 rounded-8 border border-border bg-muted px-2 py-1 align-middle text-ui text-foreground !no-underline outline-1 outline-offset-0 outline-transparent hover:border-border-strong focus-visible:outline-solid focus-visible:outline-ring/50",
        className,
      )}
    >
      <FileIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
      <span className="min-w-0 truncate">{label}</span>
    </button>
  );
}
