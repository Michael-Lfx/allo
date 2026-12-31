import { ChatEdgeBlur } from "./ChatEdgeBlur";
import { useTranslation } from "react-i18next";
import { RomeLogo } from "../components/logo";

export const FLOATING_SURFACE = "border border-border/60 bg-surface/95 shadow-1 backdrop-blur-md supports-[backdrop-filter]:bg-surface/80";

// PA exposes the product identity here. Only authoritative events may signal activity.
export function ConciergeHeaderStatus() {
  const { t } = useTranslation();
  return (
    <div data-concierge-header className="pointer-events-none absolute inset-x-0 top-0 z-10 grid justify-items-center px-2 pt-[calc(var(--rome-safe-area-top)+0.5rem)] md:px-3 md:pt-[var(--control-header-pt)]">
      <ChatEdgeBlur edge="top" />
      <div data-concierge-header-badge className="flex size-11 items-center justify-center rounded-full border border-border/60 bg-surface shadow-1">
        <RomeLogo cutoutFace aria-hidden className="size-7" />
      </div>
      <div className={`relative -mt-1 flex h-5 max-w-full items-center rounded-full px-2 ${FLOATING_SURFACE}`}>
        <span className="max-w-[8em] truncate text-aux font-medium text-muted-foreground">{t("appName")}</span>
      </div>
    </div>
  );
}
