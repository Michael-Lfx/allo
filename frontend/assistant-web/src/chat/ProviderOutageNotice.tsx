import { Button } from "@flowy/design-system";
import { useTranslation } from "react-i18next";

export function ProviderOutageNotice({retry}:{retry:()=>void}) {
  const {t}=useTranslation();
  return <div role="alert">{t("messagesUnavailable")} <Button variant="outline" onClick={retry}>{t("retryRead")}</Button></div>;
}
