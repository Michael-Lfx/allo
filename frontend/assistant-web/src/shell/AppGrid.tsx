import { APP_NAV, type BuiltinNavEntry } from "./builtin-nav";
import { ChatSearchDialog } from "./ChatSearchDialog";
import { chatSearchShortcutForPlatform } from "../lib/chat-search-shortcut";
import { Kbd, Search } from "@flowy/design-system";
import { useState, useContext, useRef, useCallback, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { useTranslation } from "react-i18next";
import {
  TooltipProvider,
  Tooltip,
  TooltipTrigger,
  TooltipContent,
} from "@flowy/design-system";
import { RailLabelsContext, railLinkClass, ACTIVE_CLASS, IDLE_CLASS } from "./sidebar-shared";
import type { SessionController } from "../assistant-api/session";
import type { useChatPeek } from "./use-chat-peek";

function renderBuiltinIcon(entry: BuiltinNavEntry): React.ReactNode {
  const Icon = entry.Icon;
  return (
    <span
      className="rome-sidebar-icon flex h-4 w-4 shrink-0 items-center justify-center text-foreground transition-colors"
      data-motion={entry.sidebarIconMotion}
      aria-hidden
    >
      <Icon className="h-4 w-4 shrink-0" aria-hidden />
    </span>
  );
}

function RailLabel({ children }: { children: ReactNode }) {
  return <span className="min-w-0 flex-1 truncate">{children}</span>;
}

export function AppGrid({
  app,
  chatPeek,
}: {
  app: SessionController;
  chatPeek?: ReturnType<typeof useChatPeek>["tile"];
}) {
  const { t } = useTranslation("common");
  const location = useLocation();
  const labelled = useContext(RailLabelsContext);
  const tileClass = railLinkClass(labelled);
  const [open, setOpen] = useState(false);
  const returnFocus = useRef<HTMLElement | null>(null);
  const changeSearch = useCallback((next: boolean) => {
    if (next) returnFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setOpen(next);
  }, []);
  const entries: BuiltinNavEntry[] = [
    { ...APP_NAV.chat, href: "/", labelKey: app.phase === "p1" ? APP_NAV.chat.labelKey : "overview" },
    ...(app.phase === "p1" ? [
      { ...APP_NAV.tasks, href: "/tasks" },
      { ...APP_NAV.routines, href: "/routines" },
      { ...APP_NAV.memory, href: "/memory" },
      { ...APP_NAV.library, href: "/library" },
    ] : []),
    ...(app.briefPort ? [{ ...APP_NAV.brief, href: "/apps/morning-brief" }] : []),
    { ...APP_NAV.usage, href: "/usage" },
  ];
  return (
    <TooltipProvider delayDuration={150} disableHoverableContent={labelled}>
      <nav
        className={`flex shrink-0 flex-col gap-[var(--row-gap)] pb-2 ${labelled ? "items-stretch px-2 pt-2" : "items-center px-3"}`}
      >
        {/* No tooltip: a magnifier needs no gloss. */}
        <button
          type="button"
          onClick={() => changeSearch(true)}
          aria-label={t("sidebar.search")}
          className={`${labelled ? "rome-sidebar-link relative flex h-[var(--row-h)] w-full min-w-0 items-center gap-[var(--row-icon-gap)] rounded-full bg-surface-muted px-[var(--row-px)] text-left text-ui font-normal transition outline-none focus-visible:outline-solid focus-visible:outline-1 focus-visible:outline-ring/50 hover:bg-surface-hover" : `${tileClass} ${IDLE_CLASS}`} mb-[var(--row-py-md)] text-muted-foreground hover:text-foreground`}
        >
          <span className="flex h-4 w-4 shrink-0 items-center justify-center" aria-hidden>
            <Search className="h-4 w-4 shrink-0" />
          </span>
          {labelled ? (
            <>
              <RailLabel>{t("sidebar.search")}</RailLabel>
              <span className="flex shrink-0 border-l border-border pl-3 max-md:hidden">
                <Kbd variant="ghost">{chatSearchShortcutForPlatform()}</Kbd>
              </span>
            </>
          ) : null}
        </button>
        {entries.map((entry) => {
          const label = t(entry.labelKey);
          const active = location.pathname === entry.href || (entry.href !== "/" && location.pathname.startsWith(entry.href + "/"));
          const tile = (
            <Link
              to={entry.href}
              aria-label={label}
              aria-current={active ? "page" : undefined}
              {...(entry.id === "chat" ? chatPeek : undefined)}
              className={`${tileClass} ${active ? ACTIVE_CLASS : IDLE_CLASS}`}
            >
              {renderBuiltinIcon(entry)}
              {labelled ? <RailLabel>{label}</RailLabel> : null}
            </Link>
          );
          return (
            <Tooltip key={entry.id}>
              <TooltipTrigger asChild>{tile}</TooltipTrigger>
              {!labelled && !(entry.id === "chat" && chatPeek) && (
                <TooltipContent side="right">{label}</TooltipContent>
              )}
            </Tooltip>
          );
        })}
      </nav>
      <ChatSearchDialog app={app} entries={entries} open={open} onOpenChange={changeSearch} returnFocus={returnFocus} />
    </TooltipProvider>
  );
}
