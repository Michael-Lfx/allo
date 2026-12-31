import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

interface DocxPreviewPaneProps {
  text: string;
  title: string;
}

export const DOCX_PREVIEW_OPTIONS = {
  breakPages: true,
  className: "docx-preview",
  ignoreFonts: false,
  ignoreHeight: false,
  ignoreLastRenderedPageBreak: false,
  ignoreWidth: false,
  inWrapper: false,
  renderAltChunks: false,
  renderComments: true,
  renderEndnotes: true,
  renderFooters: true,
  renderFootnotes: true,
  renderHeaders: true,
  useBase64URL: true,
} as const;

const DOCX_PREVIEW_PAGE_SELECTOR = `section.${DOCX_PREVIEW_OPTIONS.className}`;
const DOCX_PREVIEW_PAGE_SHELL_CLASS = "docx-preview-page-shell";
const DOCX_PREVIEW_MAX_SCALE = 1.15;

const DOCX_PREVIEW_LAYOUT_CSS = `
.docx-preview-pane .docx-preview-pages {
  box-sizing: border-box;
  min-height: 100%;
  padding: 1rem;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 1rem;
  background: var(--color-surface);
}

.docx-preview-pane .docx-preview-page-shell {
  flex: 0 0 auto;
  max-width: 100%;
  overflow: hidden;
}

.docx-preview-pane .docx-preview-page-shell > .docx-preview {
  box-sizing: border-box;
  margin: 0 !important;
  background: white;
  color: #111;
  box-shadow: none;
  transform-origin: top left;
}

@media (max-width: 640px) {
  .docx-preview-pane .docx-preview-pages {
    padding: 0;
    gap: 0;
  }
}
`;

export function getDocxPreviewPageScale(
  pageWidth: number,
  availableWidth: number,
  maxScale: number = DOCX_PREVIEW_MAX_SCALE,
): number {
  if (pageWidth <= 0 || availableWidth <= 0 || maxScale <= 0) {
    return 1;
  }

  return Math.min(maxScale, availableWidth / pageWidth);
}

function getElementInnerWidth(element: HTMLElement): number {
  const styles = window.getComputedStyle(element);
  const paddingX = parseFloat(styles.paddingLeft) + parseFloat(styles.paddingRight);
  return Math.max(0, element.clientWidth - paddingX);
}

function wrapDocxPreviewPages(bodyElement: HTMLElement): HTMLElement[] {
  const pages = Array.from(bodyElement.querySelectorAll<HTMLElement>(DOCX_PREVIEW_PAGE_SELECTOR));

  for (const page of pages) {
    if (page.parentElement?.classList.contains(DOCX_PREVIEW_PAGE_SHELL_CLASS)) {
      continue;
    }

    const shell = document.createElement("div");
    shell.className = DOCX_PREVIEW_PAGE_SHELL_CLASS;
    page.parentNode?.insertBefore(shell, page);
    shell.appendChild(page);
  }

  return pages;
}

function resizeDocxPreviewPages(bodyElement: HTMLElement, targets?: HTMLElement[]): void {
  const availableWidth = getElementInnerWidth(bodyElement);
  const pages =
    targets ?? Array.from(bodyElement.querySelectorAll<HTMLElement>(DOCX_PREVIEW_PAGE_SELECTOR));

  // Read phase: collect all measurements before any writes to avoid layout thrashing.
  const measurements = pages.map((page) => ({
    page,
    shell: page.parentElement,
    width: page.offsetWidth,
    height: Math.max(page.offsetHeight, page.scrollHeight),
  }));

  // Write phase: apply transforms without interleaved reads.
  for (const { page, shell, width, height } of measurements) {
    if (!shell?.classList.contains(DOCX_PREVIEW_PAGE_SHELL_CLASS)) {
      continue;
    }
    const scale = getDocxPreviewPageScale(width, availableWidth);
    page.style.transform = `scale(${scale})`;
    shell.style.width = `${width * scale}px`;
    shell.style.height = `${height * scale}px`;
  }
}

