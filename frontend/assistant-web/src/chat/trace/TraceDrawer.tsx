import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { Cross2Icon } from "@flowy/design-system";
import type {
  TraceEventDto,
  TraceSegment,
  TraceSnapshot,
  TraceSummary,
} from "./AgentTrace";
import { Button } from "@flowy/design-system";
import { CollapsedTraceSummary } from "./CollapsedTraceSummary";
import { useBackendStubs } from "../../backend-stubs";
import { TraceBody, traceSnapshot } from "./AgentTrace";
import { turnTraceKey } from "./turn-api";
import { TraceUsageOptionsContext } from "../entries/UsageSummaryView";

export type TraceDrawerTarget =
  | {
      kind: "stored";
      messageId: string;
      sessionId: string;
      turnId: string | null;
      summary?: TraceSummary;
    }
  | {
      kind: "live";
      sessionId: string;
      turnId: string;
      summary?: TraceSummary;
      segments: TraceSegment[];
      streaming: boolean;
    }
  | {
      kind: "turn";
      sessionId: string;
      turnId: string;
      summary?: TraceSummary;
    };

function traceDrawerOpenPlacementClass(hasApps: boolean): string {
  if (hasApps) {
    // A widget already owns the surface beside chat. Keep it visible and cover
    // the actual desktop chat column, regardless of how wide that column may
    // become. Mobile keeps the base full-chat overlay below its header.
    return "fixed bottom-0 left-0 right-0 top-[var(--rome-mobile-header-height)] z-30 md:left-[var(--rome-chat-left,0px)] md:right-auto md:top-[var(--rome-chat-top,0px)] md:w-[var(--rome-chat-col)]";
  }

  // With no widgets, width alone chooses the presentation: a narrow chat is
  // covered from its real left edge through the viewport's right edge, while a
  // wide chat keeps 480px for a docked inspector.
  return "fixed bottom-0 left-0 right-0 top-[var(--rome-mobile-header-height)] z-30 @max-5xl/chat:md:left-[var(--rome-chat-left,0px)] @max-5xl/chat:md:right-0 @max-5xl/chat:md:top-[var(--rome-chat-top,0px)] @max-5xl/chat:md:w-auto @5xl/chat:left-auto @5xl/chat:right-0 @5xl/chat:top-[var(--rome-chat-top,0px)] @5xl/chat:w-[480px] @5xl/chat:border-l @5xl/chat:border-border";
}

export function traceDrawerContentInsetClass(open: boolean, hasApps: boolean): string {
  if (hasApps) return "";
  return open
    ? "@5xl/chat:flex-none @5xl/chat:w-[calc(100%-480px)]"
    : "@5xl/chat:flex-none @5xl/chat:w-full";
}

// How close to the bottom still counts as following the live trace. The slack
// absorbs inertial scrolling and subpixel rounding.
const TRACE_SCROLL_BOTTOM_THRESHOLD_PX = 48;

