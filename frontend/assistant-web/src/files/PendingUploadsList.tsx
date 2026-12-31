import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  File as FileGlyph,
  FileArchive,
  FileAudio,
  FileCode,
  FileImage,
  FileJson,
  FileSpreadsheet,
  FileText,
  FileVideo,
  Play,
  X,
  type LucideIcon,
} from "@flowy/design-system";
import { Zoom } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { cn } from "@flowy/design-system";
import { UploadRing } from "../chat/composer/ComposerChip";
import { ImagePreviewContent, type PreviewContentProps } from "../chat/composer/ImagePreviewContent";
import { VideoPreviewContent } from "../chat/composer/VideoPreviewContent";
import { captureVideoPoster } from "../chat/composer/video-poster";

import type { FileStore } from "../assistant-api/files";

type Draft = ReturnType<FileStore["pending"]>[number];
export interface PendingUploadsListProps {
  files: FileStore;
  target: string | null;
  busy: boolean;
}

type FileKind =
  | "code"
  | "data"
  | "table"
  | "text"
  | "pdf"
  | "sheet"
  | "archive"
  | "audio"
  | "video"
  | "image"
  | "other";

// `text` decides whether the card reads a snippet, and `mono` sets it in the
// code stack. Both hang off the kind so the glyph and the preview never disagree
// about what a file is.
const KINDS: Record<FileKind, { Icon: LucideIcon; text: boolean; mono: boolean }> = {
  code: { Icon: FileCode, text: true, mono: true },
  data: { Icon: FileJson, text: true, mono: true },
  table: { Icon: FileSpreadsheet, text: true, mono: true },
  text: { Icon: FileText, text: true, mono: false },
  pdf: { Icon: FileText, text: false, mono: false },
  sheet: { Icon: FileSpreadsheet, text: false, mono: false },
  archive: { Icon: FileArchive, text: false, mono: false },
  audio: { Icon: FileAudio, text: false, mono: false },
  video: { Icon: FileVideo, text: false, mono: false },
  image: { Icon: FileImage, text: false, mono: false },
  other: { Icon: FileGlyph, text: false, mono: false },
};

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

const TEXT_MIME = /^(text\/|application\/(json|xml|javascript|x-sh|x-yaml|toml)\b)/;

