import {StoreInstallDialog} from "./components/AppStoreSheet";
import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams, useSearchParams } from "react-router-dom";
import { toast } from "@flowy/design-system";
import { PageShell } from "../shell/PageShell";

export default function AppInstallConfirmPage() {
  const { t } = useTranslation("apps");
  const navigate = useNavigate();
  const params = useParams<{ handle: string; slug?: string }>();
  const [searchParams] = useSearchParams();
  const requestedVersion = searchParams.get("v");

  const rawHandle = params.handle ?? "";
  const rawSlug = params.slug;
  const listingId = rawSlug !== undefined ? `${rawHandle}/${rawSlug}` : rawHandle;

  const handleInstalled = useCallback(
    (name: string) => {
      toast.success(t("installed.installSuccess", { name }));
      navigate("/apps");
    },
    [navigate, t],
  );

  const handleCancel = useCallback(() => {
    navigate("/apps");
  }, [navigate]);

  return (
    <PageShell>
      <div className="max-w-xl">
        <StoreInstallDialog
          pending={{listingId,version:requestedVersion}}
          onInstalled={handleInstalled}
          setPending={handleCancel}
        />
      </div>
    </PageShell>
  );
}
