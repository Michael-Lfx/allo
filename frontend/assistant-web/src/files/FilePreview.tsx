import { useTranslation } from "react-i18next";
import { Markdown } from "@flowy/design-system/markdown";
import { isDesktopEnvironment } from "@flowy/desktop-bridge";
import type { Reading } from "../assistant-api/files";
import { format, staticHtml, table } from "../reader/static";

export function FilePreview({file}:{file:Reading}) {
  const {t}=useTranslation();
  const {text,name,type}=file;
  const kind=format(name,type);
  if (kind === "md") {
    return (
      <div className="h-full overflow-auto bg-surface p-4 md:p-6">
        <Markdown className="text-foreground" complete inert allowMermaid copyUrlLabel={t("chat:markdown.copyUrl")} controls={false}>
          {text}
        </Markdown>
      </div>
    );
  }

  if (kind === "csv" || kind === "tsv") {
    let delimitedRows: string[][];
    try {
      delimitedRows = table(text, kind === "csv" ? "," : "\t");
    } catch {
      return <pre>{text}</pre>;
    }
    return (
      <div className="h-full overflow-auto bg-surface p-4 md:p-6">
        {delimitedRows.length === 0 ? (
          <p className="text-ui text-muted-foreground">{t("files:view.noRowsToPreview")}</p>
        ) : (
          <table className="min-w-full border-collapse text-left text-ui">
            <thead className="sticky top-0 bg-surface-muted">
              <tr>{delimitedRows[0].map((cell,i)=>
                <th key={i} scope="col" className="border border-border px-3 py-2 align-top whitespace-pre text-foreground">{cell}</th>
              )}</tr>
            </thead>
            <tbody>
              {delimitedRows.slice(1).map((row, rowIndex) => (
                <tr key={rowIndex}>
                  {row.map((cell, cellIndex) => (
                      <td
                        key={cellIndex}
                        className="border border-border px-3 py-2 align-top whitespace-pre text-foreground"
                      >
                        {cell}
                      </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    );
  }

  if (kind === "html") {
    // Rust already extracted inert text. Only the development preview uses a sandbox.
    if (import.meta.env.PROD || isDesktopEnvironment()) return <pre>{text}</pre>;
    return (
      <div className="h-full bg-surface-muted p-4">
        <iframe
          title={name}
          sandbox=""
          referrerPolicy="no-referrer"
          srcDoc={staticHtml(text)}
          className="h-full w-full rounded-12 border border-border bg-white shadow-1"
        />
      </div>
    );
  }

  if (kind === "text") return <pre>{text}</pre>;
  return (
    <div className="flex h-full items-center justify-center bg-surface p-6">
      <div className="max-w-md text-center">
        <h3 className="text-section text-foreground">
          {t(kind === "image" ? "files.image" : "files.UNSUPPORTED")}
        </h3>
      </div>
    </div>
  );
}