function extensionOf(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

function fileKind(file: File | Draft): FileKind {
  const byExtension = KIND_BY_EXTENSION.get(extensionOf(file.name));
  if (byExtension) return byExtension;
  if (!("type" in file)) return "other";
  const type = file.type;
  if (type.startsWith("image/")) return "image";
  if (type.startsWith("audio/")) return "audio";
  if (type.startsWith("video/")) return "video";
  if (type === "application/pdf") return "pdf";
  if (TEXT_MIME.test(type)) return "text";
  return "other";
}

const SNIPPET_BYTES = 1024;

/** The first kilobyte of a text file, or "" until it is read or when it reads as binary. */
function useTextSnippet(file: File | Draft, enabled: boolean): string {
  const [snippet, setSnippet] = useState<{ file: File; text: string } | null>(null);

  useEffect(() => {
    if (!enabled || !("slice" in file)) return;
    let live = true;
    file
      .slice(0, SNIPPET_BYTES)
      .text()
      .then(
        (text) => {
          // An extension can name two formats (`.ts` is also MPEG transport
          // stream), and a NUL byte never appears in text.
          if (live) setSnippet({ file, text: text.includes("\u0000") ? "" : text.trimEnd() });
        },
        () => {},
      );
    return () => {
      live = false;
    };
  }, [file, enabled]);

  return snippet?.file === file ? snippet.text : "";
}

interface CardProps {
  file: File | Draft;
  draft: Draft;
  onCheck?: () => void;
  /** The send-order label the agent sees, such as "#File 2". */
  label: string;
  index: number;
  onRemove?: () => void;
  progress?: number | null;
}

/**
 * The card chrome both kinds share: a 96px tile, its send-order number, and
 * the top-right action. The action slot holds either the remove button or the
 * upload ring, never both, which is what keeps a file from being removed while
 * its bytes are in flight.
 */
function PendingCard({
  file,
  draft,
  label,
  index,
  onRemove,
  progress,
  children,
}: CardProps & { children: ReactNode }) {
  const { t } = useTranslation("chat");
  // The action floats over a thumbnail, so it carries its own surface and a
  // hairline rather than a shadow. Its visible box stays 24px to leave the
  // thumbnail visible, and the hit area reaches 6px past it, under half the
  // tray's 8px gap.
  const slot =
    "absolute right-1 top-1 flex size-6 items-center justify-center rounded-full border border-border bg-surface text-foreground";

  return (
    <li data-upload-id={draft.uploadId} data-upload-state={draft.state} data-parse-state={draft.parseState}
      className="relative size-24 shrink-0" title={`${label} · ${file.name}`}>
      <span className="sr-only">{label}</span>
      {children}
      <span
        data-pending-card-overlay
        aria-hidden
        className="pointer-events-none absolute left-1 top-1 flex h-5 min-w-5 items-center justify-center rounded-full border border-border bg-surface px-1 text-badge text-foreground tabular-nums"
      >
        {index}
      </span>
      {progress !== undefined ? (
        <span data-pending-card-overlay className={cn(slot, "right-auto left-1/2 -translate-x-1/2")}>
          <UploadRing
            progress={progress}
            label={t("composer.uploadProgressFor", { name: file.name, defaultValue: file.name })}
            className="m-0"
          />
        </span>
      ) : null}
      {onRemove ? (
        <button
          type="button"
          data-pending-card-overlay
          onClick={onRemove}
          aria-label={t("common:files.cancel") + " · #" + index + " · " + file.name}
          title={t("common:files.cancel") + " · #" + index + " · " + file.name}
          className={cn(
            slot,
            "outline-1 outline-offset-0 outline-transparent transition-colors after:absolute after:-inset-1.5 hover:bg-surface-hover focus-visible:outline-solid focus-visible:outline-ring/50",
          )}
        >
          <X className="size-3" strokeWidth={2.5} aria-hidden />
        </button>
      ) : null}
    </li>
  );
}

function PendingDocumentPreview(props: CardProps) {
  const { file } = props;
  const {t} = useTranslation();
  const status = t("files." + props.draft.state);
  const parse = t("files.parse." + props.draft.parseState);
  const kind = KINDS[fileKind(file)];
  const snippet = useTextSnippet(file, kind.text);
  const extension = extensionOf(file.name);

  return (
    <PendingCard {...props}>
      <button type="button" disabled={!props.onCheck} onClick={props.onCheck}
        aria-label={[t("files.check"), "#" + props.index, file.name, status, parse].join(" · ")}
        className="flex size-24 flex-col overflow-hidden rounded-8 border border-border bg-surface select-none">
        <div className="relative min-h-0 flex-1 overflow-hidden bg-surface-muted">
          {snippet ? (
            <div
              aria-hidden
              data-pending-doc-page
              className={cn(
                // The top inset clears the number and the action, which sit
                // over this band, so the file's first line stays visible.
                "pending-doc-page absolute left-0 top-0 overflow-hidden whitespace-pre-wrap break-words px-5 pt-16 pb-5 text-aux text-muted-foreground",
                kind.mono && "font-mono",
              )}
            >
              {snippet}
            </div>
          ) : (
            <div className="flex h-full flex-col items-center justify-center gap-1 text-muted-foreground">
              {props.progress === undefined && <kind.Icon className="size-6" strokeWidth={1.5} aria-hidden />}
              <span aria-live="polite" className="flex w-full flex-col text-center text-aux">
                <span className="truncate">{status}</span>
                <span className="truncate">{parse}</span>
              </span>
            </div>
          )}
        </div>
        <span className="truncate border-t border-border px-2 py-1 text-aux text-foreground">
          {file.name}
        </span>
      </button>
    </PendingCard>
  );
}

// The zoom button covers the whole card when focused, so the focus edge is the
// card's own outline and no glyph is needed.
const NoGlyph = () => null;

function PendingImagePreview(props: CardProps & {file: File}) {
  const { file } = props;
  const { t } = useTranslation("chat");
  const [src, setSrc] = useState<string>();
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    const url = URL.createObjectURL(file);
    setSrc(url);
    setFailed(false);
    return () => URL.revokeObjectURL(url);
  }, [file]);

  // Browsers that cannot decode a format (HEIC on most desktops) fire onError,
  // and an empty frame would hide which file is attached.
  if (failed || !src) return <PendingDocumentPreview {...props} />;

  return (
    <PendingCard {...props}>
      <div className="pending-image-card size-24">
        <Zoom
          a11yNameButtonZoom={t("composer.previewImage")}
          a11yNameButtonUnzoom={t("composer.closeImagePreview")}
          classDialog="pending-image-preview"
          IconZoom={NoGlyph}
          IconUnzoom={X}
          ZoomContent={ImagePreviewContent}
          canSwipeToUnzoom={false}
          zoomMargin={64}
        >
          <img
            src={src}
            alt={file.name}
            className="visible size-24 rounded-8 border border-border bg-surface-muted object-cover"
            onError={() => setFailed(true)}
          />
        </Zoom>
      </div>
    </PendingCard>
  );
}

interface VideoPreview {
  file: File;
  /** The file itself, which the viewer plays. */
  src: string;
  poster: string;
  duration: number | null;
}

/**
 * The file's playable URL and its poster, or undefined until the poster is
 * captured, which never happens for a video the browser cannot decode.
 */
