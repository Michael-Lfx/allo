import { useTranslation } from "react-i18next";
import { Folder, Laptop, Plus } from "@flowy/design-system";
import type { WorkingFolderItem } from "../backend-stubs";
type WorkingFolder = WorkingFolderItem & {kind?: "device"; deviceName?:string};
import { ComposerChip } from "./composer/ComposerChip";
import { Button } from "@flowy/design-system";
interface DraftWorkingFoldersProps {
  folders: WorkingFolder[];
  onChange?: (folders: WorkingFolder[]) => void;
  /** While the first send starts the chat with these folders, they cannot change. */
  disabled?: boolean;
}

/**
 * A new topic chat's working folders, picked on its blank page before the
 * first message, which starts the chat with them
 * (docs/domains/chats.md#working-folder). Once the chat exists, the quick bar
 * changes them. With no project but the default one and no device,
 * the picker opens on Create project, so a first project starts here.
 */
export function DraftWorkingFolders({
  folders,
  onChange,
  disabled = false,
}: DraftWorkingFoldersProps) {
  const { t } = useTranslation("chat");
  const nameOf = (folder: WorkingFolder) => folder.label;

  return (
    <div
      role="group"
      aria-label={t("concierge.draftFolders")}
      data-draft-working-folders
      className="flex flex-wrap items-center gap-2"
    >
      {folders.map((folder, index) => {
        const name = nameOf(folder);
        return (
          <ComposerChip
            key={
              folder.folderId
            }
            // The device rides along as a tag, so the row has room for the whole name.
            className="max-w-full text-muted-foreground transition-colors hover:text-foreground"
            icon={<Folder className="size-3.5 shrink-0" aria-hidden />}
            title={name}
            removeLabel={t("chatSettings.remove", {
              folder:
                folder.kind === "device"
                  ? t("chatSettings.onDevice", { folder: name, device: folder.deviceName })
                  : name,
            })}
            removeOnHover
            onRemove={
              disabled || !onChange ? undefined : () => onChange(folders.filter((_, at) => at !== index))
            }
          >
            {folder.kind === "device" ? (
              // One flex line: the tag centers on the name, and a long name
              // truncates before the tag does.
              <span className="flex min-w-0 items-center gap-2">
                <span className="min-w-0 truncate">{name}</span>
                <span
                  data-device-tag
                  className="inline-flex shrink-0 items-center gap-1 rounded-4 bg-muted px-1 leading-4 text-subtle-foreground"
                >
                  <Laptop className="size-3" aria-hidden />
                  {folder.deviceName}
                </span>
              </span>
            ) : (
              name
            )}
          </ComposerChip>
        );
      })}
      <div className="relative">
        <Button
          type="button"
          variant="ghost"
          size="xs"
          // The chip's height and radius, and a dashed edge so it still reads
          // as a button when no folder sits beside it.
          className="rounded-8 border border-dashed border-border px-2 text-badge text-subtle-foreground hover:text-muted-foreground"
          disabled
        >
          <Plus aria-hidden />
          {t("concierge.addWorkingFolder")}
        </Button>
      </div>
    </div>
  );
}
