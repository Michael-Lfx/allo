import { createRoot } from "react-dom/client";
import { ChatMarkdown } from "../src/chat/ChatMarkdown";
import { FilePreview } from "../src/files/FilePreview";
import type { Reading } from "../src/assistant-api/files";

const text = "**Local** ![No load](https://example.invalid/no.png) [No link](https://example.invalid/a?x=1&b=2#c) https://example.invalid/b [bad](javascript:alert) [file](file:///tmp/x) [data](data:text/html,abc) <iframe src='https://example.invalid'></iframe>\n\n```js\nconst n = 3;\n```\n\n$$\na^2 + b^2\n$$\n\n```mermaid\ngraph LR\nA --> B\n```";
const file: Reading = { name: "sample.md", type: "text/markdown", text };
const host = document.body.appendChild(document.createElement("section"));
host.style.cssText = "position:fixed;inset:0;overflow:auto;z-index:9999";
createRoot(host).render(
  <>
    <div data-view="stream"><ChatMarkdown text={text} complete={false} /></div>
    <div data-view="complete"><ChatMarkdown text={text} complete /></div>
    <div data-view="reopened"><ChatMarkdown messageId="history" text={text} complete /></div>
    <div data-view="file"><FilePreview file={file} /></div>
  </>
);
