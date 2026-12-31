import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { ContextMenuActions } from "../ContextMenu";
import { useCopyFeedback } from "../../../chat/use-copy-feedback";

export function useContextMenuActions({
  rootLabel,
  logicalRootPath = "",
  getPathKind,
  onStartChatFromFolder,
}: {
  rootLabel: string;
  logicalRootPath?: string;
  getPathKind: ContextMenuActions["getPathKind"];
  onStartChatFromFolder?: (path: string) => void;
}): ContextMenuActions {
  const { t } = useTranslation("files");
  const { copy } = useCopyFeedback();
  const creating = false, deleting = false, renaming = false, moving = false;

  return useMemo(
    () => ({
      creating,
      renaming,
      moving,
      deleting,
      logicalRootPath,
      rootLabel,
      canStartChatFromFolder: Boolean(onStartChatFromFolder),
      onCopyPath: (text) => void copy(text),
      getPathKind,
      onStartChatHere: (path) => onStartChatFromFolder?.(path),
      labelSelectedItems: (count) => t("contextMenu.selectedItems", { count }),
      labelNewFile: t("contextMenu.newFile"),
      labelNewFolder: t("contextMenu.newFolder"),
      labelCopyPath: t("contextMenu.copyPath"),
      labelCopyPaths: t("contextMenu.copyPaths"),
      labelDownload: t("contextMenu.download"),
      labelUploadFiles: t("contextMenu.uploadFiles"),
      labelUploadFolder: t("contextMenu.uploadFolder"),
      labelStartChatHere: t("contextMenu.startChatHere"),
      labelRename: t("contextMenu.rename"),
      labelMoveTo: t("contextMenu.moveTo"),
      labelDelete: t("contextMenu.delete"),
      labelMoreActions: (name) => t("contextMenu.moreActions", { name }),
      labelActionsFor: (name) => t("contextMenu.actionsFor", { name }),
      labelCloseActions: t("contextMenu.closeActions"),
    }),
    [
      creating,
      deleting,
      logicalRootPath,
      moving,
      onStartChatFromFolder,
      renaming,
      rootLabel,
      copy,
      getPathKind,
      t,
    ],
  );
}
