import { Button } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { ChatNotice } from "./ChatNotice";

export function ProviderOutageNotice({ retry }: { retry: () => void }) {
  const { t } = useTranslation();
  return (
    <ChatNotice className="mx-auto flex max-w-5xl flex-wrap items-center justify-center gap-2 px-3 py-2 @lg/chat:px-6">
      {t("messagesUnavailable")}
      <Button variant="outline" onClick={retry}>{t("retryRead")}</Button>
    </ChatNotice>
  );
}
