import { useTranslation } from "react-i18next";
export function SettledCard() {
  const {t}=useTranslation();
  return <p role="status">{t("waitSubmitted")}</p>;
}
