import { useEffect, useRef, useState, type DragEvent } from "react";
import type { FileStore } from "../assistant-api/files";

function dataTransferHasFiles(dataTransfer: DataTransfer | null | undefined): boolean {
  if (!dataTransfer) return false;
  return Array.from(dataTransfer.types ?? []).includes("Files");
}

// The host supplies selection IDs. Web drag data is never a source of paths.
export function useFileDropArea(files: FileStore, target: string | null, enabled: boolean) {
  const [over, setOver] = useState(false);
  const depthRef = useRef(0);
  const activeRef = useRef(false);

  function setActive(next: boolean) {
    if (activeRef.current === next) return;
    activeRef.current = next;
    setOver(next);
  }

  function activate() {
    files.dropTarget = enabled ? target : undefined;
  }

  function refused(event: DragEvent<HTMLElement>) {
    if (enabled) return false;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "none";
    files.dropTarget = undefined;
    depthRef.current = 0;
    setActive(false);
    return true;
  }

  useEffect(() => {
    if (!enabled) {
      depthRef.current = 0;
      setActive(false);
      if (files.dropTarget === target) files.dropTarget = undefined;
    }
  }, [enabled, files, target]);

  return {
    over: enabled && over,
    handlers: {
      "data-upload-target": enabled ? target ?? "" : undefined,
      onFocus: activate,
      onDragEnter(event: DragEvent<HTMLElement>) {
        if (!dataTransferHasFiles(event.dataTransfer) || refused(event)) return;
        event.preventDefault();
        if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
        activate();
        depthRef.current += 1;
        setActive(true);
      },
      onDragOver(event: DragEvent<HTMLElement>) {
        if (!dataTransferHasFiles(event.dataTransfer) || refused(event)) return;
        event.preventDefault();
        if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
        activate();
        setActive(true);
      },
      onDragLeave(event: DragEvent<HTMLElement>) {
        if (!dataTransferHasFiles(event.dataTransfer)) return;
        depthRef.current = Math.max(0, depthRef.current - 1);
        if (depthRef.current === 0) setActive(false);
      },
      onDropCapture(event: DragEvent<HTMLElement>) {
        if (!dataTransferHasFiles(event.dataTransfer)) return;
        depthRef.current = 0;
        setActive(false);
      },
      onDrop(event: DragEvent<HTMLElement>) {
        if (!dataTransferHasFiles(event.dataTransfer)) return;
        event.preventDefault();
        depthRef.current = 0;
        setActive(false);
        if (refused(event)) return;
        activate();
      },
    },
  };
}
