import { type ReactNode, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { Folder, Laptop, Plus, X } from "@flowy/design-system";
type WorkingFolder = {kind:"project";path:string} |
  {kind:"device";deviceId:string;deviceName:string;path:string;platform?:string|null};
type WorkingFolderInput = {kind:"project";path:string} | {kind:"device";deviceId:string;path:string};

import { Button } from "@flowy/design-system";
import { IconButton } from "@flowy/design-system";
import { Skeleton } from "@flowy/design-system";
type ChatApiError = {payload?: unknown};
const deviceFolderName = (path:string) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

function sameFolder(a: WorkingFolder, b: WorkingFolder): boolean {
  if (a.kind === "project" || b.kind === "project") {
    return a.kind === b.kind && a.path === b.path;
  }
  return a.deviceId === b.deviceId && a.path === b.path;
}

/** `folder` as the settings API takes it. */
export function folderInput(folder: WorkingFolder): WorkingFolderInput {
  return folder.kind === "project"
    ? { kind: "project", path: folder.path }
    : { kind: "device", deviceId: folder.deviceId, path: folder.path };
}

/** Whether a 409 says the settings changed since they were read, not that the chat is archived. */
export function isSettingsConflict(failure: ChatApiError): boolean {
  const payload = failure.payload as { code?: unknown } | null | undefined;
  return payload?.code === "conflict";
}

/**
 * A Concierge chat's working folders, with a button that adds one from the
 * folder picker (docs/domains/chats.md#working-folder). `onChange` gets an
 * update to make to the list as it is then: a new project is added once it is
 * made, by when the list may have changed. The caller saves it.
 */
export function WorkingFoldersField({
  folders,
  loading,
  disabled,
  canEdit,
  onChange,
  picker,
  status,
}: {
  folders: WorkingFolder[];
  loading: boolean;
  disabled: boolean;
  canEdit: boolean;
  picker?: (open: boolean, add: (row: WorkingFolder) => void) => ReactNode;
  onChange?: (update: (current: WorkingFolder[]) => WorkingFolder[]) => void;
  /** Shown beside the heading, such as that a change was saved. */
  status?: ReactNode;
}) {
  const { t } = useTranslation("chat");
  const headingId = useId();
  const [pickerOpen, setPickerOpen] = useState(false);
  const projectLabel = (path: string) => path;
  const pathOf = (row: WorkingFolder) =>
    row.kind === "project"
      ? row.path
      : t("chatSettings.pathOnDevice", { path: row.path, device: row.deviceName });
  // A cell names a folder as briefly as a project: its last segment and device.
  const labelOf = (row: WorkingFolder) =>
    row.kind === "project"
      ? projectLabel(row.path)
      : t("chatSettings.onDevice", {
          folder: deviceFolderName(row.path),
          device: row.deviceName,
        });

  const add = (row: WorkingFolder) => {
    onChange?.((current) =>
      current.some((other) => sameFolder(other, row)) ? current : [...current, row],
    );
    setPickerOpen(false);
  };

  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-3">
        <h3 id={headingId} className="text-ui font-medium text-foreground">
          {t("chatSettings.folders")}
        </h3>
        {status}
      </div>
      {loading ? (
        <Skeleton className="h-[var(--control-h-md)] w-full" />
      ) : folders.length === 0 ? (
        <p className="text-ui text-subtle-foreground">{onChange || folders.length ? t("chatSettings.noFolders") : t("concierge.taskList.follow.unavailable")}</p>
      ) : (
        // A long name ends in an ellipsis, and its title holds the whole path.
        <ul className="grid grid-cols-1 gap-2" data-working-folders>
          {folders.map((row) => {
            const label = labelOf(row);
            return (
              <li
                key={row.kind === "project" ? `p:${row.path}` : `d:${row.deviceId}:${row.path}`}
                className="flex min-w-0 items-center gap-2 rounded-8 border border-border py-1 pr-1 pl-3"
              >
                {row.kind === "device" ? (
                  <Laptop className="size-4 shrink-0 text-subtle-foreground" aria-hidden />
                ) : (
                  <Folder className="size-4 shrink-0 text-subtle-foreground" aria-hidden />
                )}
                <span className="min-w-0 flex-1 truncate text-ui" title={pathOf(row)}>
                  {label}
                </span>
                {canEdit ? (
                  <IconButton
                    size="sm"
                    label={t("chatSettings.remove", { folder: label })}
                    icon={<X aria-hidden />}
                    disabled={disabled || !onChange}
                    onClick={() =>
                      onChange?.((current) => current.filter((other) => !sameFolder(other, row)))
                    }
                  />
                ) : null}
              </li>
            );
          })}
        </ul>
      )}
      <div className="relative">
        {canEdit ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={disabled || !picker || !onChange}
            onClick={() => setPickerOpen((value) => !value)}
          >
            <Plus aria-hidden />
            {t("chatSettings.addFolder")}
          </Button>
        ) : null}
        {picker?.(pickerOpen, add)}
      </div>
    </section>
  );
}
