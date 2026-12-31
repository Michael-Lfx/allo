import { useEffect, useRef } from "react";
import { useFileBrowserStoreApi } from "../store/context";
import { browserRequest } from "../store/vanilla";
import {
  getAbsentDeletedWatchPaths,
  shouldReloadSelectedWatchFile,
  type FileBrowserWatchEvent,
  type FileBrowserWatchPathExists,
} from "../../../lib/file-browser-watch";
import { FOLDER_TREE_DEPTH } from "../store/utils";

type FileWatchReadyEvent = {
  at: number;
  logicalRoot: string;
};

/**
 * SSE reconciler. Subscribes to `/events` with the currently expanded watch
 * paths and replays mutations into the tree + selected file. Self-originated
 * writes (writes we initiated ourselves via the file slice) are suppressed
 * for ≤3 events / 5 s so our own saves don't trigger a reload race.
 */
export function useFileBrowserWatch(opts: { watchEventsUrl: string }) {
  const store = useFileBrowserStoreApi();
  const { watchEventsUrl } = opts;
  const changeHandlerRef = useRef<(event: FileBrowserWatchEvent) => void>(() => {});
  const readyHandlerRef = useRef<(event: FileWatchReadyEvent) => void>(() => {});

  useEffect(() => {
    const { config } = store.getState();
    const { apiBasePath, logicalRootPath } = config;

    let pendingEvents: FileBrowserWatchEvent[] = [];
    let reloadTimer: number | null = null;
    let flushInProgress = false;
    let flushRequested = false;
    let reconcileGeneration = 0;
    let closed = false;

    const reloadCurrentSelection = async (): Promise<"loaded" | "missing" | "failed"> => {
      const state = store.getState();
      const currentSelectedPath = state.selection.selectedPath;
      if (!currentSelectedPath || state.file.hasUnsavedEdits()) return "loaded";
      return await state.file.loadFile(currentSelectedPath, {
        preserveDisplayedContent: true,
        preserveTreeSelection: true,
        syncUrl: false,
      });
    };

    const watchPathExistsAfterDelete: FileBrowserWatchPathExists = async (path, kind) => {
      const encodedPath = encodeURIComponent(path);
      const url =
        kind === "unlinkDir"
          ? `${apiBasePath}/tree?path=${encodedPath}&depth=${FOLDER_TREE_DEPTH}`
          : `${apiBasePath}/file?path=${encodedPath}`;
      try {
        const response = await browserRequest(url);
        if (response.status === 404) return false;
        if (response.status >= 500) return true;
        return response.ok;
      } catch {
        return true;
      }
    };

    const rebaseline = async () => {
      await store.getState().tree.loadRoot({ preserveExpandedChildren: true });
      if (closed) return;
      const state = store.getState();
      const currentSelectedPath = state.selection.selectedPath;
      if (currentSelectedPath && state.file.hasUnsavedEdits()) {
        const exists = await watchPathExistsAfterDelete(currentSelectedPath, "unlink");
        if (closed) return;
        if (!exists) {
          store.getState().watch.clearDeletedSelection(currentSelectedPath);
          return;
        }
      } else {
        const result = await reloadCurrentSelection();
        if (closed) return;
        if (currentSelectedPath && result === "missing") {
          store.getState().watch.clearDeletedSelection(currentSelectedPath);
          return;
        }
      }

      const currentSelectedFolderPath = store.getState().selection.selectedFolderPath;
      if (!currentSelectedFolderPath || currentSelectedFolderPath === logicalRootPath) return;
      try {
        const folderResponse = await browserRequest(
          `${apiBasePath}/tree?path=${encodeURIComponent(currentSelectedFolderPath)}&depth=${FOLDER_TREE_DEPTH}`,
        );
        if (!closed && folderResponse.status === 404) {
          store.getState().watch.clearDeletedSelection(currentSelectedFolderPath);
        }
      } catch {
        // Keep the current folder selection on transient rebaseline failures.
      }
    };

    const flushEvents = async () => {
      if (flushInProgress) {
        flushRequested = true;
        return;
      }
      flushInProgress = true;
      try {
        do {
          flushRequested = false;
          const runGeneration = reconcileGeneration;
          const events = pendingEvents;
          pendingEvents = [];
          if (events.length === 0) continue;

          const refreshedTree =
            (await store.getState().tree.loadRoot({ preserveExpandedChildren: true })) ?? [];
          if (closed) return;
          if (runGeneration !== reconcileGeneration) {
            pendingEvents = [...events, ...pendingEvents];
            flushRequested = true;
            continue;
          }

          const currentSelectedPath = store.getState().selection.selectedPath;
          const selectedFileChanged = shouldReloadSelectedWatchFile(
            events,
            currentSelectedPath,
            store.getState().file.isSelfOriginatedWatchEvent,
          );
          const deletedPaths = await getAbsentDeletedWatchPaths(
            events,
            watchPathExistsAfterDelete,
            { refreshedTree },
          );

          if (closed) return;
          if (runGeneration !== reconcileGeneration) {
            pendingEvents = [...events, ...pendingEvents];
            flushRequested = true;
            continue;
          }

          for (const deletedPath of deletedPaths) {
            store.getState().watch.clearDeletedSelection(deletedPath);
          }

          if (
            currentSelectedPath &&
            selectedFileChanged &&
            !store.getState().file.hasUnsavedEdits()
          ) {
            await reloadCurrentSelection();
          }
        } while (!closed && (flushRequested || pendingEvents.length > 0));
      } finally {
        flushInProgress = false;
      }
    };

    const scheduleReload = (event: FileBrowserWatchEvent) => {
      if (event.logicalRoot !== logicalRootPath) return;
      pendingEvents.push(event);
      reconcileGeneration += 1;
      if (flushInProgress) {
        flushRequested = true;
        return;
      }
      if (reloadTimer != null) window.clearTimeout(reloadTimer);
      reloadTimer = window.setTimeout(() => {
        reloadTimer = null;
        void flushEvents();
      }, 150);
    };

    const handleReady = (event: FileWatchReadyEvent) => {
      if (event.logicalRoot === logicalRootPath) void rebaseline();
    };

    changeHandlerRef.current = scheduleReload;
    readyHandlerRef.current = handleReady;

    return () => {
      closed = true;
      changeHandlerRef.current = () => {};
      readyHandlerRef.current = () => {};
      if (reloadTimer != null) window.clearTimeout(reloadTimer);
    };
  }, [store, watchEventsUrl]);
}
