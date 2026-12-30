import type { KeyboardEvent } from "react";
import { isImeCompositionEvent, shouldSubmitOnEnter } from "@flowy/design-system";

/** The tallest the message field grows before it scrolls. */
export const TEXTAREA_MAX_HEIGHT = 240;

/** Fits the field to its text, up to `maxHeight`, past which it scrolls. */
export function clampTextareaHeight(el: HTMLTextAreaElement, maxHeight = TEXTAREA_MAX_HEIGHT) {
  const limit = Math.max(0, maxHeight);
  el.style.height = "auto";
  el.style.height = Math.min(el.scrollHeight, limit) + "px";
  el.style.overflowY = el.scrollHeight > limit ? "auto" : "hidden";
}

export function handleFieldKeyDown(
  event: KeyboardEvent<HTMLTextAreaElement>,
  {
    enterSends,
    composing = false,
    send,
  }: {
    enterSends: boolean;
    composing?: boolean;
    send: () => void;
  },
) {
  if (composing || isImeCompositionEvent(event)) return;
  if (shouldSubmitOnEnter(event, { enterSends })) {
    event.preventDefault();
    if (!event.repeat) send();
  }
}
