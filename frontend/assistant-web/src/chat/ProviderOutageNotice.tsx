import { Button } from "@flowy/design-system";
import { useTranslation } from "react-i18next";

export function ProviderOutageNotice({retry}:{retry:()=>void}) {
  const {t}=useTranslation();
  return <div role="alert" data-provider-outage className="mx-auto flex max-w-5xl items-center justify-center gap-2 px-3 py-2 text-sm text-muted-foreground">{t("messagesUnavailable")} <Button variant="outline" onClick={retry}>{t("retryRead")}</Button></div>;
}
