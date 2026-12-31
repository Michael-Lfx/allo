import type { BuiltinNavEntry } from "./builtin-nav";
import { TileIcon } from "./app-tile-icon";
import { type ReactNode, type RefObject, useRef, useState, useEffect } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router-dom";
import {
  Dialog,
  DialogTitle,
  DialogDescription,
  Command,
  CommandInput,
  CommandList,
  CommandItem,
  CommandGroup,
  SegmentedControl,
  SearchX,
  IconButton,
  X,
  Kbd,
  ListTodo,
} from "@flowy/design-system";
import { chatSearchShortcutForPlatform, isChatSearchShortcut } from "../lib/chat-search-shortcut";
import type { SessionController } from "../assistant-api/session";

function normalizeSearchText(value: string): string {
  return value.normalize("NFKD").replace(/\p{M}/gu, "").trim().toLocaleLowerCase();
}

interface MatchRange {
  start: number;
  end: number;
}

/**
 * Finds the character ranges of `terms` inside `text`, matching with the same
 * accent/case folding as `normalizeSearchText` while reporting offsets in the
 * original string. Overlapping and adjacent ranges are merged.
 */
export function matchRanges(text: string, terms: string[]): MatchRange[] {
  const searchTerms = terms.filter(Boolean);
  if (text.length === 0 || searchTerms.length === 0) return [];

  // Fold per character so folded-string offsets map back to original offsets
  // even when folding changes length (e.g. "é" → "e", "ﬁ" → "fi").
  let folded = "";
  const sourceIndex: number[] = [];
  for (let i = 0; i < text.length; i++) {
    const foldedChar = text[i].normalize("NFKD").replace(/\p{M}/gu, "").toLocaleLowerCase();
    for (let j = 0; j < foldedChar.length; j++) {
      folded += foldedChar[j];
      sourceIndex.push(i);
    }
  }

  const ranges: MatchRange[] = [];
  for (const term of searchTerms) {
    let from = 0;
    while (from <= folded.length - term.length) {
      const at = folded.indexOf(term, from);
      if (at === -1) break;
      ranges.push({ start: sourceIndex[at], end: sourceIndex[at + term.length - 1] + 1 });
      from = at + term.length;
    }
  }
  if (ranges.length === 0) return [];

  ranges.sort((a, b) => a.start - b.start || a.end - b.end);
  const merged: MatchRange[] = [ranges[0]];
  for (const range of ranges.slice(1)) {
    const last = merged[merged.length - 1];
    if (range.start <= last.end) last.end = Math.max(last.end, range.end);
    else merged.push(range);
  }
  return merged;
}

function HighlightedText({ text, terms }: { text: string; terms: string[] }) {
  const ranges = matchRanges(text, terms);
  if (ranges.length === 0) return <>{text}</>;
  const parts: ReactNode[] = [];
  let cursor = 0;
  for (const range of ranges) {
    if (range.start > cursor) parts.push(text.slice(cursor, range.start));
    parts.push(
      <mark key={`${range.start}-${range.end}`} className="rounded-4 bg-primary/15 text-inherit">
        {text.slice(range.start, range.end)}
      </mark>,
    );
    cursor = range.end;
  }
  if (cursor < text.length) parts.push(text.slice(cursor));
  return <>{parts}</>;
}

type SearchTab = "all" | "pages" | "tasks";

