import { isImeCompositionEvent } from "@flowy/design-system";
import { useCallback, useEffect, useRef, useState } from "react";
import type { ChangeEvent, KeyboardEvent } from "react";

export interface RenameInPlace {
  editingId: string | null;
  start: (id: string, currentName: string) => void;
  inputProps: {
    ref: (element: HTMLInputElement | null) => void;
    value: string;
    onChange: (event: ChangeEvent<HTMLInputElement>) => void;
    onBlur: () => void;
    onKeyDown: (event: KeyboardEvent<HTMLInputElement>) => void;
  };
  menuContentProps: {
    onCloseAutoFocus: (event: Event) => void;
  };
}

export function useRenameInPlace({
  onCommit,
}: {
  onCommit: (id: string, name: string) => void;
}): RenameInPlace {
  const [editing, setEditingState] = useState<{ id: string; original: string } | null>(null);
  const editingRef = useRef(editing);
  const setEditing = useCallback((next: { id: string; original: string } | null) => {
    editingRef.current = next;
    setEditingState(next);
  }, []);
  const [value, setValue] = useState("");
  const startingRef = useRef(false);
  const timerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
    },
    [],
  );

  const start = useCallback(
    (id: string, currentName: string) => {
      startingRef.current = true;
      setValue(currentName);
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        setEditing({ id, original: currentName });
      }, 0);
    },
    [setEditing],
  );

  const cancel = () => {
    setEditing(null);
    setValue("");
  };

  const commit = () => {
    const current = editingRef.current;
    if (!current) return;
    const name = value.trim();
    cancel();
    if (name.length === 0 || name === current.original) return;
    onCommit(current.id, name);
  };

  const ref = useCallback((element: HTMLInputElement | null) => {
    if (!element) return;
    element.focus();
    element.select();
  }, []);

  return {
    editingId: editing?.id ?? null,
    start,
    inputProps: {
      ref,
      value,
      onChange: (event) => setValue(event.target.value),
      onBlur: commit,
      onKeyDown: (event) => {
        if (isImeCompositionEvent(event)) return;
        if (event.key === "Enter") {
          event.preventDefault();
          commit();
        } else if (event.key === "Escape") {
          event.preventDefault();
          cancel();
        }
      },
    },
    menuContentProps: {
      onCloseAutoFocus: (event) => {
        if (!startingRef.current) return;
        startingRef.current = false;
        event.preventDefault();
      },
    },
  };
}
