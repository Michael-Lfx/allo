import { useState, useEffect, useCallback, useRef, type CSSProperties, type ReactNode, type PointerEvent as ReactPointerEvent } from "react";
import { Link, useLocation } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { ChevronLeft, HamburgerMenuIcon, PanelLeftClose, PanelLeftOpen, ChevronsLeft, ChevronsRight, IconButton, ScrollArea, Separator } from "@flowy/design-system";
import { MobileBackdrop } from "../components/ui/mobile-backdrop";
import { RomeLogo } from "../components/logo";
import { SlotOutlet, SlotProvider } from "../components/slot";
import { useCoarsePointer } from "../hooks/use-coarse-pointer";
import { useDesktop } from "../hooks/use-desktop";
import { useChatListWidth } from "../hooks/use-chat-list-width";
import { useChatPeek } from "./use-chat-peek";
import { ChatListEdge } from "./ChatListEdge";
import { SLIDE_MS, useSwipeSidebar } from "./use-swipe-sidebar";
import { RailLabelsContext } from "./sidebar-shared";
import { AppGrid } from "./AppGrid";
import { ProfileMenu } from "./ProfileMenu";
import { RecentChats, TopicActionDialog } from "./RecentChats";
import type { SessionController } from "../assistant-api/session";
import { isApplePlatform } from "../lib/platform";
import { readStored, writeStored } from "../lib/stored-preference";
const SIDEBAR_COLLAPSED_KEY = "rome-sidebar-collapsed";
const RAIL_NAMES_KEY = "rome-sidebar-names";
/** The rail's width in rem: names beside the icons, or icons alone. */
const RAIL_NAMED_REM = 12;
const RAIL_BARE_REM = 4;
/** The phone's header with its row for the line back to a voice conversation (`h-14`). */
/** Travel along the rail's edge that switches the names, so a drag snaps to
 *  one of the two widths instead of resizing freely. */
const EDGE_SNAP_PX = 24;
/** Travel under which a press on the edge counts as a click. */
const EDGE_CLICK_PX = 3;

function readSidebarCollapsed(): boolean {
  return readStored(SIDEBAR_COLLAPSED_KEY) === "1";
}

// Names show until the guardian hides them, so a first visit reads the rail
// instead of guessing at its icons.
function readRailNames(): boolean {
  return readStored(RAIL_NAMES_KEY) !== "0";
}

function sidebarShortcutForPlatform(): string {
  const platform = typeof navigator === "undefined" ? "" : navigator.platform;
  return isApplePlatform(platform) ? "⌘B" : "Ctrl B";
}

