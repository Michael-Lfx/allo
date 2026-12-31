import { useState } from "react";
import { Button } from "@flowy/design-system";
import { useCopyFeedback } from "../chat/use-copy-feedback";
import { useTranslation } from "react-i18next";
import { Markdown } from "@flowy/design-system/markdown";
import { isDesktopEnvironment } from "@flowy/desktop-bridge";
import type { Reading } from "../assistant-api/files";
import { format, staticHtml, table } from "../reader/static";

export function FilePreview({file}:{file:Reading}) {
  const {t}=useTranslation();
  const {text,name,type}=file;
  const kind=format(name,type);
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  // v1 carries bounded text only. Never decode embedded archives or infer
  // document markup from an Office file name or a conflicting HTML MIME.
  const macro = /^(docm|xlsm|dotm|xltm|xlsb)$/.test(ext) || /macroenabled/i.test(type);
  const office = /^(docx|xlsx)$/.test(ext) || /officedocument\.(wordprocessingml|spreadsheetml)/i.test(type);
  if (macro || office) {
    const readable = !macro && !!text.trim() && !text.startsWith("PK\x03\x04") &&
      !/[\x00-\x08\x0b\x0c\x0e-\x1f]/.test(text);
    return (
      <div className="h-full overflow-auto bg-surface p-4 md:p-6">
        <p role="status" className="mb-4 text-ui text-muted-foreground">
          {t(readable ? "files:view.documentText" : "files:view.documentUnavailable")}
        </p>
        {readable && <pre data-document-text className="whitespace-pre-wrap wrap-anywhere">{text}</pre>}
      </div>
    );
  }
  if (kind === "md" || kind === "text" || (kind === "unsupported" && codeExtensions.has(ext))) {
    return <TextReader key={name + ":" + file.revision} text={text} markdown={kind === "md"} extension={ext} />;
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

const codeExtensions = new Set("js jsx ts tsx css py rs java cpp c go sh sql json yaml yml xml toml".split(" "));

function TextReader({ text, markdown, extension }: { text: string; markdown: boolean; extension: string }) {
  const { t } = useTranslation();
  const { copy, copiedText } = useCopyFeedback();
  const [source, setSource] = useState(false);
  const language = markdown ? "markdown" : codeExtensions.has(extension) ? extension : null;
  // A source file can itself contain closing fences. Fall back to escaped
  // plain text when highlighting would create an oversized document.
  let code: string | undefined;
  if (language && (!markdown || source) && text.length <= 131072) {
    let size = 3;
    for (const match of text.matchAll(/~{3,}/g)) size = Math.max(size, match[0].length + 1);
    if (size < 100) {
      const fence = "~".repeat(size);
      code = fence + language + "\n" + text + "\n" + fence;
    }
  }
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 justify-end gap-2 border-b border-border px-3 py-1">
        {markdown && <Button size="xs" variant="ghost" data-toggle-source aria-pressed={source}
          onClick={() => setSource(!source)}>{t(source ? "files.preview" : "files:pane.source")}</Button>}
        <Button size="xs" variant="ghost" data-copy-source onClick={() => void copy(text)}>
          {t(copiedText === text ? "message.copied" : "files:view.copy")}
        </Button>
      </div>
      <div className="min-h-0 flex-1 overflow-auto bg-surface p-4 md:p-6">
        {markdown && !source ? (
          <Markdown className="text-foreground" complete inert allowMermaid copyUrlLabel={t("chat:markdown.copyUrl")} controls={false}>
            {text}
          </Markdown>
        ) : code ? (
          <Markdown complete inert lineNumbers controls={false}>{code}</Markdown>
        ) : <pre>{text}</pre>}
      </div>
    </div>
  );
}
