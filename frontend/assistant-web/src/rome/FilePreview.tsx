import { useTranslation } from "react-i18next";
import { Markdown } from "@flowy/design-system/markdown";
import { isDesktopEnvironment } from "@flowy/desktop-bridge";
import type { Reading } from "../assistant-api/files";
import { format, staticHtml, table } from "../reader/static";

export function FilePreview({file}:{file:Reading}) {
  const {t}=useTranslation();
  const {text,name,type}=file;
  const kind=format(name,type);
  try {
    switch(kind) {
      case "html":
        // The native host prohibits frames. Keep the original source inert there.
        if (isDesktopEnvironment()) return <pre>{text}</pre>;
        return <iframe title={name} sandbox="" referrerPolicy="no-referrer" srcDoc={staticHtml(text)}/>;
      case "csv": case "tsv":
        return <table><tbody>{table(text,kind==="csv"?",":"\t").map((row,i)=>
          <tr key={i}>{row.map((field,j)=><td key={j}>{field}</td>)}</tr>)}</tbody></table>;
      case "md": return <Markdown complete controls={false}>{text}</Markdown>;
      case "text": return <pre>{text}</pre>;
      case "image": return <p>{t("files.image")}</p>;
      default: return <p>{t("files.UNSUPPORTED")}</p>;
    }
  } catch { return <pre>{text}</pre>; }
}
