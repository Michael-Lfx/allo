import { ChatSearchDialog } from "./ChatSearchDialog";
import { chatSearchShortcutForPlatform } from "../lib/chat-search-shortcut";
import { Kbd, Search } from "@flowy/design-system";
import { useState, useContext, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { useTranslation } from "react-i18next";
import {
  BookOpen,
  ChartColumn,
  MessageCircle,
  Sun,
  TooltipProvider,
  Tooltip,
  TooltipTrigger,
  TooltipContent,
} from "@flowy/design-system";
import { RailLabelsContext, railLinkClass, ACTIVE_CLASS, IDLE_CLASS } from "./sidebar-shared";
import type { SessionController } from "../assistant-api/session";
import type { useChatPeek } from "./use-chat-peek";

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
  const onSearch = () => setOpen(true);
  const entries = [
    {
      id: "chat",
      href: "/",
      labelKey: app.phase === "p1" ? "chat" : "overview",
      icon: MessageCircle,
    },
    ...(app.phase === "p1"
      ? [{ id: "library", href: "/library", labelKey: "library", icon: BookOpen }]
      : []),
    ...(app.briefPort
      ? [{ id: "brief", href: "/apps/morning-brief", labelKey: "brief", icon: Sun }]
      : []),
    { id: "usage", href: "/usage", labelKey: "usage", icon: ChartColumn },
  ];
  return (
    <TooltipProvider delayDuration={150} disableHoverableContent={labelled}>
      <nav
        className={`flex shrink-0 flex-col gap-[var(--row-gap)] pb-2 ${labelled ? "items-stretch px-2 pt-2" : "items-center px-3"}`}
      >
        {/* No tooltip: a magnifier needs no gloss. */}
        {onSearch ? (
          <button
            type="button"
            onClick={onSearch}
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
        ) : null}
        {entries.map((entry) => {
          const label = t(entry.labelKey);
          const active = location.pathname === entry.href;
          const tile = (
            <Link
              to={entry.href}
              aria-label={label}
              aria-current={active ? "page" : undefined}
              {...(entry.id === "chat" ? chatPeek : undefined)}
              className={`${tileClass} ${active ? ACTIVE_CLASS : IDLE_CLASS}`}
            >
              <entry.icon className="rome-sidebar-icon size-4 shrink-0" aria-hidden />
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
      <ChatSearchDialog app={app} entries={entries} open={open} onOpenChange={setOpen} />
    </TooltipProvider>
  );
}
