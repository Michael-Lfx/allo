import {useTranslation} from "react-i18next";
export function DropOverlay() {
  const {t}=useTranslation();
  return <div className="drop-overlay" role="status">{t("files.drop")}</div>;
}
