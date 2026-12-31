import type { ReactNode } from "react";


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
}

/** The one header a file has, in every host. */
export function FileDetailHeader({
  back,
  title,
  titleHint,
  subtitle,
  controls,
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
      </div>
    </div>
  );
}
