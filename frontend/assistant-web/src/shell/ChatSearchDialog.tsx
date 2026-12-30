import { useRef, useState, useEffect } from "react";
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
  CommandEmpty,
  IconButton,
  X,
  Kbd,
  MessageCircle,
} from "@flowy/design-system";
import { chatSearchShortcutForPlatform, isChatSearchShortcut } from "../lib/chat-search-shortcut";
import type { SessionController } from "../assistant-api/session";

export function ChatSearchDialog({
  open,
  onOpenChange,
  entries,
  app,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  app: SessionController;
  entries: { id: string; href: string; labelKey: string; icon: typeof MessageCircle }[];
}) {
  const { t } = useTranslation("common");
  const navigate = useNavigate();
  const location = useLocation();
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const inputLabel = t("sidebar.search");
  const shortcut = chatSearchShortcutForPlatform();
  useEffect(() => {
    onOpenChange(false);
  }, [location.key, onOpenChange]);
  useEffect(() => {
    if (!open) setQuery("");
  }, [open]);
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (!isChatSearchShortcut(event)) return;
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
        icon: MessageCircle,
      });
    }
  const matchingPageEntries = pages
    .filter((page) => page.label.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()))
    .map((page) => ({ page, label: page.label }));
  function openPage(page: (typeof pages)[number]) {
    onOpenChange(false);
    if (page.href === "/" && app.phase === "p1") app.selectTask(page.taskId);
    navigate(page.href);
  }
  const pageItems = matchingPageEntries.map(({ page, label }) => (
    <CommandItem
      key={`page:${page.id}`}
      value={`page:${page.id}`}
      aria-label={label}
      onSelect={() => openPage(page)}
      className="group min-h-14 gap-3 rounded-8 px-2 py-2 text-left data-[selected=true]:bg-surface-hover data-[selected=true]:text-inherit"
    >
      <page.icon className="size-4" aria-hidden />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-ui text-foreground">{label}</span>
        <span aria-hidden className="mt-1 block truncate text-aux text-muted-foreground">
          {page.taskId ? t("tasks") : page.href}
        </span>
      </span>
    </CommandItem>
  ));
  return (
    <Dialog
      open={open}
      onClose={() => onOpenChange(false)}
      ariaLabel={t("sidebar.search")}
      initialFocusRef={inputRef}
      className="top-[10vh] w-[calc(100%-2rem)] max-w-xl translate-y-0 overflow-hidden sm:top-[16vh]"
    >
      <DialogTitle className="sr-only">{t("sidebar.search")}</DialogTitle>
      <DialogDescription className="sr-only">{t("sidebar.searchScope")}</DialogDescription>
      <Command
        shouldFilter={false}
        loop
        vimBindings={false}
        label={inputLabel}
        className="bg-transparent"
      >
        <CommandInput
          ref={inputRef}
          aria-label={inputLabel}
          value={query}
          onValueChange={setQuery}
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
                inputRef.current?.focus();
              }}
              className="text-muted-foreground hover:text-foreground"
            />
          ) : (
            <Kbd className="hidden sm:inline-flex">{shortcut}</Kbd>
          )}
        </CommandInput>
        <CommandList className="min-h-52">
          {pageItems}
          <CommandEmpty>{t("sidebar.noResult")}</CommandEmpty>
        </CommandList>
      </Command>
    </Dialog>
  );
}