export function RomeShellLayout({app,children}:{app:SessionController;children:ReactNode}) {
  const { t } = useTranslation("common");
  const titlebar = false; // Tauri owns the native title bar.

  const location = useLocation();
  const [sidebarOpen, setSidebarOpen] = useState(false);
  // On a phone the chat list is a full-screen layer over the Chat page, not a
  // drawer column: the master of a master-detail pair whose detail is the
  // chat. It is UI state, not a route, so `/chat` still means a new chat.
  const [newTopic, setNewTopic] = useState(false);
  useEffect(() => {
    if (app.phase !== "p1") return;
    function create(event: KeyboardEvent) {
      if (!event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey ||
          event.key.toLowerCase() !== "o" || event.isComposing || event.repeat ||
          event.defaultPrevented || document.querySelector('[role="dialog"]')) return;
      event.preventDefault();
      setNewTopic(true);
    }
    window.addEventListener("keydown", create);
    return () => window.removeEventListener("keydown", create);
  }, [app.phase]);
  const [chatListOpen, setChatListOpen] = useState(false);
  const [collapsed, setCollapsed] = useState(readSidebarCollapsed);
  const [railNames, setRailNames] = useState(readRailNames);
  const hideSidebar = new URLSearchParams(location.search).get("hideSidebar") === "1";
  const isDesktop = useDesktop();
  const onChat = location.pathname === "/" && app.phase === "p1";
  const leadingButtons = (className?: string) => (
    <>
      {onChat ? (
        // A chat is the detail of the chat list: this goes up to it.
        <IconButton
          size="md"
          label={t("nav.chatList")}
          icon={<ChevronLeft aria-hidden />}
          onClick={() => setChatListOpen(true)}
          className={className}
        />
      ) : null}
      <IconButton
        size="md"
        label={t("nav.openSidebar")}
        icon={<HamburgerMenuIcon aria-hidden />}
        onClick={() => setSidebarOpen(true)}
        className={className}
      />
    </>
  );
  const showChats = isDesktop && onChat && !collapsed;
  const phoneChatList = !isDesktop && onChat && chatListOpen && !hideSidebar;
  const sidebarShortcut = sidebarShortcutForPlatform();
  const railRem = railNames ? RAIL_NAMED_REM : RAIL_BARE_REM;
  const { width: chatListWidth, resize: chatListResize } = useChatListWidth();
  const sidebarWidth = hideSidebar
    ? "0px"
    : showChats
      ? `calc(${railRem}rem + ${chatListWidth}px)`
      : `${railRem}rem`;
  // The Mac app has no browser toolbar, so it gets a title bar of its own. The
  // sidebar toggle moves there from the chat list and the logo.
  const coarsePointer = useCoarsePointer();
  const canPeek = onChat && !showChats && isDesktop && !coarsePointer && !hideSidebar;
  const peekRef = useRef<HTMLDivElement>(null);
  const chatPeek = useChatPeek(canPeek, location.pathname, peekRef);

  const toggleCollapsed = useCallback(() => {
    setCollapsed((prev) => {
      const next = !prev;
      writeStored(SIDEBAR_COLLAPSED_KEY, next ? "1" : "0");
      return next;
    });
  }, []);

  const setRailNamesPersisted = useCallback((next: boolean) => {
    setRailNames(next);
    writeStored(RAIL_NAMES_KEY, next ? "1" : "0");
  }, []);

  // The rail's right edge switches the names. A click flips them; a drag
  // snaps once it has travelled far enough toward the other width, so the
  // rail is only ever one of its two widths.
  const edgeDrag = useRef<{ x: number; moved: boolean } | null>(null);
  const onEdgePointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    edgeDrag.current = { x: event.clientX, moved: false };
  };
  const onEdgePointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = edgeDrag.current;
    if (!drag) return;
    const dx = event.clientX - drag.x;
    if (Math.abs(dx) > EDGE_CLICK_PX) drag.moved = true;
    if (railNames && dx < -EDGE_SNAP_PX) {
      setRailNamesPersisted(false);
      drag.x = event.clientX;
    } else if (!railNames && dx > EDGE_SNAP_PX) {
      setRailNamesPersisted(true);
      drag.x = event.clientX;
    }
  };
  const onEdgePointerUp = () => {
    const drag = edgeDrag.current;
    edgeDrag.current = null;
    if (drag && !drag.moved) setRailNamesPersisted(!railNames);
  };

  // A search result can select a task without changing the current path.
  useEffect(() => {
    setSidebarOpen(false);
    setChatListOpen(false);
  }, [location.key]);
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      const isMac = navigator.platform.toUpperCase().includes("MAC");
      const modifier = isMac ? event.metaKey : event.ctrlKey;
      if (
        modifier &&
        !event.shiftKey &&
        !event.altKey &&
        event.key.toLowerCase() === "b" &&
        !hideSidebar
      ) {
        event.preventDefault();
        toggleCollapsed();
      }
      if (event.key === "Escape" && !event.defaultPrevented && !document.querySelector('[role="dialog"], [role="menu"]')) {
        setSidebarOpen(false);
        setChatListOpen(false);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [hideSidebar, toggleCollapsed]);
  const sidebarRef = useRef<HTMLElement>(null);
  const pageRef = useRef<HTMLElement>(null);
  const scrimRef = useRef<HTMLButtonElement>(null);
  const frameRef = useRef<HTMLDivElement>(null);
  useSwipeSidebar({
    disabled: hideSidebar,
    open: sidebarOpen,
    setOpen: setSidebarOpen,
    sidebar: sidebarRef,
    page: pageRef,
    scrim: scrimRef,
    frame: frameRef,
  });
  // On a phone the open sidebar pushes the page right rather than covering
  // it. The clip keeps that push from scrolling the document sideways. It
  // holds while the page is pushed and until the page has slid back home, so
  // a page that overflows at rest still shows it.
  const pushed = sidebarOpen && !hideSidebar;
  const [clipped, setClipped] = useState(pushed);
  if (pushed && !clipped) setClipped(true);
  useEffect(() => {
    if (pushed || !clipped) return;
    const timer = window.setTimeout(() => setClipped(false), SLIDE_MS + 50);
    return () => window.clearTimeout(timer);
  }, [pushed, clipped]);
  const railNamesLabel = t(railNames ? "sidebar.hideNames" : "sidebar.showNames");
  const rail = (
    <div
      className="relative flex shrink-0 flex-col"
      style={{ width: `${railRem}rem` }}
      data-rail-labelled={railNames ? "" : undefined}
    >
      <div
        // The 40px slot centres the logo 28px from the top, on the line the
        // chat list's header and a chat's header share.
        className={`flex shrink-0 items-center ${railNames ? (titlebar ? "justify-start px-2 pt-2" : "h-14 justify-start px-2") : "flex-col gap-1 pb-4 pt-2"}`}
      >
        {/* A fixed slot, so swapping the logo link for the 32px expand
            button does not move every tile below it. */}
        <div className="flex size-10 items-center justify-center">
          {onChat && !showChats && !titlebar && isDesktop ? (
            // With the chat list collapsed, the logo doubles as the
            // control that brings it back: hover or keyboard focus
            // crossfades it into the panel glyph.
            <IconButton
              size="md"
              label={t("nav.expandSidebar")}
              title={t("nav.expandSidebarShortcut", { shortcut: sidebarShortcut })}
              onClick={toggleCollapsed}
              className="group relative"
              icon={
                <>
                  <RomeLogo
                    cutoutFace
                    aria-hidden
                    className="h-5 w-5 transition-opacity group-hover:opacity-0 group-focus-visible:opacity-0"
                  />
                  <PanelLeftOpen
                    aria-hidden
                    className="absolute inset-0 m-auto size-4 opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100"
                  />
                </>
              }
            />
          ) : (
            <Link
              to="/"
              aria-label={t("appName")}
              title={t("appName")}
              className="flex size-10 items-center justify-center rounded-8 outline-none outline-1 outline-offset-0 outline-transparent focus-visible:outline-solid focus-visible:outline-ring/50"
            >
              <RomeLogo cutoutFace aria-hidden className="h-5 w-5" />
            </Link>
          )}
        </div>
        {railNames ? (
          <span className="min-w-0 flex-1 truncate text-ui font-medium text-foreground">
            {t("appName")}
          </span>
        ) : null}
      </div>


      <ScrollArea className="min-h-0 flex-1">
        <RailLabelsContext.Provider value={railNames}>
          <AppGrid app={app} chatPeek={canPeek ? chatPeek.tile : undefined} />
        </RailLabelsContext.Provider>
      </ScrollArea>
      <div className={`shrink-0 ${railNames ? "px-3" : "px-5"}`}>
        <Separator />
      </div>
      <div
        className={`flex shrink-0 py-3 ${railNames ? "items-center justify-between px-2" : "flex-col items-center gap-2"}`}
      >
        <IconButton
          size="sm"
          label={railNamesLabel}
          title={railNamesLabel}
          icon={railNames ? <ChevronsLeft aria-hidden /> : <ChevronsRight aria-hidden />}
          onClick={() => setRailNamesPersisted(!railNames)}
          className={`text-subtle-foreground hover:text-foreground ${railNames ? "order-last" : ""}`}
        />
        <ProfileMenu app={app} labelled={railNames} />
      </div>
      {isDesktop ? (
        // The edge itself, a few pixels either side of the rail's last one.
        // The button above is the named, focusable control; this is the
        // pointer shortcut onto the same switch. Not on a phone, where a
        // swipe across the edge closes the drawer.
        <div
          aria-hidden
          title={railNamesLabel}
          data-rail-edge
          onPointerDown={onEdgePointerDown}
          onPointerMove={onEdgePointerMove}
          onPointerUp={onEdgePointerUp}
          onPointerCancel={() => {
            edgeDrag.current = null;
          }}
          className="group absolute inset-y-0 -right-1 z-10 w-2 cursor-col-resize touch-none"
        >
          <div className="mx-auto h-full w-0.5 bg-transparent transition-colors group-hover:bg-border-strong" />
        </div>
      ) : null}
    </div>
  );
  const chatList = (
    <RecentChats app={app} onCreate={() => setNewTopic(true)}
      belowTitlebar={titlebar}
      headerControls={
        titlebar ? null : (
          <IconButton
            size="sm"
            label={t("nav.collapseSidebar")}
            title={t("nav.collapseSidebarShortcut", { shortcut: sidebarShortcut })}
            icon={<PanelLeftClose aria-hidden />}
            onClick={toggleCollapsed}
            className="text-subtle-foreground hover:text-foreground"
          />
        )
      }
    />
  );
  const peekList = (
    <RecentChats app={app} onCreate={() => setNewTopic(true)}
      belowTitlebar={titlebar}
      headerControls={
        <IconButton
          size="sm"
          label={t("nav.expandSidebar")}
          title={t("nav.expandSidebarShortcut", { shortcut: sidebarShortcut })}
          icon={<PanelLeftOpen aria-hidden />}
          onClick={toggleCollapsed}
          className="text-subtle-foreground hover:text-foreground"
        />
      }
    />
  );
  const chatListResizer = <ChatListEdge resize={chatListResize} />;
  const routed = (
    <div className="flex min-h-0 flex-1 flex-col">
      {children}
    </div>
  );
  return (
    <SlotProvider><div className="flex h-[var(--rome-viewport-height)] flex-col bg-background">
      <div
        ref={frameRef}
        className={`relative flex min-h-0 flex-1 ${clipped ? "max-md:overflow-x-clip" : ""}`}
      >
        {!hideSidebar ? (
          <MobileBackdrop
            ref={scrimRef}
            open={sidebarOpen}
            label={t("nav.closeSidebar")}
            onDismiss={() => setSidebarOpen(false)}
          />
        ) : null}
        {!hideSidebar ? (
          <aside
            ref={sidebarRef}
            inert={!isDesktop && !sidebarOpen}
            className={`fixed inset-y-0 left-0 z-40 flex shrink-0 bg-background after:pointer-events-none after:absolute after:inset-y-0 after:right-0 after:w-px after:bg-border pb-safe pt-safe transition-[translate] duration-200 ease-out motion-reduce:transition-none md:sticky md:top-0 md:h-[var(--rome-viewport-height)] md:translate-x-0 md:pb-0 md:pt-0 ${
              sidebarOpen ? "translate-x-0" : "-translate-x-full"
            }`}
          >
            {/* The edge line is drawn over the last pixel, not added as a
                border: a border would make the sidebar a pixel wider than the
                width the page is pushed by. */}
            {/* The rail never carries a border of its own: one would take a pixel
                from its width while the chat list shows, and shift every
                centered tile by half of it as the list opens and closes. */}
            {rail}
            {showChats ? (
              <div
                className="relative flex min-w-0 flex-col border-l border-border"
                style={{ width: chatListWidth }}
              >
                {chatList}
                {chatListResizer}
              </div>
            ) : null}
            {/* The collapsed chat list, shown over the page rather than beside
                it, so a glance does not reflow the chat. */}
            {chatPeek.open ? (
              <div
                ref={peekRef}
                data-chat-peek
                className="absolute inset-y-0 flex min-w-0 flex-col border-x border-border bg-background shadow-10"
                style={{ left: `${railRem}rem`, width: chatListWidth }}
              >
                {peekList}
                {chatListResizer}
              </div>
            ) : null}
          </aside>
        ) : null}
        {/* The in-flow sidebar pushes routed content right by its own width on
            desktop — the rail, named or bare, plus the chat list when it shows — and with
            ?hideSidebar=1 there's no sidebar and content starts at the viewport
            edge. Publish that left offset so a `fixed` child like the trace
            drawer can align to the chat column. The public share tree has no
            shell, so its drawer falls back to 0px. */}
        <main
          ref={pageRef}
          className={`flex min-w-0 flex-1 flex-col bg-background max-md:transition-[translate] max-md:duration-200 max-md:ease-out motion-reduce:transition-none ${
            sidebarOpen && !hideSidebar
              ? railNames
                ? "max-md:translate-x-48"
                : "max-md:translate-x-16"
              : ""
          }`}
          style={
            {
              "--rome-chat-left": sidebarWidth,
            } as CSSProperties
          }
        >
          {!hideSidebar && onChat && !app.targetTask ? (
            <div data-mobile-header className="absolute left-2 top-[calc(var(--rome-safe-area-top)+0.875rem)] z-20 flex gap-1 md:hidden">
              {leadingButtons("rounded-full border border-border/60 bg-surface/95 shadow-1 backdrop-blur-md supports-[backdrop-filter]:bg-surface/80")}
            </div>
          ) : !hideSidebar ? (
            <header
              data-mobile-header
              className="sticky top-0 z-10 flex h-[var(--rome-mobile-header-height)] shrink-0 flex-col border-b border-border bg-background px-2 pt-safe md:hidden"
            >
              <div className="flex h-12 shrink-0 items-center gap-2">
                <div className="flex shrink-0 items-center">{leadingButtons()}</div>
                {/* The chat page fills this with the session's identity + app
                  tabs + actions, mirroring the desktop chat navbar. Other routes
                  leave it empty, so the Rome wordmark fallback shows. */}
                <SlotOutlet
                  name="mobileHeader"
                  className="flex min-w-0 flex-1 items-center gap-2"
                  fallback={
                    <Link to="/" className="flex items-center gap-2 min-h-[var(--control-min-h)]">
                      <RomeLogo cutoutFace aria-hidden className="h-5 w-5" />
                      <span className="text-ui text-foreground">{t("appName")}</span>
                    </Link>
                  }
                />
              </div>
            </header>
          ) : null}
          {routed}
          {newTopic && <TopicActionDialog action="newTopic" close={() => setNewTopic(false)} />}
          {phoneChatList ? (
            // Inside the page, so the drawer pushes it along like the page.
            <div
              data-phone-chat-list
              className="fixed inset-0 z-20 flex flex-col bg-background pb-safe pt-safe md:hidden"
            >
              <RecentChats app={app} onCreate={() => setNewTopic(true)} dismiss={()=>setChatListOpen(false)}
                headerLeading={
                  <IconButton
                    size="sm"
                    label={t("nav.openSidebar")}
                    icon={<HamburgerMenuIcon aria-hidden />}
                    onClick={() => setSidebarOpen(true)}
                    className="text-subtle-foreground hover:text-foreground"
                  />
                }
              />
            </div>
          ) : null}
        </main>
      </div>
    </div></SlotProvider>
  );
}
