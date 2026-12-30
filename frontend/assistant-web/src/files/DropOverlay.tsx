import { useTranslation } from "react-i18next";

export function DropOverlay() {
  const { t } = useTranslation();
  return (
    <div
      data-drop-overlay
      role="status"
      aria-live="polite"
      className="pointer-events-none absolute inset-0 z-20 flex items-center justify-center rounded-16 border-2 border-dashed border-info-border bg-surface/95 px-4 py-3 text-center shadow-10 backdrop-blur-md supports-[backdrop-filter]:bg-surface/85"
    >
      <span className="text-section text-info-fg">{t("files.drop")}</span>
    </div>
  );
}
