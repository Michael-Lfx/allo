import {
  forwardRef,
  useCallback,
  useMemo,
  useImperativeHandle,
  useRef,
  useState,
} from "react";
import { ArrowUp, Paperclip } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { Button } from "@flowy/design-system";
import { cn } from "@flowy/design-system";
import { ReplyBar } from "./reply/ReplyBar";
import { useSlashSkill } from "./composer/use-slash-skill";
import { SkillCommandChip, type SkillSelection } from "./composer/SkillCommandChip";
import { SlashSkillMenu } from "./composer/SlashSkillMenu";
import { useSlotTap } from "./composer/use-slot-tap";
import { useVoiceConversation } from "./composer/use-voice-conversation";
import { type DictationStop, useVoiceInput } from "./composer/use-voice-input";
import { VoiceInputButton, VoiceInputNotice, VoiceInputWaveform } from "./composer/VoiceInputControl";
import { useCoarsePointer } from "../hooks/use-coarse-pointer";
import { useComposedInput } from "../hooks/use-composed-input";
import { useFittedPlaceholder } from "./composer/use-fitted-placeholder";
import { VoiceInputSpokenText } from "./composer/VoiceInputSpokenText";
import {
  type ChatComposerHandle,
  type ConciergeComposerProps,
  clampTextareaHeight,
  groupMentions,
  handleFieldKeyDown,
  useComposerHeight,
} from "./composer-field";
import { AgentMentionMenu } from "./composer/AgentMentionMenu";
import { findMentionToken, useTokenPicker } from "./composer/use-token-picker";

