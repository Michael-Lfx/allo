export type AppOrigin = "builtin" | "local" | "store" | "remix" | string;

export const RECENT_APPS_VISIBLE = 3;
const RECENT_APPS_WINDOW_MS = 14 * 24 * 60 * 60 * 1000;
export type AppLastOpened = Record<string, string>;

export interface RecentAppCandidate {
  id: string;
  displayName: string;
  hasFrontend: boolean;
  href: string | null;
  status: string;
  origin?: AppOrigin;
  installedAt?: string | null;
}

function toMs(iso: string | null | undefined): number | null {
  if (!iso) return null;
  const ms = Date.parse(iso);
  return Number.isNaN(ms) ? null : ms;
}

export function parseAppLastOpened(raw: unknown): AppLastOpened {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return {};
  const out: AppLastOpened = {};
  for (const [id, value] of Object.entries(raw)) {
    if (typeof value === "string" && toMs(value) !== null) out[id] = value;
  }
  return out;
}

export function pruneAppLastOpened(lastOpened: AppLastOpened, now: number): AppLastOpened {
  const out: AppLastOpened = {};
  for (const [id, iso] of Object.entries(lastOpened)) {
    const ms = toMs(iso);
    if (ms !== null && now - ms <= RECENT_APPS_WINDOW_MS) out[id] = iso;
  }
  return out;
}

function installSignalMs(app: RecentAppCandidate): number | null {
  return app.origin === "builtin" ? null : toMs(app.installedAt);
}

export function lastActiveMs(app: RecentAppCandidate, lastOpened: AppLastOpened): number | null {
  const opened = toMs(lastOpened[app.id]);
  const installed = installSignalMs(app);
  if (opened === null) return installed;
  if (installed === null) return opened;
  return Math.max(opened, installed);
}

export function isUnopened(app: RecentAppCandidate, lastOpened: AppLastOpened): boolean {
  return installSignalMs(app) !== null && toMs(lastOpened[app.id]) === null;
}

export function selectRecentApps<T extends RecentAppCandidate>(
  apps: readonly T[],
  pinnedAppIds: ReadonlySet<string>,
  lastOpened: AppLastOpened,
  now: number,
): T[] {
  const rows: Array<{ app: T; at: number }> = [];
  for (const app of apps) {
    if (!app.hasFrontend || !app.href) continue;
    if (app.status === "disabled") continue;
    if (pinnedAppIds.has(app.id)) continue;
    const at = lastActiveMs(app, lastOpened);
    if (at === null || now - at > RECENT_APPS_WINDOW_MS) continue;
    rows.push({ app, at });
  }
  rows.sort((x, y) => y.at - x.at || x.app.displayName.localeCompare(y.app.displayName));
  return rows.map((row) => row.app);
}

export interface SeenRecentApp {
  id: string;
  at: number;
  shown: boolean;
}

export function keepSeenOrder<T extends RecentAppCandidate>(
  recent: readonly T[],
  seen: readonly SeenRecentApp[],
  lastOpened: AppLastOpened,
): { apps: T[]; seen: SeenRecentApp[] } {
  const byId = new Map(recent.map((app) => [app.id, app]));
  const at = (app: T) => lastActiveMs(app, lastOpened) ?? 0;
  const tiles = new Set(
    seen
      .filter((entry) => entry.shown)
      .slice(0, RECENT_APPS_VISIBLE)
      .map((entry) => entry.id),
  );
  const moved: SeenRecentApp[] = [];
  const kept: SeenRecentApp[] = [];
  for (const entry of seen) {
    const app = byId.get(entry.id);
    if (app === undefined) {
      kept.push({ ...entry, shown: false });
      continue;
    }
    const appAt = at(app);
    if (tiles.has(entry.id)) kept.push({ id: entry.id, at: appAt, shown: true });
    else if (appAt > entry.at) moved.push({ id: entry.id, at: appAt, shown: true });
    else kept.push({ ...entry, shown: true });
  }
  moved.sort((x, y) => y.at - x.at);
  const nextSeen = [...moved, ...kept];
  const seenIds = new Set(nextSeen.map((entry) => entry.id));
  for (const app of recent) {
    if (seenIds.has(app.id)) continue;
    const appAt = at(app);
    const before = nextSeen.findIndex((entry) => {
      const other = byId.get(entry.id);
      return other !== undefined && at(other) < appAt;
    });
    nextSeen.splice(before === -1 ? nextSeen.length : before, 0, {
      id: app.id,
      at: appAt,
      shown: true,
    });
    seenIds.add(app.id);
  }
  return { apps: nextSeen.flatMap((entry) => byId.get(entry.id) ?? []), seen: nextSeen };
}
