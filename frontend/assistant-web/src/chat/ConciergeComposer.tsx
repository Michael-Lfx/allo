import { useTranslation } from "react-i18next";
import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { ArrowUp, MicOff, Button, isImeCompositionEvent, cn, Paperclip } from "@flowy/design-system";
import { useComposedInput } from "../hooks/use-composed-input";
import { useFittedPlaceholder } from "./composer/use-fitted-placeholder";
import { useCoarsePointer } from "../hooks/use-coarse-pointer";
import { clampTextareaHeight, handleFieldKeyDown, TEXTAREA_MAX_HEIGHT } from "./composer-field";

import { useBackendStubs } from "../backend-stubs";

type Choice = { group: string; label: string; value: string };
type Props = {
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

export function ConciergeComposer({
  text,
  edit,
  send,
  busy,
  disabled,
  fieldDisabled = false,
  placeholder,
  attached,
  pick,
  task,
  mentions = [],
  children,
}: Props) {
  const { t } = useTranslation();
  const coarsePointer = useCoarsePointer();
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const textareaFocusedAtPressRef = useRef(false);
  const input = useComposedInput(text, next => {
    if (!busy && !fieldDisabled) edit(next);
  });
  const hint = placeholder ?? t("compose");
  const fitted = useFittedPlaceholder(textareaRef, hint, value => value);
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
  }, [input.value, textareaMaxHeight]);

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

  const empty = !text.trim() && !attached;
  const blocked = busy || disabled || fieldDisabled || empty;
  const stubs = useBackendStubs();
  const menuId = useId();
  const [caret, setCaret] = useState<number | null>(null);
  const [active, setActive] = useState(0);
  const [resultSet, setResultSet] = useState<{ trigger: string; items: Choice[] } | null>(null);
  const token = caret === null || busy || fieldDisabled || input.composing.current
    ? undefined : /(?:^|\s)([@/][^\s@/]*)$/.exec(input.value.slice(0, caret))?.[1];
  const trigger = token?.[0];
  useEffect(() => {
    setResultSet(null);
    if (!trigger) return;
    let current = true;
    const setRemote = (items: Choice[]) => setResultSet({ trigger, items });
    async function load() {
      if (trigger === "/") {
        const result = await stubs.listSlashSkills();
        if (current && result.ok) setRemote(result.data.map(skill => ({
          group: skill.group, label: skill.title, value: skill.command.replace(/^\//, ""),
        })));
      } else {
        const result = await stubs.listAssistants();
        if (current && result.ok) setRemote(result.data.map(agent => ({
          group: t("chat:picker.assistant"), label: agent.name, value: agent.name,
        })));
      }
    }
    void load().catch(() => { if (current) setResultSet(null); });
    return () => { current = false; };
  }, [trigger, stubs, t]);
  const remote = resultSet && resultSet.trigger === trigger ? resultSet.items : null;
  const query = token?.slice(1).toLowerCase() ?? "";
  const choices = token ? [...(trigger === "@" ? mentions : []), ...(remote ?? [])]
    .filter(item => (item.label + " " + item.value).toLowerCase().includes(query)).slice(0, 30) : [];
  const index = active < choices.length ? active : 0;
  function choose(choice: Choice) {
    if (!token || caret === null || input.composing.current) return;
    const prefix = text.slice(0, caret - token.length) + trigger + choice.value + " ";
    edit(prefix + text.slice(caret));
    setCaret(null);
    textareaRef.current?.focus();
    requestAnimationFrame(() => {
      const field = textareaRef.current;
      if (field?.value === prefix + text.slice(caret)) field.setSelectionRange(prefix.length, prefix.length);
    });
  }
  function trackCursor(el: HTMLTextAreaElement) {
    setCaret(el.selectionStart === el.selectionEnd ? el.selectionStart : null);
    setActive(0);
  }
  const attach = pick && (
    <Button
      data-attach
      type="button"
      variant="ghost"
      size="icon-sm"
      disabled={busy || fieldDisabled}
      aria-label={t("files.attach")}
      title={t("files.attach")}
      className="touch-target"
      onMouseDown={(event) => event.preventDefault()}
      onClick={() => {
        if (!busy && !fieldDisabled) pick("picker");
      }}
    >
      <Paperclip aria-hidden />
    </Button>
  );
  const field = (
    <textarea
      ref={textareaRef}
      value={input.value}
      onChange={event => { input.onChange(event); trackCursor(event.currentTarget); }}
      onClick={event => trackCursor(event.currentTarget)}
      onKeyUp={event => {
        if (["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) trackCursor(event.currentTarget);
      }}
      onBlur={() => setCaret(null)}
      aria-controls={token ? menuId : undefined}
      aria-activedescendant={choices.length ? menuId + "-" + index : undefined}
      aria-autocomplete="list"
      onInput={(event) => clampTextareaHeight(event.currentTarget, textareaMaxHeight)}
      onCompositionStart={input.onCompositionStart}
      onCompositionEnd={input.onCompositionEnd}
      onKeyDown={(event) => {
        if (input.composing.current || isImeCompositionEvent(event)) return;
        if (token && event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          setCaret(null);
          return;
        }
        if (choices.length && !event.shiftKey && !event.ctrlKey && !event.metaKey && !event.altKey) {
          if (event.key === "Enter") {
            event.preventDefault();
            if (!event.repeat) choose(choices[index]!);
            return;
          }
          if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            const next = (index + (event.key === "ArrowUp" ? -1 : 1) + choices.length) % choices.length;
            setActive(next);
            document.getElementById(menuId + "-" + next)?.scrollIntoView({ block: "nearest" });
            return;
          }
        }
        handleFieldKeyDown(event, {
          enterSends: !coarsePointer,
          composing: input.composing.current,
          send: () => {
            if (!blocked) send();
          },
        });
      }}
      onPaste={(event) => {
        if (pick && !busy && !fieldDisabled && event.clipboardData.types.includes("Files")) {
          event.preventDefault();
          pick("paste");
        }
      }}
      placeholder={fitted ?? hint}
      title={fitted !== hint ? hint : undefined}
      aria-label={t("compose")}
      aria-busy={busy || undefined}
      rows={1}
      className={cn(
        "block w-full resize-none border-0 bg-transparent text-composer text-foreground placeholder:text-subtle-foreground focus:outline-none disabled:cursor-not-allowed disabled:opacity-60",
        "focus:ring-0 placeholder:truncate",
      )}
      style={{ minHeight: "1lh", maxHeight: textareaMaxHeight }}
      disabled={fieldDisabled}
      readOnly={busy}
    />
  );
  const submit = !empty && (
    <Button
      type="submit"
      size="icon-sm"
      onPointerDown={() => {
        textareaFocusedAtPressRef.current = document.activeElement === textareaRef.current;
      }}
      onMouseDown={(event) => event.preventDefault()}
      onClick={() => {
        const textarea = textareaRef.current;
        if (textareaFocusedAtPressRef.current && textarea && document.activeElement !== textarea) {
          textarea.focus({ preventScroll: true });
        }
        textareaFocusedAtPressRef.current = false;
      }}
      disabled={blocked}
      title={t("send")}
      aria-label={t("send")}
      className="touch-target"
    >
      <ArrowUp aria-hidden />
    </Button>
  );

  return (
    <form
      data-chat-composer-box
      data-composer-disabled={fieldDisabled ? "true" : undefined}
      data-composer-busy={busy ? "true" : undefined}
      className={cn(
        "composer relative z-10 rounded-16 border border-border bg-surface/95 shadow-10 backdrop-blur-md supports-[backdrop-filter]:bg-surface/80",
        "p-2",
        fieldDisabled && "bg-muted/70 text-muted-foreground",
      )}
      onSubmit={(event) => {
        event.preventDefault();
        if (!input.composing.current && !blocked) send();
      }}
    >
      <div
        ref={attachmentTrayRef}
        data-attachment-tray={task || undefined}
        className={task ? "flow-root" : "flow-root empty:hidden"}
      >
        {children}
      </div>
      {token && (
        <div id={menuId} role="listbox" aria-label={t("chat:picker.title")}
          className="absolute inset-x-0 bottom-full mb-2 max-h-56 overflow-y-auto rounded-16 border border-border bg-surface p-1 text-ui shadow-10"
          onMouseDown={event => event.preventDefault()}>
          {choices.map((choice, i) => (
            <button type="button" role="option" tabIndex={-1} aria-selected={i === index}
              key={i} id={menuId + "-" + i} onClick={() => choose(choice)}
              className="flex w-full items-center gap-2 rounded-12 px-3 py-2 text-left hover:bg-muted aria-selected:bg-muted">
              <span className="truncate">{choice.label}</span>
              <span className="ml-auto text-aux text-muted-foreground">{choice.group}</span>
            </button>
          ))}
          {!remote && <div data-skill-unavailable={trigger === "/" || undefined} className="p-2 text-muted-foreground">
            {t(trigger === "/" ? "chat:picker.noSkills" : "chat:picker.noAssistants")}
          </div>}
          {remote && !choices.length && <div className="p-2">{t("chat:picker.empty")}</div>}
        </div>
      )}
      <div data-chat-composer-toolbar className="flex items-end gap-2 [@media(hover:none)]:gap-1">
          {attach}
          <div
            className="relative flex min-w-0 flex-1 items-center [--row-h:var(--control-h-sm)] [@media(hover:none)]:[--row-h:max(var(--control-h-sm),var(--rome-size-44,2.75rem))]"
            style={{ minHeight: "var(--row-h)" }}
          >
            {field}
          </div>
          <Button type="button" data-voice-unavailable variant="ghost" size="icon-sm" disabled
            aria-label={t("chat:picker.voice")} title={t("chat:picker.voice")}>
            <MicOff aria-hidden />
          </Button>
          {submit}
      </div>
    </form>
  );
}
