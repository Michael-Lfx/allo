import { GitFork } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import type { InstalledAppCard } from "../lib/apps-offline";
import { LISTING_HANDLE_PATTERN } from "../lib/apps-offline";
import { RomeInputDialog } from "../../components/rome-input-dialog";
import { useDashboardIdentity } from "../lib/apps-offline";

export function appRemixDraft(
  app: InstalledAppCard,
  target: { name: string; appId: string },
  t: TFunction<"apps">,
): string {
  const version = app.source.mode === "appstore" ? app.source.version : app.version;
  return t("installed.remixDialog.prompt", { app: app.id, version, name: target.name });
}

interface AppRemixDialogProps {
  app: InstalledAppCard | null;
  onClose: () => void;
}

export function AppRemixDialog({ app, onClose }: AppRemixDialogProps) {
  const { t } = useTranslation("apps");
  const { data: identity } = useDashboardIdentity();
  const guardianHandle =
    identity?.kind === "guardian" && LISTING_HANDLE_PATTERN.test(identity.userId)
      ? identity.userId
      : null;
  const sourceSlug = app?.id.split("/").at(-1);


  const close = () => {
    onClose();
  };

  return (
    <RomeInputDialog
      open={app !== null}
      onCancel={close}
      title={t("installed.remixDialog.title", { name: app?.displayName ?? "" })}
      description={t("installed.remixDialog.description", {
        name: app?.displayName ?? "",
        version: app?.version ?? "",
      })}
      inputLabel={t("installed.remixDialog.nameLabel")}
      inputPlaceholder={sourceSlug ? `@username/${sourceSlug}` : undefined}
      initialValue={sourceSlug && guardianHandle ? `@${guardianHandle}/${sourceSlug}` : ""}
      confirmLabel={t("installed.remixDialog.confirm")}
      cancelLabel={t("installed.remixDialog.cancel")}
      error={t("disabled")}
      icon={<GitFork className="h-4 w-4" aria-hidden />}
    />
  );
}
