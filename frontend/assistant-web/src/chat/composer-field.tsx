import type { AgentCatalogGroup } from "./composer/AgentMentionMenu";
import { useState, useLayoutEffect, useRef, type RefObject, type ReactNode, type KeyboardEvent } from "react";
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
    menus = [],
    composing = false,
    send,
  }: {
    enterSends: boolean;
    menus?: Array<{handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>): boolean}>;
    composing?: boolean;
    send: () => void;
  },
) {
  if (composing || isImeCompositionEvent(event)) return;
  if (event.repeat && event.key === "Enter") return event.preventDefault();
  if (menus.some(menu => menu.handleKeyDown(event))) return;
  if (shouldSubmitOnEnter(event, { enterSends })) {
    event.preventDefault();
    if (!event.repeat) send();
  }
}

export interface ChatComposerHandle {
  focus(): void;
  insertText(text: string, options?: {focus?: boolean}): void;
  stopVoiceInput(): void;
}
export type Choice = { group: string; label: string; value: string };
export type ConciergeComposerProps = {
  mentions?: Choice[];
  attached: boolean;
  pick?: (source: "picker" | "paste") => void;
  text: string;
  edit: (s: string) => void;
  send: () => void;
  busy: boolean;
  disabled: boolean;
  /** True when the text capability itself is unavailable or unconfirmed. */
  fieldDisabled?: boolean;
  placeholder?: string;
  task?: boolean;
  children?: ReactNode;
};

export function useComposerHeight(
  textareaRef: RefObject<HTMLTextAreaElement | null>,
  inputText: string,
  task?: boolean,
) {
  const attachmentTrayRef = useRef<HTMLDivElement>(null);
  const [textareaMaxHeight, setTextareaMaxHeight] = useState(TEXTAREA_MAX_HEIGHT);

  useLayoutEffect(() => {
    const tray = attachmentTrayRef.current;
    if (!task || !tray) {
      setTextareaMaxHeight(TEXTAREA_MAX_HEIGHT);
      return;
    }
    // Rome's task composer shares its text area's height budget with the tray.
    const measure = () => {
      setTextareaMaxHeight(Math.max(0, TEXTAREA_MAX_HEIGHT - tray.getBoundingClientRect().height));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(tray);
    return () => observer.disconnect();
  }, [task]);

  useLayoutEffect(() => {
    if (textareaRef.current) clampTextareaHeight(textareaRef.current, textareaMaxHeight);
  }, [inputText, textareaMaxHeight]);

  useLayoutEffect(() => {
    const el = textareaRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    let lastWidth = Math.round(el.getBoundingClientRect().width);
    const observer = new ResizeObserver(() => {
      const nextWidth = Math.round(el.getBoundingClientRect().width);
      if (nextWidth === lastWidth) return;
      lastWidth = nextWidth;
      clampTextareaHeight(el, textareaMaxHeight);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [textareaMaxHeight]);

  return {attachmentTrayRef, textareaMaxHeight};
}

export function groupMentions(mentions?: Choice[]) {
  const result = new Map<string, AgentCatalogGroup>();
  for (const {group, label, value} of mentions ?? []) {
    let entry = result.get(group);
    if (!entry) {
      entry = {ownerId: group, label: group, description: "", iconUrl: null, agents: []};
      result.set(group, entry);
    }
    if (!entry.agents.some(agent => agent.name === value)) {
      entry.agents.push({name: value, localName: label, description: ""});
    }
  }
  return [...result.values()];
}