function useVideoPreview(file: File): VideoPreview | undefined {
  const [preview, setPreview] = useState<VideoPreview>();

  useEffect(() => {
    const src = URL.createObjectURL(file);
    const controller = new AbortController();
    let poster: string | undefined;
    captureVideoPoster(src, controller.signal).then(
      (frame) => {
        if (controller.signal.aborted) return;
        poster = URL.createObjectURL(frame.blob);
        setPreview({ file, src, poster, duration: frame.duration });
      },
      () => {},
    );
    return () => {
      controller.abort();
      URL.revokeObjectURL(src);
      if (poster) URL.revokeObjectURL(poster);
    };
  }, [file]);

  return preview?.file === file ? preview : undefined;
}

/** 42 → "0:42", 3725 → "1:02:05". */
function formatDuration(seconds: number): string {
  // A clip under half a second still has a length worth showing.
  const total = Math.max(1, Math.round(seconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = String(total % 60).padStart(2, "0");
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${rest}` : `${minutes}:${rest}`;
}

function PendingVideoPreview(props: CardProps & {file: File}) {
  const { file } = props;
  const { t } = useTranslation("chat");
  const preview = useVideoPreview(file);
  const [failed, setFailed] = useState(false);
  const src = preview?.src;
  const ZoomContent = useMemo(
    () =>
      src
        ? (content: PreviewContentProps) => <VideoPreviewContent {...content} src={src} />
        : undefined,
    [src],
  );

  // Until the poster lands, and for a video the browser cannot decode, the
  // file card stands in. Its glyph already says video, so the swap to the
  // frame reads as the preview arriving rather than the card changing kind.
  if (!preview || failed) return <PendingDocumentPreview {...props} />;

  return (
    <PendingCard {...props}>
      <div className="pending-image-card size-24">
        <Zoom
          a11yNameButtonZoom={t("composer.playVideo")}
          a11yNameButtonUnzoom={t("composer.closeImagePreview")}
          classDialog="pending-image-preview"
          IconZoom={NoGlyph}
          IconUnzoom={X}
          ZoomContent={ZoomContent}
          canSwipeToUnzoom={false}
          zoomMargin={64}
        >
          <img
            src={preview.poster}
            alt={file.name}
            className="visible size-24 rounded-8 border border-border bg-surface-muted object-cover"
            onError={() => setFailed(true)}
          />
        </Zoom>
      </div>
      <span
        data-pending-card-overlay
        aria-hidden
        className="pointer-events-none absolute inset-0 m-auto flex size-8 items-center justify-center rounded-full border border-border bg-surface text-foreground"
      >
        <Play className="size-3.5 translate-x-px fill-current" strokeWidth={2.5} />
      </span>
      {preview.duration ? (
        <span
          data-pending-card-overlay
          aria-hidden
          className="pointer-events-none absolute bottom-1 right-1 flex h-5 items-center rounded-full border border-border bg-surface px-2 text-badge text-foreground tabular-nums"
        >
          {formatDuration(preview.duration)}
        </span>
      ) : null}
    </PendingCard>
  );
}

/**
 * Pending attachments as one row of 96px cards. An image shows its pixels and
 * opens a full-size viewer. A video shows a frame with its length and plays in
 * the same viewer. Any other file shows a scaled render of its first lines when
 * it is text, or its kind's glyph when it is not.
 *
 * Each card carries its send-order number because the turn lists attachments
 * to the agent as "File N", so the guardian can point at "file 2" in the draft.
 * Upload progress rides on the cards, taking the remove button's slot, so the
 * tray does not reflow when a send starts.
 */
export function PendingUploadsList({
  files, target, busy,
}: PendingUploadsListProps) {
  const { t } = useTranslation();
  const uploads = files.pending(target);
  const error = files.view.selectionError?.target === target;
  if (uploads.length === 0 && !error) return null;

  return (
    <>
      {error && (
        <p role="alert" className="mb-1 px-1 text-ui text-destructive">
          {t("files.UNAVAILABLE")}
        </p>
      )}
      {uploads.length > 0 && (
      <div className="mb-3 min-w-0 max-w-full overflow-x-auto overscroll-x-contain [scrollbar-width:thin]">
        <ul className="pending-files flex w-max min-w-full items-start gap-2 p-1">
          {uploads.map((upload, index) => {
            const disabled = busy || upload.cancelling;
            const props: CardProps = {
              draft: upload,
              file: upload,
              label: t("chat:composer.filePill", { index: index + 1 }),
              index: index + 1,
              onCheck: disabled ? undefined : () => void files.check(upload.uploadId),
              onRemove: disabled ? undefined : () => void files.cancel(upload.uploadId),
              progress: upload.state === "receiving" ? null : undefined,
            };
            // The desktop selection is metadata only. Never reconstruct a File from its name.
            if (typeof File !== "undefined" && props.file instanceof File) {
              if (props.file.type.startsWith("image/"))
                return <PendingImagePreview key={upload.uploadId} {...props} file={props.file} />;
              if (fileKind(props.file) === "video")
                return <PendingVideoPreview key={upload.uploadId} {...props} file={props.file} />;
            }
            return <PendingDocumentPreview key={upload.uploadId} {...props} />;
          })}
        </ul>
      </div>
      )}
    </>
  );
}
