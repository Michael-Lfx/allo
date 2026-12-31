import {
  cn,
  File as FileGlyph,
  FileArchive,
  FileAudio,
  FileCode,
  FileImage,
  FileJson,
  FileSpreadsheet,
  FileText,
  FileVideo,
  X,
} from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { UploadRing } from "../chat/composer/ComposerChip";
import type { FileStore } from "../assistant-api/files";

// PA exposes the selected name and lifecycle only. Never read a path or
// generate a local thumbnail from a browser File in the attachment tray.
const KINDS = {
  code: FileCode,
  data: FileJson,
  table: FileSpreadsheet,
  text: FileText,
  pdf: FileText,
  sheet: FileSpreadsheet,
  archive: FileArchive,
  audio: FileAudio,
  video: FileVideo,
  image: FileImage,
  other: FileGlyph,
};
type FileKind = keyof typeof KINDS;

const EXTENSIONS: Partial<Record<FileKind, string>> = {
  code: "ts tsx js jsx mjs cjs py rs go java kt scala c h cpp hpp cs rb php swift sh sql html css scss less",
  data: "json jsonl yaml yml toml xml ini env",
  table: "csv tsv",
  text: "txt md mdx log rst",
  pdf: "pdf",
  sheet: "xlsx xls ods numbers",
  archive: "zip tar gz tgz bz2 xz 7z rar",
  audio: "mp3 wav flac m4a ogg aac",
  video: "mp4 mov mkv webm avi m4v",
  image: "png jpg jpeg gif webp svg heic heif avif bmp tiff",
};

const KIND_BY_EXTENSION = new Map(
  Object.entries(EXTENSIONS).flatMap(([kind, extensions]) =>
    extensions.split(" ").map((extension) => [extension, kind as FileKind] as const),
  ),
);

function extensionOf(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

function statusTone(state: string, parseState: string) {
  if (state === "failed" || parseState === "failed") {
    return {
      border: "border-destructive-border",
      dot: "bg-destructive",
      text: "text-destructive-fg",
    };
  }
  if (state === "unknown" || parseState === "unsupported") {
    return {
      border: "border-warning-border",
      dot: "bg-warning",
      text: "text-warning-fg",
    };
  }
  if (state === "receiving") {
    return {
      border: "border-border",
      dot: "bg-info",
      text: "text-muted-foreground",
    };
  }
  if (state === "accepted" && parseState === "parsed") {
    return {
      border: "border-border",
      dot: "bg-success",
      text: "text-muted-foreground",
    };
  }
  return {
    border: "border-border",
    dot: "bg-muted-foreground/60",
    text: "text-muted-foreground",
  };
}

export function PendingUploadsList({
  files,
  target,
  busy,
}: {
  files: FileStore;
  target: string | null;
  busy: boolean;
}) {
  const { t } = useTranslation();
  const uploads = files.pending(target);
  const error = files.view.selectionError?.target === target;
  if (!error && !uploads.length) return null;
  return (
    <>
      {error && (
        <p role="alert" data-upload-error className="mb-1 px-1 text-ui text-destructive">
          {t("files.UNAVAILABLE")}
        </p>
      )}
      {uploads.length > 0 && (
        <div className="mb-3 min-w-0 max-w-full overflow-x-auto overscroll-x-contain [scrollbar-width:thin]">
          <ul className="pending-files flex w-max min-w-full items-start gap-2 p-1">
            {uploads.map((file, index) => {
              const order = index + 1;
              const extension = extensionOf(file.name);
              const Icon = KINDS[KIND_BY_EXTENSION.get(extension) ?? "other"];
              const status = t("files." + file.state) + " · " + t("files.parse." + file.parseState);
              const tone = statusTone(file.state, file.parseState);
              const disabled = busy || file.cancelling;
              return (
                <li
                  key={file.uploadId}
                  data-upload-id={file.uploadId}
                  data-upload-state={file.state}
                  data-parse-state={file.parseState}
                  className="relative size-24 shrink-0"
                  title={`#${order} · ${file.name} · ${status}`}
                >
                  <button
                    type="button"
                    aria-label={`${t("files.check")} · #${order} · ${file.name} · ${status}`}
                    title={`${t("files.check")} · #${order} · ${status}`}
                    disabled={disabled}
                    onClick={() => void files.check(file.uploadId)}
                    className={cn(
                      "flex size-24 flex-col overflow-hidden rounded-8 border bg-surface text-left select-none outline-1 outline-offset-0 outline-transparent transition-colors hover:bg-surface-hover/40 focus-visible:outline-solid focus-visible:outline-ring/50 disabled:cursor-default",
                      tone.border,
                    )}
                  >
                    <span className="relative flex min-h-0 w-full flex-1 flex-col items-center justify-end gap-0.5 overflow-hidden bg-surface-muted px-0.5 pb-1">
                      {file.state !== "receiving" && (
                        <span className="relative">
                          <Icon className="size-5 text-muted-foreground" strokeWidth={1.5} aria-hidden />
                          <span aria-hidden className={cn("absolute bottom-0 right-0 size-1.5 rounded-full", tone.dot)} />
                        </span>
                      )}
                      <span aria-live="polite" className={cn("flex w-full flex-col text-center text-aux", tone.text)}>
                        <span className="truncate">{t("files." + file.state)}</span>
                        <span className="truncate">{t("files.parse." + file.parseState)}</span>
                      </span>
                    </span>
                    <span className="w-full truncate border-t border-border px-2 py-1 text-aux text-foreground">
                      {file.name}
                    </span>
                  </button>
                  <span
                    data-pending-card-overlay
                    aria-hidden
                    className="pointer-events-none absolute left-1 top-1 flex h-5 min-w-5 items-center justify-center rounded-full border border-border bg-surface px-1 text-badge text-foreground tabular-nums"
                  >
                    {order}
                  </span>
                  {file.state === "receiving" && (
                    <UploadRing
                      progress={null}
                      label={`#${order} · ${file.name} · ${t("files.receiving")}`}
                      className="pointer-events-none absolute left-1/2 top-2 m-0 -translate-x-1/2 text-info-fg"
                    />
                  )}
                  <button
                    type="button"
                    data-pending-card-overlay
                    disabled={disabled}
                    onClick={() => void files.cancel(file.uploadId)}
                    aria-label={`${t("files.cancel")} · #${order} · ${file.name}`}
                    title={`${t("files.cancel")} · #${order} · ${file.name}`}
                    className="absolute right-1 top-1 flex size-6 items-center justify-center rounded-full border border-border bg-surface text-foreground outline-1 outline-offset-0 outline-transparent transition-colors after:absolute after:-inset-1.5 hover:bg-surface-hover focus-visible:outline-solid focus-visible:outline-ring/50 disabled:cursor-not-allowed disabled:opacity-45"
                  >
                    <X className="size-3" strokeWidth={2.5} aria-hidden />
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      )}
    </>
  );
}
