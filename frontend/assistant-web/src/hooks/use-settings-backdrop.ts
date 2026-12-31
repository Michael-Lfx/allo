import { useLayoutEffect, useRef } from "react";
import { type Location, useLocation, useNavigate } from "react-router-dom";

type Backdrop = Pick<Location, "pathname" | "search" | "hash" | "state" | "key">;

function isSettingsPath(pathname: string): boolean {
  return pathname === "/settings" || pathname.startsWith("/settings/");
}

/**
 * Settings opens as a dialog over the page the guardian came from, so while a
 * `/settings` address is showing, `backdrop` is that page's location for the
 * app's routes to keep rendering. `close` returns to it with its search, hash
 * and state. A fresh load has no such page, and a page that only redirects
 * cannot stand behind, so the main chat stands in.
 */
export function useSettingsBackdrop() {
  const location = useLocation();
  const navigate = useNavigate();
  const settingsOpen = isSettingsPath(location.pathname);
  // The route opens a controlled dialog without a Radix trigger.
  const returnFocus = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (settingsOpen) {
      const active = document.activeElement;
      if (active instanceof HTMLElement && active !== document.body) {
        returnFocus.current = active.closest('[role="menu"]')
          ? document.querySelector<HTMLElement>("[data-profile-trigger]")
          : active;
      }
    } else {
      const target = returnFocus.current;
      returnFocus.current = null;
      if (target?.isConnected) target.focus({ preventScroll: true });
    }
  }, [settingsOpen]);
  const behind = useRef<Backdrop | null>(null);
  if (!settingsOpen && location.pathname !== "/login") behind.current = location;
  // Fixed on the first settings render: the section links drop the query, and
  // the shell flag has to outlive them.
  const backdrop: Backdrop = (behind.current ??= {
    pathname: "/",
    search: new URLSearchParams(location.search).get("hideSidebar") === "1" ? "?hideSidebar=1" : "",
    hash: "",
    state: null,
    key: "settings-backdrop",
  });
  return {
    settingsOpen,
    backdrop: settingsOpen ? backdrop : location,
    close: () => {
      const { pathname, search, hash, state } = backdrop;
      navigate({ pathname, search, hash }, { state, replace: true });
    },
  };
}
