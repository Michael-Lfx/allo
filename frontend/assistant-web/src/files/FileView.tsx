import { type ReactNode, useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { Dialog, DialogTitle, DialogDescription } from "@flowy/design-system";
import type { FileStore, Reading } from "../assistant-api/files";
import { useTranslation } from "react-i18next";
import { ArrowLeft, Copy, Download, History, Pencil } from "@flowy/design-system";
import { Button } from "@flowy/design-system";
import { IconButton } from "@flowy/design-system";
import type { FileAction } from "./file-actions";
import { FileDetail, FileDetailHeader } from "./file-detail";
import { FilePreview } from "./FilePreview";
import { quotedFileOf } from "./file-ask-rome";

/**
 * What a host adds to the open file's ⋯ menu, before History: a hook, called
 * with the file's logical path on every render of the header, so a host keeps
 * passing the same one. `element` renders beside the header, such as a
 * dialog the entries open; `onOpen` is told when the menu opens.
 */
export type HostFileActions = (path: string | null) => {
  actions: FileAction[];
  element?: ReactNode;
  onOpen?: () => void;
};

const noHostActions: HostFileActions = () => ({ actions: [] });

/** What the open file's header holds besides its name. */
export interface FileViewHeaderParts {
  /** Save, how it saved, and Done, while the file is edited; null otherwise. */
  controls: ReactNode;
  /** Its ⋯ menu: Edit where it can be edited, Copy path, Download, History. */
  actions: FileAction[];
}

/**
 * The parts of the open file's header. A text file with a preview, such as
 * Markdown, is edited after Edit and until Done; other editable text shows
 * only its editor, so it is always edited. `singleFile` is a host that
 * already offers the download and its own way out of editing, and the save
 * state then shows at any width.
 */
export function useFileViewHeaderParts(
  singleFile: boolean,
  hostActions: FileAction[] = [],
  selectedPath: string | null = null,
): FileViewHeaderParts {
  const { t } = useTranslation("files");
  // The v1 read projection has no edit, write, history, path or export operation.
  const editing = false;
  const saving = false;
  const showHistory = false;
  const autoSaveStatusLabel = null;
  const autoSaveState = null;
  const textPreviewKind = null;
  const controls = editing ? (
    <>
      {autoSaveStatusLabel ? (
        <span
          className={`text-aux ${singleFile ? "" : "hidden @min-[1024px]/fb:inline"} ${
            autoSaveState === "error" ? "text-destructive" : "text-subtle-foreground"
          }`}
        >
          {autoSaveStatusLabel}
        </span>
      ) : null}
      <Button
        type="button"
        size="sm"
        disabled
      >
        {saving ? t("status.saving") : t("status.save")}
      </Button>
      {textPreviewKind && !singleFile ? (
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled
        >
          {t("view.done")}
        </Button>
      ) : null}
    </>
  ) : null;

  const actions: FileAction[] = [];
  if (selectedPath && !singleFile) {
    actions.push({
      key: "edit",
      label: t("view.edit"),
      icon: <Pencil />,
      disabled: true,
    });
  }
  if (selectedPath && !singleFile) {
    // Copy path, then Download, as in an output's menu.
    actions.push(
      {
        key: "copy-path",
        label: t("contextMenu.copyPath"),
        icon: <Copy />,
        disabled: true,
      },
      {
        key: "download",
        label: t("contextMenu.download"),
        icon: <Download />,
        disabled: true,
      },
    );
  }
  actions.push(...hostActions);
  if (selectedPath && !singleFile) {
    actions.push({
      key: "history",
      label: showHistory ? t("view.hideHistory") : t("view.history"),
      icon: <History />,
      disabled: true,
    });
  }
  return { controls, actions };
}

/**
 * The open file's header. `onMobileBack` is absent where there is no file list
 * to go back to. `singleFile` is a host that already names the file and offers
 * its download, so the header keeps only what acts on the file.
 */
export function FileViewHeader({
  selectedFile,
  onMobileBack,
  singleFile = false,
  useHostActions = noHostActions,
}: {
  selectedFile: Reading | undefined;
  onMobileBack?: () => void;
  singleFile?: boolean;
  useHostActions?: HostFileActions;
}) {
  const { t } = useTranslation("files");
  const selectedPath = selectedFile?.name ?? null;
  const host = useHostActions(selectedPath);
  const { controls, actions } = useFileViewHeaderParts(singleFile, host.actions, selectedPath);
  const path = selectedPath ?? "";
  const lastSlash = path.lastIndexOf("/");
  const name = path.slice(lastSlash + 1) || path;
  const dirPath = lastSlash >= 0 ? path.slice(0, lastSlash) : "";
  const header = (
    <FileDetailHeader
      back={
        onMobileBack ? (
          <IconButton
            onClick={onMobileBack}
            label={t("header.backToFiles")}
            icon={<ArrowLeft aria-hidden />}
            className="text-muted-foreground hover:bg-surface-muted hover:text-foreground @min-[1024px]/fb:hidden"
          />
        ) : null
      }
      title={singleFile ? null : name}
      titleHint={path}
      subtitle={
        !singleFile && selectedFile ? (
          <span className="truncate">
            {[dirPath, selectedFile.type, selectedFile.revision && "v" + selectedFile.revision]
              .filter(Boolean)
              .join(" · ")}
          </span>
        ) : null
      }
      controls={controls}
      actions={actions}
      actionsLabel={t("contextMenu.actionsFor", { name })}
      onActionsOpen={host.onOpen}
    />
  );
  return host.element ? (
    <>
      {header}
      {host.element}
    </>
  ) : (
    header
  );
}

/** The header a host draws around the open file's own parts (`fileHeader`). */
export function FileViewHostHeader({
  render,
  singleFile,
}: {
  render: (parts: FileViewHeaderParts) => ReactNode;
  singleFile: boolean;
}) {
  return render(useFileViewHeaderParts(singleFile));
}

export function FileViewBody({selectedFile, loadingFile, logicalPath}: {
  selectedFile?: Reading;
  loadingFile?: boolean;
  logicalPath?: string;
}) {
  const { t } = useTranslation("files");
  const selectedPath = logicalPath;
  const quoted = quotedFileOf(selectedPath);

  if (loadingFile) {
    return (
      <div className="flex h-full items-center justify-center bg-surface">
        <p className="text-ui text-subtle-foreground">{t("view.loadingFile")}</p>
      </div>
    );
  }

  if (!selectedFile) {
    return (
      <div className="flex h-full items-center justify-center bg-surface p-6">
        <div className="max-w-md text-center">
          <h3 className="text-section text-foreground">{t("view.unsupportedTitle")}</h3>
          <p className="mt-2 text-ui text-muted-foreground">{t("view.unsupportedDescription")}</p>
        </div>
      </div>
    );
  }

  const preview = (
    <FilePreview
      file={selectedFile}
      quoted={quoted}
    />
  );

  return preview;
}

export function FileView({files}:{files:FileStore}) {
  const {t}=useTranslation();
  const {reading,readError,loading}=useSyncExternalStore(files.subscribe,()=>files.view,()=>files.view);
  const open=Boolean(reading || readError || loading);
  // A shared dialog has no Radix trigger. Keep the exact version's button through loading.
  const trigger=useRef<HTMLElement|null>(null);
  useLayoutEffect(()=>{
    if (open) {
      trigger.current=document.activeElement instanceof HTMLElement?document.activeElement:null;
    } else {
      if (trigger.current?.isConnected) trigger.current.focus({preventScroll:true});
      trigger.current=null;
    }
  },[open]);
  if (!open) return null;
  const title=reading?.name??t("files.preview");
  const close=()=>files.dismiss();
  return <Dialog open onClose={close} ariaLabel={title} className="file-view">
    <FileDetail header={
      <FileDetailHeader
        title={<DialogTitle className="truncate text-ui font-normal">{title}</DialogTitle>}
        titleHint={title}
        subtitle={<DialogDescription className="truncate text-aux">{reading?.revision ? "v"+reading.revision : t("files.preview")}</DialogDescription>}
        controls={<Button variant="ghost" size="sm" onClick={close}>{t("files.close")}</Button>}
      />
    }>
      {loading && <p className="p-4 text-ui text-muted-foreground" role="status">{t("files.loading")}</p>}
      {readError && <p className="p-4 text-ui text-destructive-fg" role="alert">{t("files."+readError)}</p>}
      {reading && <div className="file-body"><FileViewBody selectedFile={reading}/></div>}
    </FileDetail>
  </Dialog>;
}
