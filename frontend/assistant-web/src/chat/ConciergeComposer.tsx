import { useTranslation } from "react-i18next";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { ArrowUp, Button, cn, Paperclip } from "@flowy/design-system";
import { useComposedInput } from "../hooks/use-composed-input";
import { useFittedPlaceholder } from "./composer/use-fitted-placeholder";
import { useCoarsePointer } from "../hooks/use-coarse-pointer";
import { clampTextareaHeight, handleFieldKeyDown, TEXTAREA_MAX_HEIGHT } from "./composer-field";

type Props = {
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
      onChange={input.onChange}
      onInput={(event) => clampTextareaHeight(event.currentTarget, textareaMaxHeight)}
      onCompositionStart={input.onCompositionStart}
      onCompositionEnd={input.onCompositionEnd}
      onKeyDown={(event) =>
        handleFieldKeyDown(event, {
          enterSends: !coarsePointer,
          composing: input.composing.current,
          send: () => {
            if (!blocked) send();
          },
        })
      }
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
        task ? "focus:ring-0" : "placeholder:truncate",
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
        task ? "@container/composer p-4" : "p-2",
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
      {task ? (
        <div className="grid grid-cols-[minmax(0,1fr)_auto] gap-2 [grid-template-areas:'input_input'_'tools_send'] @max-[28rem]/composer:[grid-template-areas:'input_send'_'tools_tools']">
          <div className="[grid-area:input] @max-[28rem]/composer:self-center">
            <div className="relative">{field}</div>
          </div>
          <div
            data-chat-composer-toolbar
            className="flex min-w-0 flex-wrap items-center gap-2 [grid-area:tools] [mask-image:var(--scroll-fade-mask)] [-webkit-mask-image:var(--scroll-fade-mask)] [scrollbar-width:none] [&::-webkit-scrollbar]:hidden @max-[28rem]/composer:-m-1 @max-[28rem]/composer:flex-nowrap @max-[28rem]/composer:overflow-x-auto @max-[28rem]/composer:overscroll-x-contain @max-[28rem]/composer:p-1"
          >
            {attach}
          </div>
          <div className="flex items-center gap-2 self-end [grid-area:send]">{submit}</div>
        </div>
      ) : (
        <div className="flex items-end gap-2 [@media(hover:none)]:gap-1">
          {attach}
          <div
            className="relative flex min-w-0 flex-1 items-center [--row-h:var(--control-h-sm)] [@media(hover:none)]:[--row-h:max(var(--control-h-sm),var(--rome-size-44,2.75rem))]"
            style={{ minHeight: "var(--row-h)" }}
          >
            {field}
          </div>
          {submit}
        </div>
      )}
    </form>
  );
}
