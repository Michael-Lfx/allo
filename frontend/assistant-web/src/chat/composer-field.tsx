import type { KeyboardEvent } from "react";
import { shouldSubmitOnEnter } from "@flowy/design-system";

/** The tallest the message field grows before it scrolls. */
export const TEXTAREA_MAX_HEIGHT = 240;

/** Fits the field to its text, up to `maxHeight`, past which it scrolls. */
export function clampTextareaHeight(el: HTMLTextAreaElement, maxHeight = TEXTAREA_MAX_HEIGHT) {
  el.style.height = "auto";
  el.style.height = Math.min(el.scrollHeight, maxHeight) + "px";
  el.style.overflowY = el.scrollHeight > maxHeight ? "auto" : "hidden";
}

export function handleFieldKeyDown(
  event: KeyboardEvent<HTMLTextAreaElement>,
  { enterSends, send }: { enterSends: boolean; send: () => void },
) {
  if (shouldSubmitOnEnter(event, { enterSends })) {
    event.preventDefault();
    if (!event.repeat) send();
  }
}
