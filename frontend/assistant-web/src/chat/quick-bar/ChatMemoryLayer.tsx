import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { ArrowUpRight, Check, Pencil } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { useBackendStubs, type MemoryItem } from "../../backend-stubs";
import { ChatMarkdown } from "../ChatMarkdown";
import { Skeleton } from "@flowy/design-system";
import { Button } from "@flowy/design-system";
import { Textarea } from "@flowy/design-system";
import { splitMemory } from "./memory-text";
import { QuickListNote } from "../../tasks/QuickListParts";

interface ConciergeChatSettings {
  name: string;
  memory: MemoryItem;
}

interface Draft {
  path: string;
  title: string;
  /** The text as it was read when the edit began. */
  before: string;
  text: string;
}

export function ChatMemoryLayer({ item, onLeave }: { item: MemoryItem; onLeave: () => void }) {
  const backend = useBackendStubs();
  const getChatSettings = async () => {
    const answer = await backend.listMemories();
    const memory = answer.ok && answer.data.find(row => row.memoryId === item.memoryId);
    if (!memory) throw Error();
    return {memory, name:memory.title};
  };
  const { t } = useTranslation("chat");
  const [read, setRead] = useState<ConciergeChatSettings | "failed" | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [busy, setBusy] = useState<"reading" | "saving" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const mounted = useRef(true);
  const editButton = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    let cancelled = false;
    mounted.current = true;
    const show = (settings: ConciergeChatSettings | "failed") => {
      if (cancelled) return;
      setRead(settings);
      setDraft(null);
    };
    show({memory:item, name:item.title});
    return () => {
      cancelled = true;
      mounted.current = false;
    };
  }, [item, backend]);

  // The editor's buttons are gone once it closes, so focus goes back to Edit.
  const editing = draft !== null;
  const wasEditing = useRef(false);
  useEffect(() => {
    if (wasEditing.current && !editing) editButton.current?.focus();
    wasEditing.current = editing;
  }, [editing]);

  const edit = async () => {
    setBusy("reading");
    setError(null);
    setSaved(false);
    try {
      const settings = await getChatSettings();
      if (!mounted.current || !settings.memory) return;
      setRead(settings);
      const { title, text } = splitMemory(settings.memory.content);
      setDraft({
        path: settings.memory.path,
        // A new topic has no name until its first message gives it one.
        title: title || `# ${settings.name.trim() || t("sidebar.newChat")}`,
        before: text,
        text,
      });
    } catch {
      if (mounted.current) setError(t("concierge.quickBar.memoryLoadFailed"));
    } finally {
      if (mounted.current) setBusy(null);
    }
  };

  const type = (text: string) => {
    if (!draft) return;
    const next = { ...draft, text };
    setDraft(next);
  };

  const cancel = () => {
    setError(null);
    setDraft(null);
  };

  // BG-022 has no version check for overwriting an existing memory.
  const canSave = false;
  const save = () => setError(t("files:memory.unavailable"));

  // Opens with the caret after what is there, to add to it. A long text stays
  // where it was read: both views scroll in one element, by its key.
  const startTyping = useCallback((field: HTMLTextAreaElement | null) => {
    field?.focus({ preventScroll: true });
    field?.setSelectionRange(field.value.length, field.value.length);
  }, []);

  const problem = error ? (
    <p role="alert" className="shrink-0 px-3 pb-2 text-ui text-destructive-fg">
      {error}
    </p>
  ) : null;

  if (draft) {
    return (
      <Frame>
        <div key="scroller" className="min-h-20 overflow-y-auto overscroll-contain">
          <Textarea
            ref={startTyping}
            value={draft.text}
            readOnly={busy === "saving"}
            onChange={(event) => type(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                event.preventDefault();
                save();
              }
            }}
            aria-label={t("chatSettings.memory")}
            placeholder={t("concierge.quickBar.memoryPlaceholder")}
            className="min-h-48 rounded-none border-0 bg-transparent px-3 py-3 focus-visible:outline-none dark:bg-transparent"
          />
        </div>
        {problem ?? <QuickListNote>{t("files:memory.draft")}</QuickListNote>}
        <Foot>
          <Button variant="ghost" size="sm" disabled={busy === "saving"} onClick={cancel}>
            {t("concierge.quickBar.cancel")}
          </Button>
          <Button size="sm" disabled={!canSave} onClick={save}>
            {busy === "saving" ? t("concierge.quickBar.saving") : t("concierge.quickBar.save")}
          </Button>
        </Foot>
      </Frame>
    );
  }

  if (read === null) {
    return (
      <Frame>
        <Skeleton className="h-12" aria-label={t("chatSettings.memory")} />
      </Frame>
    );
  }
  if (read === "failed" || !read.memory) {
    return (
      <Frame>
        <QuickListNote>{t("concierge.quickBar.memoryLoadFailed")}</QuickListNote>
      </Frame>
    );
  }

  const canEdit = true;
  const { text } = splitMemory(read.memory.content);
  const savedNote = (
    <span role="status" className="flex shrink-0 items-center gap-1 text-aux text-muted-foreground">
      {saved ? (
        <>
          <Check className="size-3.5" aria-hidden />
          {t("concierge.quickBar.saved")}
        </>
      ) : null}
    </span>
  );

  if (!text) {
    return (
      <Frame>
        <div className="flex flex-col items-start gap-3 px-3 py-4">
          <p className="text-ui text-muted-foreground">{t("concierge.quickBar.memoryEmpty")}</p>
          {canEdit ? (
            <div className="flex items-center gap-3">
              <Button
                ref={editButton}
                size="sm"
                variant="outline"
                disabled={busy !== null}
                onClick={edit}
              >
                <Pencil data-icon="inline-start" aria-hidden />
                {t("concierge.quickBar.writeMemory")}
              </Button>
              {savedNote}
            </div>
          ) : null}
        </div>
        {problem}
      </Frame>
    );
  }
  return (
    <Frame>
      <div
        key="scroller"
        // The keyboard scrolls it.
        tabIndex={0}
        role="region"
        aria-label={t("chatSettings.memory")}
        className="min-h-0 overflow-y-auto overscroll-contain px-3 py-3 outline-none"
        data-chat-memory
      >
        <ChatMarkdown complete text={text} />
      </div>
      {problem}
      <Foot>
        <Link
          to={`/memory?id=${encodeURIComponent(read.memory.memoryId)}`}
          onClick={onLeave}
          className="touch-target mr-auto inline-flex shrink-0 items-center gap-1 rounded-4 text-aux text-muted-foreground outline-none outline-1 outline-offset-2 outline-transparent transition-colors hover:text-foreground focus-visible:outline-solid focus-visible:outline-ring/50"
        >
          {t("concierge.quickBar.openMemory")}
          <ArrowUpRight aria-hidden className="size-3.5" />
        </Link>
        {savedNote}
        {canEdit ? (
          <Button
            ref={editButton}
            size="sm"
            variant="outline"
            disabled={busy !== null}
            onClick={edit}
          >
            <Pencil data-icon="inline-start" aria-hidden />
            {t("concierge.quickBar.editMemory")}
          </Button>
        ) : null}
      </Foot>
    </Frame>
  );
}

/** One width for every state, so the layer does not jump as an edit begins. */
function Frame({ children }: { children: ReactNode }) {
  return (
    <div data-wide-layer className="flex min-h-0 flex-col">
      {children}
    </div>
  );
}

function Foot({ children }: { children: ReactNode }) {
  return (
    <div className="flex shrink-0 items-center justify-end gap-2 border-t border-border-subtle p-2 pl-3 whitespace-nowrap">
      {children}
    </div>
  );
}