export function TraceDrawer({
  target,
  onClose,
  renderInlineBlock,
  renderRunBlocks,
  loadStoredTrace,
  allowSubagentUsage = false,
  hasApps = false,
  outlet,
}: {
  target: TraceDrawerTarget | null;
  onClose: () => void;
  renderInlineBlock: (block: TraceEventDto, key: string) => React.ReactNode;
  renderRunBlocks: (blocks: TraceEventDto[], live: boolean) => React.ReactNode;
  // A thrown error surfaces as the drawer's retryable error state.
  loadStoredTrace?: (
    messageId: string,
    includeSubagentUsage: boolean,
  ) => Promise<TraceSnapshot | "archived" | null>;
  /** Whether this surface can ask the backend for derived descendant usage. */
  allowSubagentUsage?: boolean;
  // App/widget presence is independent from chat width. When true, the trace
  // always covers the chat column so it never competes with the app surface.
  hasApps?: boolean;
  /**
   * Where the trace renders. `undefined` is the standalone overlay (the
   * sessions page). An element hosts the trace in the tool pane's Trace
   * tab, which draws the title, the Live indicator and the close button. `null`
   * is that mode before the tab has mounted, and renders nothing.
   */
  outlet?: HTMLElement | null;
}) {
  const { t } = useTranslation("activity");
  const [remoteTrace, setRemoteTrace] = useState<TraceSnapshot | null>(null);
  const [archived, setArchived] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [retryNonce, setRetryNonce] = useState(0);
  const loadedKeyRef = useRef<string | null>(null);
  const loadedTargetKeyRef = useRef<string | null>(null);
  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const shouldFollowLiveTraceRef = useRef(true);

  const backend = useBackendStubs();
  const loadTurn = useCallback(async (turnId: string) => {
    const result = await backend.readTurnTrace({turnId});
    return result.ok && result.data.turnId === turnId ? traceSnapshot(result.data) : null;
  }, [backend]);

  const storedId = target?.kind === "stored" ? target.messageId : null;
  const turnTarget = target?.kind === "turn" ? target : null;
  const remoteTargetKey = storedId
    ? `stored:${storedId}`
    : turnTarget
      ? turnTraceKey(turnTarget.sessionId, turnTarget.turnId, "trace.json")
      : null;
  const [usageOption, setUsageOption] = useState<{
    targetKey: string | null;
    include: boolean;
  }>({ targetKey: null, include: true });
  const includeSubagentUsage =
    usageOption.targetKey === remoteTargetKey ? usageOption.include : true;
  const liveTargetKey = target?.kind === "live" ? `${target.sessionId}:${target.turnId}` : null;
  useEffect(() => {
    if (!remoteTargetKey) {
      setRemoteTrace(null);
      setArchived(false);
      setError(null);
      setLoading(false);
      setUsageOption({ targetKey: null, include: true });
      loadedKeyRef.current = null;
      loadedTargetKeyRef.current = null;
      return;
    }
    const key = `${remoteTargetKey}:${includeSubagentUsage}:${retryNonce}`;
    if (loadedKeyRef.current === key) return;
    let cancelled = false;
    loadedKeyRef.current = key;
    if (loadedTargetKeyRef.current !== remoteTargetKey) setRemoteTrace(null);
    setError(null);
    setArchived(false);
    setLoading(true);
    (async () => {
      try {
        const trace = storedId && loadStoredTrace
          ? await loadStoredTrace(storedId, includeSubagentUsage)
          : turnTarget ? await loadTurn(turnTarget.turnId) : null;
        if (cancelled) return;
        if (trace === "archived") {
          setRemoteTrace(null);
          setArchived(true);
          return;
        }
        if (!trace) {
          setError(t("trace.drawer.notAvailable"));
          return;
        }
        loadedTargetKeyRef.current = remoteTargetKey;
        setRemoteTrace(trace);
      } catch {
        if (cancelled) return;
        setError(t("trace.drawer.loadFailed"));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
      if (loadedKeyRef.current === key) loadedKeyRef.current = null;
    };
  }, [
    remoteTargetKey,
    storedId,
    turnTarget,
    loadTurn,
    includeSubagentUsage,
    retryNonce,
    t,
    loadStoredTrace,
  ]);

  const onRetry = remoteTargetKey ? () => setRetryNonce((n) => n + 1) : undefined;

  const open = target !== null;
  const segments =
    target?.kind === "live"
      ? target.segments
      : remoteTrace?.segments ?? null;
  const displaySummary = remoteTrace?.summary ?? target?.summary;
  const streaming = target?.kind === "live" && target.streaming;
  const followsLive = target?.kind === "live";
  const followKey = liveTargetKey ?? (followsLive ? remoteTargetKey : null);
  useLayoutEffect(() => {
    shouldFollowLiveTraceRef.current = true;
    if (!followKey || !scrollEl) return;
    scrollEl.scrollTop = scrollEl.scrollHeight;
  }, [followKey, scrollEl]);

  const updateLiveTraceFollowState = useCallback(() => {
    if (!followsLive || !scrollEl) return;
    shouldFollowLiveTraceRef.current =
      scrollEl.scrollHeight - scrollEl.scrollTop - scrollEl.clientHeight <=
      TRACE_SCROLL_BOTTOM_THRESHOLD_PX;
  }, [followsLive, scrollEl]);

  useLayoutEffect(() => {
    if (!followsLive || !streaming || !shouldFollowLiveTraceRef.current || !scrollEl) return;
    scrollEl.scrollTop = scrollEl.scrollHeight;
  }, [target, segments, followsLive, streaming, scrollEl]);

  const overlay = outlet === undefined;
  const closeBtnRef = useRef<HTMLButtonElement>(null);
  const triggerRef = useRef<HTMLElement | null>(null);

  // Focus moves into the overlay and back to its trigger on close. The Trace
  // tab leaves focus to the pane, which may already show another chat's trace.
  useEffect(() => {
    if (!overlay) return;
    if (open) {
      triggerRef.current = document.activeElement as HTMLElement | null;
      const id = requestAnimationFrame(() => closeBtnRef.current?.focus());
      return () => cancelAnimationFrame(id);
    }
    const trigger = triggerRef.current;
    triggerRef.current = null;
    if (trigger && document.contains(trigger) && typeof trigger.focus === "function") {
      trigger.focus();
    }
  }, [open, overlay]);

  // Escape closes the overlay, which covers the chat. In the Trace tab it would
  // also fire from the composer's menus or a hidden tab, so the tab's own close
  // button and Delete key are the way out there.
  useEffect(() => {
    if (!open || !overlay) return;
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    document.addEventListener("keydown", handler);
    return () => document.removeEventListener("keydown", handler);
  }, [open, overlay, onClose]);

  const canIncludeSubagentUsage =
    allowSubagentUsage && !!remoteTargetKey && !!target?.summary?.subagents?.length;
  const usageOptions = {
    enabled: canIncludeSubagentUsage,
    includeSubagentUsage,
    loading,
    onIncludeSubagentUsageChange: (include: boolean) =>
      setUsageOption({ targetKey: remoteTargetKey, include }),
  };

  const body = (
    <div
      ref={setScrollEl}
      onScroll={updateLiveTraceFollowState}
      className="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-[calc(0.75rem+var(--rome-safe-area-bottom))] pt-3"
    >
      {archived ? (
        <p className="text-aux text-muted-foreground">{t("trace.archived")}</p>
      ) : target ? (
        <TraceBody
          segments={segments}
          loading={loading}
          run={remoteTrace?.run}
          error={error}
          onRetry={onRetry}
          renderInlineBlock={renderInlineBlock}
          renderRunBlocks={renderRunBlocks}
          live={streaming}
        />
      ) : null}
    </div>
  );
  const summary =
    displaySummary && !archived ? <CollapsedTraceSummary summary={displaySummary} /> : null;
  if (outlet !== undefined) {
    // The Trace tab names the trace, shows Live and closes it, and its row
    // holds the dump link, so the summary is the trace's first line.
    if (!outlet || !target) return null;
    return (
      <>
        {createPortal(
          <TraceUsageOptionsContext.Provider value={usageOptions}>
            {summary && <div className="min-w-0 shrink-0 px-4 pt-3">{summary}</div>}
            {body}
          </TraceUsageOptionsContext.Provider>,
          outlet,
        )}
      </>
    );
  }

  return (
    <TraceUsageOptionsContext.Provider value={usageOptions}>
      <aside
        role={open ? "dialog" : undefined}
        aria-label={t("chat:trace.title")}
        aria-hidden={!open}
        inert={!open}
        data-layout={hasApps ? "chat-overlay" : "responsive"}
        // Only the desktop, no-app side panel animates. App presence and chat
        // width are separate inputs: apps always overlay; without apps the chat
        // container's 64rem breakpoint chooses overlay versus side panel.
        // Closed is a position state, not a zero-width box: the panel keeps
        // its 480px region measure and sits fully offscreen right
        // (`translate-x-full`), aria-hidden and inert. The transform
        // transition shares the chat column's 200ms width transition, so on
        // desktop the drawer's left edge rides the chat column's right edge
        // exactly as the old width animation did.
        className={`flex flex-col overflow-hidden bg-background ${
          !hasApps ? "@5xl/chat:transition-transform @5xl/chat:duration-200 @5xl/chat:ease-out" : ""
        } ${
          open
            ? `translate-x-0 ${traceDrawerOpenPlacementClass(hasApps)}`
            : "fixed inset-y-0 right-0 w-[480px] translate-x-full"
        }`}
      >
        {/* `h-12` is the chat title header's height (Chat.tsx). The docked
            drawer sits beside that header, so the two bottom borders must
            meet; a padding-driven height around the 28px close button lands
            lower. */}
        <div className="flex h-12 min-w-0 shrink-0 items-center gap-2 border-b border-border pl-4 pr-2">
          <h3 className="text-ui text-foreground">{t("trace.drawer.title")}</h3>
          {streaming && (
            <span className="inline-flex items-center gap-1 rounded-full bg-info-bg px-2 py-1 text-badge text-info-fg">
              <span className="inline-block h-1.5 w-1.5 animate-pulse rounded-full bg-info" />
              {t("trace.drawer.live")}
            </span>
          )}
          <div className="ml-2 min-w-0 flex-1">{summary}</div>
          <Button
            ref={closeBtnRef}
            type="button"
            variant="ghost"
            size="icon-sm"
            onClick={onClose}
            className="text-muted-foreground"
            aria-label={t("trace.drawer.closeAriaLabel")}
          >
            <Cross2Icon className="h-4 w-4" />
          </Button>
        </div>
        {body}
      </aside>
    </TraceUsageOptionsContext.Provider>
  );
}
