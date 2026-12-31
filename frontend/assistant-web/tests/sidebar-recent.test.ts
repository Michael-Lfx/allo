import { describe, expect, test } from "bun:test";
import { chatRowStatus } from "../src/shell/RecentChats";
import { isEntryActive } from "../src/shell/sidebar-shared";
import { keepSeenOrder, selectRecentApps, isUnopened } from "../src/lib/recent-apps";
import { ApiError, fetchJson } from "../src/lib/fetch-json";

describe("C6a sidebar recent chats and recent apps rail", () => {
  test("chatRowStatus prioritizes waiting, failed, running, and unread on inactive rows", () => {
    expect(chatRowStatus({ awaitingGuardian: true, lastTurnFailed: true, running: true, unread: true }, true)).toBe("waiting");
    expect(chatRowStatus({ awaitingGuardian: false, lastTurnFailed: true, running: true, unread: true }, true)).toBe("failed");
    expect(chatRowStatus({ awaitingGuardian: false, lastTurnFailed: false, running: true, unread: true }, true)).toBe("running");
    expect(chatRowStatus({ awaitingGuardian: false, lastTurnFailed: false, running: false, unread: true }, false)).toBe("done");
    expect(chatRowStatus({ awaitingGuardian: false, lastTurnFailed: false, running: false, unread: true }, true)).toBeNull();
  });

  test("recent apps selection and seen ordering respect pinned set and recency", () => {
    const now = Date.parse("2026-12-31T00:00:00Z");
    const apps = [
      { id: "a", displayName: "Alpha", hasFrontend: true, href: "/apps/a", status: "active", origin: "local", installedAt: "2026-12-30T00:00:00Z" },
      { id: "b", displayName: "Beta", hasFrontend: true, href: "/apps/b", status: "active", origin: "local", installedAt: "2026-12-29T00:00:00Z" },
    ];
    const recent = selectRecentApps(apps, new Set(["b"]), {}, now);
    expect(recent.map((x) => x.id)).toEqual(["a"]);
    expect(isUnopened(apps[0], {})).toBe(true);
    expect(keepSeenOrder(recent, [], {}).apps.map((x) => x.id)).toEqual(["a"]);
    expect(isEntryActive("/apps", "/apps")).toBe(true);
    expect(isEntryActive("/apps/morning-brief", "/apps")).toBe(false);
  });

  test("offline fetchJson fails closed with ApiError(501)", async () => {
    await expect(fetchJson("/api/sessions")).rejects.toBeInstanceOf(ApiError);
  });
});
