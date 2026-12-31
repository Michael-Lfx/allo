import {StoreRemixDialog} from "./components/AppStoreSheet";
import { useTranslation } from "react-i18next";
import { useNavigate, useSearchParams } from "react-router-dom";
import { Button } from "@flowy/design-system";
import { parseRemixSearch } from "./lib/apps-offline";
import { PageShell } from "../shell/PageShell";

export default function AppRemixConfirmPage() {
  const { t } = useTranslation("apps");
  const navigate = useNavigate();
  const [search] = useSearchParams();
  const intent = parseRemixSearch(search);
  const cancel = () => navigate("/apps", { replace: true });
  return (
    <PageShell>
      <div className="max-w-xl rounded-12 border border-border bg-surface p-6">
        {intent ? (
          <StoreRemixDialog remix={intent} setRemix={cancel} />
        ) : (
          <div className="flex flex-col gap-4">
            <p role="alert" className="text-ui text-destructive">
              {t("remixStore.invalidLink")}
            </p>
            <Button variant="outline" onClick={cancel}>
              {t("install.cancel")}
            </Button>
          </div>
        )}
      </div>
    </PageShell>
  );
}