export const ConciergeComposer = forwardRef<ChatComposerHandle, ConciergeComposerProps>(
  function ConciergeComposer(
    { text, edit, send, busy, disabled, fieldDisabled = false, placeholder,
      attached, pick, task, mentions, children },
    ref,
  ) {
    const { t } = useTranslation("chat");
    const { t: common } = useTranslation();
    const coarsePointer = useCoarsePointer();
    const uploadInFlight = busy || fieldDisabled;
    const uploadInFlightRef = useRef(uploadInFlight);
    uploadInFlightRef.current = uploadInFlight;
    const setInputText = useCallback((next: string) => {
      if (!uploadInFlightRef.current) edit(next);
    }, [edit]);
    const input = useComposedInput(text, setInputText);
    const inputText = input.value;
    const [draftSkill, setDraftSkill] = useState<SkillSelection | null>(null);
    const textareaRef = useRef<HTMLTextAreaElement>(null);
    const hint = placeholder ?? common("compose");
    const fitted = useFittedPlaceholder(textareaRef, hint, value => value);
    const textareaFocusedAtPressRef = useRef(false);
    const skillPicker = useSlashSkill({
      inputText,
      setInputText,
      setDraftSkill,
      textareaRef,
      uploadInFlightRef,
    });
    const mentionPicker = useTokenPicker({ findToken: findMentionToken, acceptOnTab: true });
    const groups = useMemo(() => groupMentions(mentions), [mentions]);
    const [notice, setNotice] = useState<DictationStop | null>(null);
    const voice = useVoiceInput({
      textareaRef,
      value: inputText,
      setValue: setInputText,
      notice,
      setNotice,
      keepDraft: setInputText,
    });
    const conversation = useVoiceConversation({ chatId: null });
    const voiceActiveRef = useRef(false);
    voiceActiveRef.current = voice.active;
    const {attachmentTrayRef, textareaMaxHeight} = useComposerHeight(textareaRef, inputText, task);
    const empty = !text.trim() && !attached;
    const blocked = busy || disabled || fieldDisabled || empty;
    useImperativeHandle(
      ref,
      () => ({
        focus: () => textareaRef.current?.focus(),
        insertText: (text, options) => {
          // The field is the dictation's while it listens.
          if (uploadInFlightRef.current || voiceActiveRef.current) return;
          setInputText(text);
          requestAnimationFrame(() => {
            const el = textareaRef.current;
            if (!el) return;
            if (options?.focus !== false) el.focus();
            el.setSelectionRange(text.length, text.length);
          });
        },
        stopVoiceInput: voice.stop,
      }),
      [voice.stop, setInputText],
    );

    const tapSlot = useSlotTap();
    const sendLabel = t("composer.sendTitle");
    const boxClassName = cn(
      "composer rounded-16 border border-border bg-surface/95 shadow-10 backdrop-blur-md supports-[backdrop-filter]:bg-surface/80",
      "p-2",
      fieldDisabled && "bg-muted/70 text-muted-foreground",
    );
    const textOnly = !pick;
    const runSend = () => {
      if (!input.composing.current && !blocked && !voice.active) send();
    };

    return (
      <>
        {conversation.stopped ? (
          <p role="status" className="mb-2 text-center text-ui text-muted-foreground">
            {t(`voiceConversation.stopped.${conversation.stopped}`)}
          </p>
        ) : null}
        <form
          data-chat-composer-box
          className={cn("relative z-10", boxClassName)}
          data-composer-disabled={fieldDisabled ? "true" : undefined}
          data-composer-busy={busy ? "true" : undefined}
          onSubmit={(event) => {
            event.preventDefault();
            tapSlot("send", runSend);
          }}
        >
          <ReplyBar />
          <VoiceInputNotice notice={voice.notice} asking={voice.asking} />
          {draftSkill && (
            <div className="mb-2 flex min-w-0">
              <SkillCommandChip
                skill={draftSkill}
                onRemove={uploadInFlight ? undefined : () => setDraftSkill(null)}
              />
            </div>
          )}
          <div className="flow-root empty:hidden" ref={attachmentTrayRef} data-attachment-tray={task || undefined}>
            {children}
          </div>
          {/* While voice input is on, the field takes the whole first row and the
              controls wrap below it, beside the waveform. The field keeps its
              place in the tree, so focus and the words heard so far stay. */}
          <div
            data-chat-composer-toolbar
            className={cn(
              // A phone's controls each fill a 44px touch box, so their
              // gaps shrink to leave the text more of the row.
              "flex items-end gap-2 [@media(hover:none)]:gap-1",
              voice.active && "flex-wrap",
            )}
          >
            {textOnly ? null : (
              <Button
                type="button"
                data-attach
                variant="ghost"
                size="icon-sm"
                disabled={uploadInFlight}
                aria-label={t("concierge.addFiles")}
                title={t("concierge.addFiles")}
                className="touch-target"
                // Keep focus in the textarea: on a phone, losing it brings the quick
                // bar back under the finger, and the tap would end on it.
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => pick?.("picker")}
              >
                <Paperclip aria-hidden />
              </Button>
            )}
            {/* At least as tall as the buttons beside it, with one line of text
                centered, so the text sits on their center line until it wraps.
                `--row-h` follows the buttons: `icon-sm`, raised to the touch
                floor where `touch-target` applies it. On its own row while
                voice input is on, the text starts where the paperclip below
                draws: it is centered in a `--row-h` wide button and its strokes
                begin about 5px left of that center. */}
            <div
              className={cn(
                "relative flex min-w-0 flex-1 items-center [--row-h:var(--control-h-sm)] [@media(hover:none)]:[--row-h:max(var(--control-h-sm),var(--rome-size-44,2.75rem))]",
                voice.active && "order-first basis-full pl-[calc(var(--row-h)/2-0.3125rem)]",
              )}
              style={{ minHeight: "var(--row-h)" }}
            >
              <AgentMentionMenu
                ref={mentionPicker.menuRef}
                open={mentionPicker.open && !uploadInFlight}
                onOpenChange={mentionPicker.onOpenChange}
                query={mentionPicker.query}
                localGroups={groups.length ? groups : undefined}
                anchor={<span className="absolute inset-x-0 top-0" />}
                onSelect={({agentName}) => {
                  const el = textareaRef.current;
                  const token = mentionPicker.token;
                  if (!el || !token || uploadInFlight || input.composing.current) return;
                  const prefix = inputText.slice(0, token.start) + "@" + agentName + " ";
                  setInputText(prefix + inputText.slice(el.selectionEnd));
                  mentionPicker.close();
                  requestAnimationFrame(() => {
                    el.focus();
                    el.setSelectionRange(prefix.length, prefix.length);
                  });
                }}
              />
              <SlashSkillMenu
                ref={skillPicker.menuRef}
                open={skillPicker.open && !uploadInFlight}
                onOpenChange={(next) => {
                  if (uploadInFlightRef.current) return;
                  skillPicker.onOpenChange(next);
                }}
                query={skillPicker.query}
                onSelect={skillPicker.accept}
                anchor={
                  <textarea
                    ref={textareaRef}
                    value={inputText}
                    onChange={(event) => {
                      if (uploadInFlightRef.current) return;
                      voice.noticeEdited();
                      input.onChange(event);
                      if (!input.composing.current) {
                        skillPicker.update(event.target.value, event.target.selectionEnd);
                        mentionPicker.update(event.target.value, event.target.selectionEnd);
                      }
                    }}
                    onSelect={(event) => {
                      if (input.composing.current || uploadInFlight) return;
                      const el = event.currentTarget;
                      skillPicker.update(el.value, el.selectionEnd);
                      mentionPicker.update(el.value, el.selectionEnd);
                    }}
                    onInput={(event) => clampTextareaHeight(event.currentTarget, textareaMaxHeight)}
                    onCompositionStart={input.onCompositionStart}
                    onCompositionEnd={input.onCompositionEnd}
                    onKeyDown={(event) =>
                      handleFieldKeyDown(event, {
                        menus: [skillPicker, mentionPicker],
                        composing: input.composing.current,
                        enterSends: !coarsePointer,
                        send: () => void runSend(),
                      })
                    }
                    onPaste={(event) => {
                      if (pick && !uploadInFlight && event.clipboardData.types.includes("Files")) {
                        event.preventDefault();
                        pick("paste");
                      }
                    }}
                    placeholder={fitted ?? hint}
                    title={fitted !== hint ? hint : undefined}
                    aria-label={common("compose")}
                    aria-busy={busy || undefined}
                    rows={1}
                    className="block w-full resize-none border-0 bg-transparent text-composer text-foreground placeholder:truncate placeholder:text-subtle-foreground focus:outline-none"
                    style={{
                      minHeight: "1lh",
                      maxHeight: `${textareaMaxHeight}px`,
                    }}
                    disabled={fieldDisabled}
                    readOnly={busy || voice.active}
                  />
                }
              />
              <VoiceInputSpokenText textareaRef={textareaRef} preview={voice.preview} />
            </div>
            {voice.state === "listening" ? (
              <VoiceInputWaveform level={voice.level} className="flex-1 self-center" />
            ) : voice.active ? (
              <div aria-hidden className="flex-1" />
            ) : null}
            {/* No new dictation while a conversation runs in any chat: both would use the
                microphone. One already under way keeps its stop. */}
            {voice.available && (voice.active || (!conversation.running && !uploadInFlight)) ? (
              <VoiceInputButton
                state={voice.state}
                // Send's place empties as a send clears the field, which can
                // bring voice input under the second tap of a double tap.
                onToggle={() => tapSlot("listen", voice.toggle)}
              />
            ) : <VoiceInputButton state={voice.state} />}
            {!empty ? (
              <Button
                type="submit"
                size="icon-sm"
                // Keep focus in the textarea, so a phone keeps its keyboard up
                // (see ChatComposer's Send for the full story).
                onPointerDown={() => {
                  textareaFocusedAtPressRef.current =
                    document.activeElement === textareaRef.current;
                }}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => {
                  const textarea = textareaRef.current;
                  if (
                    textareaFocusedAtPressRef.current &&
                    textarea &&
                    document.activeElement !== textarea
                  ) {
                    textarea.focus({ preventScroll: true });
                  }
                  textareaFocusedAtPressRef.current = false;
                }}
                disabled={voice.active || blocked}
                title={sendLabel}
                aria-label={sendLabel}
                className="touch-target"
              >
                <ArrowUp aria-hidden />
              </Button>
            ) : null}
          </div>
        </form>
      </>
    );
  },
);
