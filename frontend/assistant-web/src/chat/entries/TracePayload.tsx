import { useTranslation } from "react-i18next";
import { Zoom } from "@flowy/design-system";
import { formatTracePrimitive, normalizeTracePayload } from "./trace-format";

export function isStructuredTraceValue(
  value: unknown,
): value is Record<string, unknown> | unknown[] {
  return Array.isArray(value) || (!!value && typeof value === "object");
}

// Allow only image/* MIME strings on the `data:` URL branch. A malicious
// server could otherwise hand us e.g. `text/html;...` and convince the
// browser to interpret the base64 payload as something other than an image.
function safeImageMime(raw: string | undefined, fallback = "image/png"): string {
  if (typeof raw !== "string") return fallback;
  return /^image\/(?:png|jpeg|gif|webp|avif)$/i.test(raw) ? raw : fallback;
}

export function toTraceImage(
  value: unknown,
): { src: string; rest: Record<string, unknown> } | null {
  if (!value || typeof value !== "object") return null;
  const v = value as Record<string, unknown>;
  if (v.type !== "image") return null;

  if (typeof v.data === "string" && v.data.length > 0) {
    const mime = safeImageMime(typeof v.mimeType === "string" ? v.mimeType : undefined);
    const { type: _type, data: _data, mimeType: _mimeType, ...rest } = v;
    return { src: `data:${mime};base64,${v.data}`, rest };
  }

  const source = v.source;
  if (source && typeof source === "object") {
    const s = source as Record<string, unknown>;
    if (s.type === "base64" && typeof s.data === "string") {
      const mime = safeImageMime(typeof s.media_type === "string" ? s.media_type : undefined);
      const { type: _type, source: _source, ...rest } = v;
      return { src: `data:${mime};base64,${s.data}`, rest };
    }

  }

  return null;
}

export function TraceImageView({ src }: { src: string }) {
  const {t}=useTranslation("files");
  if (!/^data:image\/(?:png|jpeg|gif|webp|avif);base64,[A-Za-z0-9+/]+={0,2}$/i.test(src)) return null;
  return (
    <Zoom a11yNameButtonUnzoom={t("browser.close")}>
      <img
        src={src}
        alt={t("browser.traceImage")}
        className="max-h-64 max-w-full rounded-4 border border-border object-contain"
      />
    </Zoom>
  );
}

export function TracePayloadView({ value, depth = 0 }: { value: unknown; depth?: number }) {
  const { t } = useTranslation("chat");
  const normalized = normalizeTracePayload(value);

  const image = toTraceImage(normalized);
  if (image) {
    const hasRest = Object.keys(image.rest).length > 0;
    return (
      <div className="space-y-1 relative">
        <TraceImageView src={image.src} />
        {hasRest && <TracePayloadView value={image.rest} depth={depth} />}
      </div>
    );
  }

  if (Array.isArray(normalized)) {
    if (normalized.length === 0) {
      return <span className="italic opacity-70">{t("blocks.emptyList")}</span>;
    }

    return (
      <div className={`space-y-1 font-mono ${depth > 0 ? "pl-3" : ""}`}>
        {normalized.map((item, index) => {
          const normalizedItem = normalizeTracePayload(item);
          const structured = isStructuredTraceValue(normalizedItem);

          return (
            <div key={index} className="rounded-4 border border-black/10 bg-surface/60 px-2 py-1">
              {structured ? (
                <>
                  <div className="opacity-70">[{index}]</div>
                  <div className="mt-1">
                    <TracePayloadView value={normalizedItem} depth={depth + 1} />
                  </div>
                </>
              ) : (
                <div className="flex flex-wrap gap-x-2 gap-y-1">
                  <span className="opacity-70">[{index}]:</span>
                  <span className="min-w-0 flex-1 whitespace-pre-wrap break-words">
                    {formatTracePrimitive(normalizedItem)}
                  </span>
                </div>
              )}
            </div>
          );
        })}
      </div>
    );
  }

  if (normalized && typeof normalized === "object") {
    const entries = Object.entries(normalized as Record<string, unknown>);
    if (entries.length === 0) {
      return <span className="italic opacity-70">{t("blocks.emptyObject")}</span>;
    }

    return (
      <div className={`space-y-1 font-mono ${depth > 0 ? "pl-3" : ""}`}>
        {entries.map(([key, entryValue]) => {
          const normalizedEntryValue = normalizeTracePayload(entryValue);
          const structured = isStructuredTraceValue(normalizedEntryValue);

          return (
            <div key={key} className="rounded-4 border border-black/10 bg-surface/60 px-2 py-1">
              {structured ? (
                <>
                  <div className="break-all">{key}:</div>
                  <div className="mt-1">
                    <TracePayloadView value={normalizedEntryValue} depth={depth + 1} />
                  </div>
                </>
              ) : (
                <div className="flex flex-wrap gap-x-2 gap-y-1">
                  <span className="break-all">{key}:</span>
                  <span className="min-w-0 flex-1 whitespace-pre-wrap break-words">
                    {formatTracePrimitive(normalizedEntryValue)}
                  </span>
                </div>
              )}
            </div>
          );
        })}
      </div>
    );
  }

  return (
    <div className="font-mono whitespace-pre-wrap break-words">
      {formatTracePrimitive(normalized)}
    </div>
  );
}

export function formatTraceNumber(value: number | undefined): string {
  return new Intl.NumberFormat("en-US").format(value ?? 0);
}

export function formatUsd(value: number | undefined): string | null {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return null;
  }
  if (value === 0) {
    return "$0.00";
  }
  if (Math.abs(value) >= 1) {
    return `$${value.toFixed(2)}`;
  }
  if (Math.abs(value) >= 0.01) {
    return `$${value.toFixed(4)}`;
  }
  return `$${value.toFixed(6)}`;
}
