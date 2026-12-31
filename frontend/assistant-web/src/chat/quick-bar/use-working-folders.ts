import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useBackendStubs } from "../../backend-stubs";

import { removeWorkingFolder, type WorkingFolder } from "../ChatSettingsFields";
type FolderEdit = (current: WorkingFolder[]) => WorkingFolder[];

export function useWorkingFolders({
  chatId,
  open,
}: {
  chatId: string;
  /** Whether the layer shows, which tells a failed save itself. */
  open: boolean;
}) {
  const { t } = useTranslation("chat");
  const backend = useBackendStubs();
  const [result, show] = useState<{source:typeof backend; chatId:string; workingFolders:WorkingFolder[]} | null>();
  const pending = useRef(false);
  const settings = result?.source === backend && result.chatId === chatId ? result : null;
  const [edits, setEdits] = useState<FolderEdit[]>([]);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const layerShows = useRef(open);

  useEffect(() => {
    layerShows.current = open;
    if (!open) return;
    setSaveError(null);
    setSaved(false);
    let cancelled = false;

    const refetch = async () => {
      const answer = await backend.listWorkingFolders().catch(() => null);
      if (cancelled) return;
      if (answer?.ok) show({source:backend, chatId, workingFolders:[...answer.data]});
      else show(null);
    };
    void refetch();
    return () => {
      cancelled = true;
      layerShows.current = false;
    };
  }, [open, backend, chatId]);

  const store = async (edit: FolderEdit) => {
    const before =
      settings?.workingFolders ?? [];
    const next = edit(before);
    const workingFolders = await removeWorkingFolder(backend, before, next, t("files:memory.folderUnavailable"));
    if (layerShows.current) {
      show(
        {source:backend, chatId, workingFolders},
      );
    }
  };
  const change = (edit: FolderEdit) => {
    if (!backend.isSupported("BG-023") || pending.current || !settings) return;
    pending.current = true;
    setSaved(false);
    setSaveError(null);
    setEdits((current) => [...current, edit]);
    void (async () => {
      try {
        await store(edit);
        setSaved(true);
        return true;
      } catch (failure) {
        const message = failure instanceof Error ? failure.message : String(failure);
        setSaved(false);
        // The layer, or the chat, may be gone by the time the server answers.
        if (layerShows.current) setSaveError(message);
        return false;
      } finally {
        setEdits((current) => current.filter((other) => other !== edit));
        pending.current = false;
      }
    })();
  };

  const isError = result === null;
  return {
    /** The list with the edits under way, or null until it is first read. */
    folders: settings ? edits.reduce((list, edit) => edit(list), settings.workingFolders) : null,
    canEdit: backend.isSupported("BG-023"),
    saving: edits.length > 0,
    saved,
    error: saveError ?? (isError && open ? t("chatSettings.loadFailed") : null),
    change,
  };
}
