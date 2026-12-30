import { Button } from "@flowy/design-system";
import { useTranslation } from "react-i18next";

export function ProviderOutageNotice({retry}:{retry:()=>void}) {
  const {t}=useTranslation();
  return <div role="alert" data-provider-outage className="mx-auto flex max-w-5xl flex-wrap items-center justify-center gap-2 px-3 py-2 @lg/chat:px-6 text-sm text-muted-foreground">{t("messagesUnavailable")} <Button variant="outline" onClick={retry}>{t("retryRead")}</Button></div>;
}