export function ChatSearchDialog({
  open,
  onOpenChange,
  entries,
  returnFocus,
  app,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  app: SessionController;
  entries: BuiltinNavEntry[];
  returnFocus: RefObject<HTMLElement | null>;
}) {
  const { t } = useTranslation("common");
  const navigate = useNavigate();
  const location = useLocation();
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [tab, setTab] = useState<SearchTab>("all");
  const inputLabel = t("sidebar.search");
  const shortcut = chatSearchShortcutForPlatform();
  useEffect(() => {
    onOpenChange(false);
  }, [location.key, onOpenChange]);
  useEffect(() => {
    if (open) return;
    setQuery("");
    setTab("all");
    const target = returnFocus.current;
    returnFocus.current = null;
    if (target?.isConnected && !target.closest("[inert]")) target.focus({ preventScroll: true });
  }, [open, returnFocus]);
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.repeat || event.isComposing || !isChatSearchShortcut(event)) return;
      event.preventDefault();
      onOpenChange(!open);
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onOpenChange, open]);
  const pages = entries.map((entry) => ({
    ...entry,
    label: t(entry.labelKey),
    taskId: undefined as string | undefined,
  }));
  if (app.phase === "p1")
    for (const task of app.view.snapshot?.tasks ?? []) {
      pages.push({
        id: "task-" + task.taskId,
        taskId: task.taskId,
        href: "/",
        label: task.title,
        labelKey: "tasks",
        Icon: ListTodo,
      });
    }
  const matchingPageEntries = pages
    .filter((page) => page.label.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()))
    .map((page) => ({ page, label: page.label }));
  function openPage(page: (typeof pages)[number]) {
    returnFocus.current = null;
    onOpenChange(false);
    if (page.href === "/" && app.phase === "p1") app.selectTask(page.taskId);
    navigate(page.href);
  }
  const queryTerms = [normalizeSearchText(query)];
  const renderItem = ({ page, label }: (typeof matchingPageEntries)[number]) => (
    <CommandItem
      key={`page:${page.id}`}
      value={`page:${page.id}`}
      aria-label={label}
      onSelect={() => openPage(page)}
      className="group min-h-14 gap-3 rounded-8 px-2 py-2 text-left data-[selected=true]:bg-surface-hover data-[selected=true]:text-inherit"
    >
      <TileIcon BuiltinIcon={page.Icon} />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-ui text-foreground">
          <HighlightedText text={label} terms={queryTerms} />
        </span>
        <span aria-hidden className="mt-1 block truncate text-aux text-muted-foreground">
          {page.taskId ? t("tasks") : page.href}
        </span>
      </span>
    </CommandItem>
  );
  const pageItems = matchingPageEntries.filter(({ page }) => page.taskId === undefined).map(renderItem);
  const taskItems = matchingPageEntries.filter(({ page }) => page.taskId !== undefined).map(renderItem);
  const tabLabel = (label: string, count: number) => (
    <span className="whitespace-nowrap">
      {label} <span className="tabular-nums text-muted-foreground">{count}</span>
    </span>
  );
  const tabOptions: { value: SearchTab; label: ReactNode }[] = [
    { value: "all", label: tabLabel(t("recentChats.searchTabAll"), matchingPageEntries.length) },
    { value: "pages", label: tabLabel(t("recentChats.searchPagesGroup"), pageItems.length) },
    { value: "tasks", label: tabLabel(t("recentChats.searchTasksGroup"), taskItems.length) },
  ];
  const resultCount = tab === "all" ? matchingPageEntries.length
    : tab === "pages" ? pageItems.length : taskItems.length;
  const resultsElsewhere = resultCount === 0 && matchingPageEntries.length > 0;
  return (
    <Dialog
      open={open}
      onClose={() => onOpenChange(false)}
      ariaLabel={t("sidebar.search")}
      initialFocusRef={inputRef}
      className="top-[10vh] flex max-h-[80dvh] w-[calc(100%-2rem)] max-w-xl flex-col sm:max-h-[76dvh] translate-y-0 overflow-hidden sm:top-[16vh]"
    >
      <DialogTitle className="sr-only">{t("sidebar.search")}</DialogTitle>
      <DialogDescription className="sr-only">{t("sidebar.searchScope")}</DialogDescription>
      <Command
        shouldFilter={false}
        loop
        vimBindings={false}
        label={inputLabel}
        className="min-h-0 bg-transparent"
      >
        <CommandInput
          ref={inputRef}
          aria-label={inputLabel}
          value={query}
          onValueChange={(value) => {
            setQuery(value);
            if (!value.trim()) setTab("all");
          }}
          placeholder={t("sidebar.searchScope")}
          className="h-14"
        >
          {query ? (
            <IconButton
              size="sm"
              label={t("sidebar.clear")}
              icon={<X aria-hidden />}
              onClick={() => {
                setQuery("");
                setTab("all");
                inputRef.current?.focus();
              }}
              className="text-muted-foreground hover:text-foreground"
            />
          ) : (
            <Kbd className="hidden sm:inline-flex">{shortcut}</Kbd>
          )}
        </CommandInput>
        {query.trim() && (
          <>
            {/* A mouse pick hands the keys back to the field, so typing and
                ↑↓ go on from there; a keyboard pick keeps its focus. */}
            <div
              className="overflow-x-auto px-4 pt-3"
              onKeyDown={(event) => {
                if (["ArrowDown", "ArrowUp", "Enter"].includes(event.key)) event.stopPropagation();
              }}
              onClick={(event) => {
                if (event.detail > 0) inputRef.current?.focus();
              }}
            >
              <SegmentedControl<SearchTab>
                size="sm"
                aria-label={t("recentChats.searchTabsLabel")}
                options={tabOptions}
                value={tab}
                onValueChange={setTab}
              />
            </div>
            {resultCount > 0 && (
              <div className="flex items-center gap-2 px-4 pb-1 pt-3 text-aux text-muted-foreground" role="status">
                {t("recentChats.searchResultsCount", { count: resultCount })}
              </div>
            )}
          </>
        )}
        {/* Keep both PA headings with their scrolling groups. In Rome the
            initial heading sits above the list and does not consume row space. */}
        <CommandList className={query.trim()
          ? "min-h-0 max-h-[55vh] px-2 pb-2 sm:max-h-96"
          : "min-h-0 max-h-[calc(55vh+2rem)] px-2 pb-2 sm:max-h-[26rem]"
        }>
          {tab !== "tasks" && pageItems.length > 0 && (
            <CommandGroup className={query.trim() ? "px-0" : "px-0 pt-2"} heading={t("recentChats.searchPagesGroup")}>{pageItems}</CommandGroup>
          )}
          {tab !== "pages" && taskItems.length > 0 && (
            <CommandGroup className="px-0" heading={t("recentChats.searchTasksGroup")}>{taskItems}</CommandGroup>
          )}
          {resultCount === 0 && (
            <div className="flex min-h-40 flex-col items-center justify-center px-6 text-center" role="status">
              <SearchX className="mb-3 size-6 text-muted-foreground" aria-hidden />
              <p className="text-ui text-foreground">
                {resultsElsewhere ? t("recentChats.searchNoTabResults") : t("sidebar.noResult")}
              </p>
              <p className="mt-1 text-aux text-muted-foreground">
                {resultsElsewhere ? t("recentChats.searchNoTabResultsDescription") : t("sidebar.searchScope")}
              </p>
            </div>
          )}
        </CommandList>
      </Command>

      <div className="hidden items-center gap-4 border-t border-border px-4 py-2 text-aux text-muted-foreground sm:flex">
        <span className="inline-flex items-center gap-2">
          <Kbd>↑↓</Kbd>
          {t("recentChats.searchNavigateHint")}
        </span>
        <span className="inline-flex items-center gap-2">
          <Kbd>↵</Kbd>
          {t("recentChats.searchOpenHint")}
        </span>
        <span className="inline-flex items-center gap-2">
          <Kbd>Esc</Kbd>
          {t("recentChats.searchCloseHint")}
        </span>
      </div>
    </Dialog>
  );
}
