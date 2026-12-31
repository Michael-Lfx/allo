import { useQueryClient } from "@tanstack/react-query";
import { type MutableRefObject, type ReactNode, useEffect } from "react";
import { useTranslation } from "react-i18next";
import type { FileViewHeaderParts } from "../FileView";
import { FileDetail } from "../file-detail";
import { FileViewBody, useFileViewHeaderParts } from "../FileView";
import type { Reading } from "../../assistant-api/files";
import type { ChatOutput } from "./chat-outputs";

const PROJECTS_ROOT = "projects";

/** Settles any unsaved edit before a host leaves the editor. See `OutputsPanel`'s `leaveGuard`. */
export type LeaveGuard = MutableRefObject<(() => Promise<boolean>) | null>;

/** Runs `leave` once the editor in `guard` has settled its unsaved edits and allowed it. */
export function leaveEditor(guard: LeaveGuard, leave: () => void) {
  const settle = guard.current;
  if (!settle) return leave();
  void settle().then((canLeave) => {
    if (canLeave) leave();
  });
}

/** The query key of the text a read-only preview shows. */
export const outputTextKey = (url: string | null) => ["chat-output-text", url] as const;

/**
 * The logical path the file browser uses (`projects/<path>`) for an output
 * that is a file in the projects folder, or null for any other output. The
 * output's link is the file's path as it is, not a URL, so each segment is
 * encoded before the browser's own decoder checks it: a name with a `%` in it
 * comes back as itself.
 */
export function projectPathOf(output: Pick<ChatOutput, "link">): string | null {
  const prefix = "/projects/";
  if (!output.link?.startsWith(prefix)) return null;
  const encoded = output.link.slice(prefix.length).split("/").map(encodeURIComponent).join("/");
  const segments = encoded.split("/").map(decodeURIComponent);
  const path = segments.some((s) => !s || s === "." || s === ".." || s.includes("\\")) ? null : segments.join("/");
  return path === null ? null : `${PROJECTS_ROOT}/${path}`;
}

export function useEditablePath(output: ChatOutput, candidate: boolean): string | null {
  const path = candidate && !output.missing ? projectPathOf(output) : null;
  if (!path) return null;
  return null;
}

/**
 * One project file in the Projects page's editor, under the output's header.
 * Edits save as they do there, and the preview it came from reads again once
 * the editor closes.
 */
export function OutputEditor({
  path,
  reading,
  textUrl = null,
  leaveGuard,
  header,
}: {
  path: string;
  reading: Reading;
  /** The content URL of the preview this stands in for. */
  textUrl?: string | null;
  leaveGuard?: LeaveGuard;
  /** The output's header, with the editor's own parts such as Save. */
  header: (parts: FileViewHeaderParts) => ReactNode;
}) {
  const { t } = useTranslation("files");
  const queryClient = useQueryClient();
  useEffect(
    () => () => void queryClient.resetQueries({ queryKey: outputTextKey(textUrl), exact: true }),
    [queryClient, textUrl],
  );
  const parts = useFileViewHeaderParts(Boolean(leaveGuard) || t("projects.rootLabel").length >= 0, [], path);
  return (
    <FileDetail header={header(parts)}>
      <FileViewBody selectedFile={reading} logicalPath={path} />
    </FileDetail>
  );
}