// Only the PA text projection enters the page. No archives, styles or hyperlinks.
export function renderDocxPreviewDetached(text: string) {
  const bodyElement = document.createElement("div");
  const styleElement = document.createElement("div");
  const page = document.createElement("section");
  page.className = DOCX_PREVIEW_OPTIONS.className;
  const content = document.createElement("pre");
  content.dataset.documentText = "";
  content.className = "whitespace-pre-wrap wrap-anywhere p-4";
  content.textContent = text;
  page.append(content);
  bodyElement.append(page);
  return { bodyElement, styleElement };
}

export function DocxPreviewPane({ text, title }: DocxPreviewPaneProps) {
  const { t } = useTranslation("files");
  const bodyRef = useRef<HTMLDivElement>(null);
  const styleRef = useRef<HTMLDivElement>(null);
  const renderTokenRef = useRef(0);
  const [status, setStatus] = useState<"loading" | "ready" | "error">("loading");

  useEffect(() => {
    const bodyElement = bodyRef.current;
    const styleElement = styleRef.current;
    if (!bodyElement || !styleElement) {
      return;
    }

    const abortController = new AbortController();
    let resizeObserver: ResizeObserver | null = null;
    let rafId = 0;
    const dirtyPages = new Set<HTMLElement>();
    let containerDirty = false;
    const renderToken = renderTokenRef.current + 1;
    let active = true;
    renderTokenRef.current = renderToken;

    const isCurrentRender = () => active && renderTokenRef.current === renderToken;

    bodyElement.replaceChildren();
    styleElement.replaceChildren();
    setStatus("loading");

    const disconnectResizeObserver = () => {
      resizeObserver?.disconnect();
      resizeObserver = null;
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      dirtyPages.clear();
      containerDirty = false;
    };

    const renderDocument = async () => {
      try {
        const rendered = renderDocxPreviewDetached(text);

        if (!isCurrentRender()) {
          return;
        }

        bodyElement.replaceChildren(...Array.from(rendered.bodyElement.childNodes));
        styleElement.replaceChildren(...Array.from(rendered.styleElement.childNodes));
        const pages = wrapDocxPreviewPages(bodyElement);
        resizeDocxPreviewPages(bodyElement, pages);

        if (typeof ResizeObserver !== "undefined") {
          const flush = () => {
            rafId = 0;
            if (!isCurrentRender()) {
              return;
            }
            const targets = containerDirty
              ? Array.from(bodyElement.querySelectorAll<HTMLElement>(DOCX_PREVIEW_PAGE_SELECTOR))
              : Array.from(dirtyPages);
            dirtyPages.clear();
            containerDirty = false;
            resizeDocxPreviewPages(bodyElement, targets);
          };

          resizeObserver = new ResizeObserver((entries) => {
            for (const entry of entries) {
              if (entry.target === bodyElement) {
                containerDirty = true;
              } else {
                dirtyPages.add(entry.target as HTMLElement);
              }
            }
            if (!rafId) {
              rafId = requestAnimationFrame(flush);
            }
          });
          resizeObserver.observe(bodyElement);
          for (const page of pages) {
            resizeObserver.observe(page);
          }
        }

        setStatus("ready");
      } catch (error) {
        if (abortController.signal.aborted || !isCurrentRender()) {
          return;
        }

        bodyElement.replaceChildren();
        styleElement.replaceChildren();
        setStatus("error");
      }
    };

    void renderDocument();

    return () => {
      active = false;
      abortController.abort();
      disconnectResizeObserver();
      bodyElement.replaceChildren();
      styleElement.replaceChildren();
    };
  }, [text]);

  return (
    <div className="docx-preview-pane relative h-full overflow-auto bg-surface" aria-label={title}>
      <p role="status" className="p-4 text-ui text-muted-foreground">{t("view.documentText")}</p>
      <style>{DOCX_PREVIEW_LAYOUT_CSS}</style>
      <div ref={styleRef} aria-hidden="true" />
      <div ref={bodyRef} className="docx-preview-pages" />
      {status !== "ready" && (
        <div className="absolute inset-0 flex items-center justify-center bg-surface/80 p-6">
          <div className="max-w-md text-center">
            {status === "loading" ? (
              <p className="text-ui text-subtle-foreground">{t("view.loadingDocument")}</p>
            ) : (
              <>
                <h3 className="text-section text-foreground">
                  {t("view.documentPreviewFailedTitle")}
                </h3>
                <p className="mt-2 text-ui text-muted-foreground">
                  {t("view.documentPreviewFailedDescription")}
                </p>
              </>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
