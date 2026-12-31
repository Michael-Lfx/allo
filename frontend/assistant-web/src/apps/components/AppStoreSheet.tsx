import { AppInstallConfirm } from "./AppInstallConfirm";
import { AppStoreRemixConfirm } from "./AppStoreRemixConfirm";
import type {AppRemixStoreIntent} from "../lib/apps-offline";
import { useTranslation } from "react-i18next";
import { X } from "@flowy/design-system";
import { Sheet, SheetDescription, SheetTitle } from "@flowy/design-system";
import { Dialog, DialogBody, DialogTitle, DialogDescription } from "@flowy/design-system";
import { IconButton } from "@flowy/design-system";
import { Button } from "@flowy/design-system";

export interface AppStoreSheetProps {
  open: boolean;
  onClose: () => void;
  restoreFocus: () => void;
}

/** No remote frame or postMessage channel. Only the app's own routes may request confirmation. */
export function AppStoreSheet({ open, onClose, restoreFocus }: AppStoreSheetProps) {
  const { t } = useTranslation("apps");

  return (
    <>
      <Sheet onCloseAutoFocus={restoreFocus} open={open} onClose={onClose} ariaLabel={t("header.appStore")}>
        <div className="flex items-center justify-between border-b border-border px-4 py-3">
          <div>
            <SheetTitle className="text-title text-foreground">{t("header.appStore")}</SheetTitle>
            <SheetDescription className="sr-only">{t("disabled")}</SheetDescription>
          </div>
          <IconButton
            size="sm"
            label={t("install.cancel")}
            onClick={onClose}
            icon={<X aria-hidden />}
          />
        </div>

        <div className="min-h-0 flex-1 overflow-auto p-4">
          <p role="status">{t("unavailable")}</p>
          <div className="mt-4 flex flex-wrap gap-2">
            <Button disabled>{t("listing.installButton")}</Button>
            <Button disabled>{t("installed.remix")}</Button>
          </div>
        </div>
      </Sheet>
    </>
  );
}

interface InstallRequest {
  listingId: string;
  version: string | null;
}

// The route owns the request. Closing the dialog clears it by returning to the catalog.
export function StoreInstallDialog({pending,setPending,onInstalled:handleInstalled}:{
  pending: InstallRequest | null;
  setPending: (value:null) => void;
  onInstalled: (name:string) => void;
}) {
  const { t } = useTranslation("apps");
  return (
      <Dialog
        open={pending !== null}
        onClose={() => setPending(null)}
        ariaLabel={t("install.title")}
        size="sm"
      >
        <DialogTitle className="sr-only">{t("install.title")}</DialogTitle>
        <DialogDescription className="sr-only">{t("install.title")}</DialogDescription>
        <DialogBody>
          {pending ? (
            <AppInstallConfirm
              listingId={pending.listingId}
              requestedVersion={pending.version}
              onInstalled={handleInstalled}
              onCancel={() => setPending(null)}
            />
          ) : null}
        </DialogBody>
      </Dialog>
  );
}

export function StoreRemixDialog({remix,setRemix}:{
  remix: AppRemixStoreIntent | null;
  setRemix: (value:null) => void;
}) {
  const { t } = useTranslation("apps");
  return (
      <Dialog
        open={remix !== null}
        onClose={() => setRemix(null)}
        ariaLabel={t("remixStore.title")}
        size="sm"
      >
        <DialogDescription className="sr-only">{t("remixStore.description")}</DialogDescription>
        <DialogBody>
          {remix ? (
            <AppStoreRemixConfirm
              inDialog
              intent={remix}
              onCancel={() => setRemix(null)}
              onConfirm={()=>{throw Error("UNAVAILABLE")}}
            />
          ) : null}
        </DialogBody>
      </Dialog>
  );
}
