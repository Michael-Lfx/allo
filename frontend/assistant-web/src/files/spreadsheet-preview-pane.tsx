import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { table } from "../reader/static";
import { Button } from "@flowy/design-system";

// PA only supplies projected text. Never unzip a workbook or evaluate formulas.
const MAX_SPREADSHEET_PREVIEW_BYTES = 5 * 1024 * 1024;
const MAX_SPREADSHEET_ROWS = 200;
const MAX_SPREADSHEET_COLUMNS = 50;

interface SpreadsheetSheetPreview {
  name: string;
  rows: string[][];
  totalRows: number;
  totalColumns: number;
}

export function readSpreadsheetPreview(text: string, name: string): SpreadsheetSheetPreview[] {
  if (!text.trim() || /[\x00-\x08\x0b\x0c\x0e-\x1f]/.test(text)) throw Error("Invalid text");
  const data = text.includes("\t") ? table(text, "\t") : text.split(/\r?\n/).map(line => [line]);
  const rows: string[][] = [];
  let totalColumns = 0;
  for (const row of data) {
    totalColumns = Math.max(totalColumns, row.length);
    if (rows.length < MAX_SPREADSHEET_ROWS) rows.push(row.slice(0, MAX_SPREADSHEET_COLUMNS));
  }
  return [{name, rows, totalRows:data.length, totalColumns}];
}

interface SpreadsheetPreviewPaneProps {
  text: string;
  /** Text length in bytes when known. */
  size: number | null;
  title: string;
}

export function SpreadsheetPreviewPane({ text, size, title }: SpreadsheetPreviewPaneProps) {
  const { t } = useTranslation("files");
  const [tooLargeServed, setTooLargeServed] = useState(false);
  const tooLarge = (size ?? 0) > MAX_SPREADSHEET_PREVIEW_BYTES || tooLargeServed;
  const [sheets, setSheets] = useState<SpreadsheetSheetPreview[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);

  useEffect(() => {
    if (tooLarge) return;
    const abortController = new AbortController();
    setSheets(null);
    setFailed(false);
    setActiveIndex(0);
    void (async () => {
      try {
        if (new TextEncoder().encode(text).length > MAX_SPREADSHEET_PREVIEW_BYTES) {
          abortController.abort();
          setTooLargeServed(true);
          return;
        }
        const parsed = readSpreadsheetPreview(text, title);
        if (!abortController.signal.aborted) setSheets(parsed);
      } catch (error) {
        if (abortController.signal.aborted) return;
        setFailed(true);
      }
    })();
    return () => abortController.abort();
  }, [text, title, tooLarge]);

  if (tooLarge || failed) {
    return (
      <div className="flex h-full items-center justify-center bg-surface p-6">
        <div className="max-w-md text-center">
          <h3 className="text-section text-foreground">
            {t(tooLarge ? "view.spreadsheetTooLargeTitle" : "view.spreadsheetPreviewFailedTitle")}
          </h3>
          <p className="mt-2 text-ui text-muted-foreground">
            {t(
              tooLarge
                ? "view.spreadsheetTooLargeDescription"
                : "view.spreadsheetPreviewFailedDescription",
            )}
          </p>
        </div>
      </div>
    );
  }

  if (!sheets) {
    return (
      <div className="flex h-full items-center justify-center bg-surface p-6">
        <p className="text-ui text-subtle-foreground">{t("view.loadingSpreadsheet")}</p>
      </div>
    );
  }

  const sheet = sheets[activeIndex] ?? sheets[0];
  const columnsTruncated = !!sheet && sheet.totalColumns > MAX_SPREADSHEET_COLUMNS;
  const truncated = !!sheet && (sheet.totalRows > sheet.rows.length || columnsTruncated);

  return (
    <div className="flex h-full flex-col bg-surface" aria-label={title}>
      <p role="status" className="p-4 text-ui text-muted-foreground">{t("view.documentText")}</p>
      {sheets.length > 1 && (
        <div
          role="tablist"
          aria-label={t("view.spreadsheetSheets")}
          className="flex shrink-0 gap-1 overflow-x-auto border-b border-border px-4 py-2 md:px-6"
        >
          {sheets.map((entry, index) => (
            <Button
              key={`${index}:${entry.name}`}
              role="tab"
              aria-selected={index === activeIndex}
              size="sm"
              variant={index === activeIndex ? "secondary" : "ghost"}
              className="shrink-0"
              onClick={() => setActiveIndex(index)}
            >
              {entry.name}
            </Button>
          ))}
        </div>
      )}
      <div className="min-h-0 flex-1 overflow-auto p-4 md:p-6">
        {truncated && (
          <p className="mb-3 text-ui text-muted-foreground">
            {t(columnsTruncated ? "view.spreadsheetTruncated" : "view.spreadsheetTruncatedRows", {
              rows: sheet.rows.length,
              totalRows: sheet.totalRows,
              columns: Math.min(sheet.totalColumns, MAX_SPREADSHEET_COLUMNS),
              totalColumns: sheet.totalColumns,
            })}
          </p>
        )}
        {!sheet || sheet.rows.length === 0 ? (
          <p className="text-ui text-muted-foreground">{t("view.noRowsToPreview")}</p>
        ) : (
          <table className="min-w-full border-collapse text-left text-ui">
            <tbody>
              {sheet.rows.map((row, rowIndex) => (
                <tr key={rowIndex} className={rowIndex === 0 ? "bg-surface-muted" : undefined}>
                  {row.map((cell, cellIndex) => {
                    const Cell = rowIndex === 0 ? "th" : "td";
                    return (
                      <Cell
                        key={cellIndex}
                        className="border border-border px-3 py-2 align-top text-foreground"
                      >
                        {cell}
                      </Cell>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
