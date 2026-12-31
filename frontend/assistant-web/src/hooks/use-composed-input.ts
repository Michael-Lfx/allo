import { type ChangeEvent, type CompositionEvent, useRef, useState } from "react";

// Keep intermediate IME text local to the keyed composer. Only committed
// text belongs in the per-target draft. The ref also guards native submit.
export function useComposedInput(value: string, onCommit: (next: string) => void) {
  const [draft, setDraft] = useState<string | null>(null);
  const composing = useRef(false);

  return {
    composing,
    value: draft ?? value,
    onCompositionStart: () => {
      composing.current = true;
    },
    onChange: (event: ChangeEvent<HTMLTextAreaElement>) => {
      const next = event.target.value;
      if (composing.current || (event.nativeEvent as InputEvent).isComposing) {
        composing.current = true;
        setDraft(next);
      } else if (next !== value) {
        onCommit(next);
      }
    },
    onCompositionEnd: (event: CompositionEvent<HTMLTextAreaElement>) => {
      composing.current = false;
      setDraft(null);
      if (event.currentTarget.value !== value) onCommit(event.currentTarget.value);
    },
  };
}
