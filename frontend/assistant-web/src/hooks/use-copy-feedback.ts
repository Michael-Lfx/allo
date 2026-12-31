import { useCallback, useEffect, useRef, useState } from "react";

export const COPIED_FEEDBACK_MS = 1500;

export function useCopyFeedback(): {
  copiedText: string | null;
  copy: (text: string) => Promise<boolean>;
  reset: () => void;
} {
  const [copiedText, setCopiedText] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);

  const clearTimer = useCallback(() => {
    if (timerRef.current === null) return;
    window.clearTimeout(timerRef.current);
    timerRef.current = null;
  }, []);

  useEffect(() => clearTimer, [clearTimer]);

  const reset = useCallback(() => {
    clearTimer();
    setCopiedText(null);
  }, [clearTimer]);

  const copy = useCallback(
    async (text: string) => {
      try {
        if (!navigator?.clipboard?.writeText) return false;
        await navigator.clipboard.writeText(text);
        setCopiedText(text);
        clearTimer();
        timerRef.current = window.setTimeout(() => {
          timerRef.current = null;
          setCopiedText(null);
        }, COPIED_FEEDBACK_MS);
        return true;
      } catch {
        return false;
      }
    },
    [clearTimer],
  );

  return { copiedText, copy, reset };
}
