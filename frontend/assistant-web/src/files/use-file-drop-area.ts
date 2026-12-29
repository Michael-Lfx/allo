import {useState,type DragEvent} from "react";
import type {FileStore} from "../assistant-api/files";

// The host supplies selection IDs. Web drag data is never a source of paths.
export function useFileDropArea(files:FileStore,target:string|null,enabled:boolean) {
  const [over,set]=useState(false);
  function activate() {files.dropTarget=enabled?target:undefined;}
  return {over:enabled&&over,handlers:{
    onFocus:activate,
    onDragOver(e:DragEvent) {
      e.preventDefault();
      activate();
      set(enabled && e.dataTransfer.types.includes("Files"));
    },
    onDragLeave(){set(false);},
    onDrop(e:DragEvent){e.preventDefault();activate();set(false);},
  }};
}
