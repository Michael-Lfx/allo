// One preview for a file, by the kind the server gives it (`describeFile`):
// the projects viewer and a chat's Outputs tab both draw files with it.
// docs/domains/chats.md#outputs

import { type ReactNode, Suspense, useMemo, useState, lazy as lazyPreview } from "react";
import { useTranslation } from "react-i18next";
import type { Reading } from "../assistant-api/files";
import { format, staticHtml, table } from "../reader/static";
import { isDesktopEnvironment } from "@flowy/desktop-bridge";
import { TextReader } from "./file-detail";
import {
  FileAskRome,
  FrameAskRome,
  type QuotedFile,
} from "./file-ask-rome";
const DocxPreviewPane = lazyPreview(() =>
  import("./docx-preview-pane").then((module) => ({
    default: module.DocxPreviewPane,
  })),
);

const SpreadsheetPreviewPane = lazyPreview(() =>
  import("./spreadsheet-preview-pane").then((module) => ({
    default: module.SpreadsheetPreviewPane,
  })),
);

export interface FilePreviewProps {
  file: Reading;
  /** What a file with no preview shows. */
  fallback?: ReactNode;
  /**
   * The file as a comment on text selected in it names it. Where a chat beside
   * the preview takes comments (`FileAskRomeContext`), such a selection offers
   * Ask Rome (docs/domains/chats.md#comment). Absent, it offers none.
   */
  quoted?: QuotedFile | null;
}

/**
 * Fills its parent's height; a host gives it one. Text selected in it offers
 * Ask Rome where `quoted` names the file: its own text, and the page an HTML
 * file draws without running. A source the host draws in an editor reads its
 * own selection (`EditorAskRome`).
 */
export function FilePreview(props: FilePreviewProps) {
  const [root, setRoot] = useState<HTMLDivElement | null>(null);
  const [frame, setFrame] = useState<HTMLIFrameElement | null>(null);
  const { quoted } = props;
  return (
    <>
      {/* Lays out nothing: the preview fills its host as it did without it. */}
      <div ref={setRoot} className="contents">
        <FilePreviewContent {...props} frameRef={setFrame} />
      </div>
      {quoted ? <FileAskRome file={quoted} root={root} /> : null}
      {quoted && frame ? <FrameAskRome file={quoted} frame={frame} /> : null}
    </>
  );
}

function FilePreviewContent({
  file,
  fallback,
  quoted,
  frameRef,
}: FilePreviewProps & { frameRef: (frame: HTMLIFrameElement | null) => void }) {
  const { t } = useTranslation("files");
  const {name:title, type, text} = file;
  const ext = title.split(".").pop()?.toLowerCase() ?? "";
  const kind = format(title, type);
  const macro = /^(docm|xlsm|dotm|xltm|xlsb)$/.test(ext) || /macroenabled/i.test(type);
  const docx = ext === "docx" || /officedocument\.wordprocessingml/i.test(type);
  const spreadsheet = ext === "xlsx" || /officedocument\.spreadsheetml/i.test(type);
  const textPreviewKind = kind === "csv" || kind === "tsv" ? "delimited" : kind;
  const delimitedRows = useMemo(
    () => {
      if (textPreviewKind !== "delimited" || macro || docx || spreadsheet) return [];
      try { return table(text, kind === "tsv" ? "\t" : ","); }
      catch { return null; }
    },
    [text, textPreviewKind, kind, macro, docx, spreadsheet],
  );
  if (macro || ((docx || spreadsheet) && (!text.trim() || /[\x00-\x08\x0b\x0c\x0e-\x1f]/.test(text)))) {
    return <p role="status">{t("view.documentUnavailable")}</p>;
  }
  const projected = <pre data-document-text className="whitespace-pre-wrap wrap-anywhere">{text}</pre>;
  if (!docx && !spreadsheet) {
    if (kind === "md" || kind === "text" || (kind === "unsupported" && /^(js|jsx|ts|tsx|css|py|rs|java|cpp|c|go|sh|sql|json|yaml|yml|xml|toml)$/.test(ext))) {
      return <TextReader key={title + file.revision} text={text} markdown={kind === "md"} extension={ext} />;
    }
    if (!delimitedRows) return <pre>{text}</pre>;
    if (textPreviewKind === "delimited") {
      return (
        <div className="h-full overflow-auto bg-surface p-4 md:p-6">
          {delimitedRows.length === 0 ? (
            <p className="text-ui text-muted-foreground">{t("view.noRowsToPreview")}</p>
          ) : (
            <table className="min-w-full border-collapse text-left text-ui">
              <thead className="sticky top-0 bg-surface-muted">
                <tr>{delimitedRows[0].map((cell, i) => <th key={i} scope="col" className="border border-border px-3 py-2 align-top whitespace-pre text-foreground">{cell}</th>)}</tr>
              </thead>
              <tbody>
                {delimitedRows.slice(1).map((row, rowIndex) => (
                  <tr key={rowIndex}>
                    {row.map((cell, cellIndex) => {
                      return (
                        <td
                          key={cellIndex}
                          className="border border-border px-3 py-2 align-top text-foreground"
                        >
                          {cell}
                        </td>
                      );
                    })}
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      );
    }

    if (textPreviewKind === "html") {
      if (import.meta.env.PROD || isDesktopEnvironment()) return <pre>{text}</pre>;
      try {
        const safe = staticHtml(text);
        return (
          <div className="h-full bg-surface-muted p-4">
            <iframe
              ref={frameRef}
              srcDoc={safe}
              title={title}
              sandbox="" referrerPolicy="no-referrer"
              className="h-full w-full rounded-12 border border-border bg-white shadow-1"
            />
          </div>
        );
      } catch {
        return (
          <div className="flex h-full items-center justify-center bg-surface p-6">
            <div className="max-w-md text-center">
              <h3 className="text-section text-foreground">{t("view.htmlPreviewFailedTitle")}</h3>
              <p className="mt-2 text-ui text-muted-foreground">
                {t("view.htmlPreviewFailedDescription")}
              </p>
            </div>
          </div>
        );
      }
    }
  }

  if (docx) {
    return (
      <Suspense
        fallback={
          <div className="flex h-full items-center justify-center bg-surface p-6">
            {projected}
            <p className="text-ui text-subtle-foreground">{t("view.loadingDocument")}</p>
          </div>
        }
      >
        <DocxPreviewPane text={text} title={title} />
      </Suspense>
    );
  }

  if (spreadsheet) {
    return (
      <Suspense
        fallback={
          <div className="flex h-full items-center justify-center bg-surface p-6">
            {projected}
            <p className="text-ui text-subtle-foreground">{t("view.loadingSpreadsheet")}</p>
          </div>
        }
      >
        <SpreadsheetPreviewPane text={text} size={null} title={title} />
      </Suspense>
    );
  }

  return (
    fallback ?? (
      <div className="flex h-full items-center justify-center bg-surface p-6">
        <div className="max-w-md text-center">
          <h3 className="text-section text-foreground">{t("view.unsupportedTitle")}</h3>
          <p className="mt-2 text-ui text-muted-foreground">{t("view.unsupportedDescription")}</p>
        </div>
      </div>
    )
  );
}
