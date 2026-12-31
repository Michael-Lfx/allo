import { useTranslation } from "react-i18next";

export function DropOverlay() {
  const { t } = useTranslation();
  return (
    <div
      data-drop-overlay
      role="status"
      aria-live="polite"
      className="pointer-events-none absolute inset-0 z-30 flex items-center justify-center rounded-16 border-2 border-dashed border-info bg-info-bg/85 px-4 py-3 text-center text-ui text-info-fg"
    >
      {t("files.drop")}
    </div>
  );
}
