import type { ReactNode } from "react";
import { cn, File, FileAudio, FileCode, FileImage, FileJson, FileText, FileVideo } from "@flowy/design-system";

function fileIconFor(name: string) {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "apng"].includes(ext)) return FileImage;
  if (["mp4", "mov", "m4v", "ogv", "webm"].includes(ext)) return FileVideo;
  if (["aac", "flac", "m4a", "mp3", "oga", "ogg", "opus", "wav", "weba"].includes(ext))
    return FileAudio;
  if (["pdf", "docx", "md", "mdx", "txt"].includes(ext)) return FileText;
  if (ext === "json") return FileJson;
  if (
    [
      "yaml",
      "yml",
      "ts",
      "tsx",
      "js",
      "jsx",
      "mjs",
      "cjs",
      "css",
      "scss",
      "html",
      "py",
      "rs",
      "go",
      "toml",
      "sh",
      "lock",
    ].includes(ext)
  )
    return FileCode;
  return File;
}

const ROW_CLASS =
  "flex w-full items-center gap-2 rounded-8 px-2 py-1 text-left text-foreground hover:bg-surface-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";

// PA identifies files by the original message and revision. There are no path actions.
export function FileRow({ name, revision, onSelect, action, description, unavailable }: {
  name: string;
  revision?: string;
  onSelect: () => void;
  action: ReactNode;
  description?: string;
  unavailable?: string;
}) {
  const Icon = fileIconFor(name);
  const label = revision ? name + " · v" + revision : name;
  return (
    <section
      className="flex w-full select-none items-stretch rounded-8"
      style={{ WebkitTouchCallout: "none" }}
    >
      {unavailable ? (
        <span className={cn(ROW_CLASS, "file-chip min-h-11 min-w-0 flex-1")}>{name} · {unavailable}</span>
      ) : (
        <button
          type="button"
          onClick={onSelect}
          title={label}
          className={cn(ROW_CLASS, "file-chip min-h-11 min-w-0 flex-1")}
        >
          <Icon size={16} strokeWidth={1.6} className="shrink-0 text-muted-foreground" aria-hidden="true" />
          <span className="min-w-0 flex-1 truncate text-ui">{label}</span>
        </button>
      )}
      {description && <small className="my-auto hidden min-w-0 truncate text-muted-foreground md:block" title={description}>{description}</small>}
      <div className="my-auto">{action}</div>
    </section>
  );
}
