// Marketplaces: `directory` / `index` / `zip` / `url` sources, digest
// verification, and the winget-style store projection over all of them.
//
// Mirrors the Rust market face (doc `05` §4.6, doc `53`) closely enough that a
// client cannot tell which host answered: same entry shape, same
// `resolved_revision` semantics, same refusal on a digest mismatch — a market
// that cannot be verified is not a market we project entries from.

import { execFile as execFileCallback } from "node:child_process";
import { createHash } from "node:crypto";
import { promises as fs } from "node:fs";
import { existsSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";

import { unzipTo } from "./zip.mjs";

const execFileAsync = promisify(execFileCallback);

const MANIFEST_NAMES = ["store.json", "index.json", "market.json"];

/**
 * The category dictionary a market root ships (doc `30` §6.1 / doc `43` §3.3).
 *
 * Two shapes, in the same precedence the Rust host uses:
 *
 * 1. `manifest.json` — an experts market's top-level `categories[]`, each
 *    `{id, name: {en, zh}, description: {en, zh}}`.
 * 2. `categories.json` — an index market's taxonomy, `{taxonomy: [{id, zh,
 *    en, description_zh?, description_en?}]}`.
 *
 * Deliberately **not** merged across markets: a dictionary belongs to the
 * market that wrote it, and two vocabularies that share an id with different
 * names would make the filter bar lie. The union is the caller's job.
 *
 * A missing or malformed file is an empty dictionary, never an error — the raw
 * `category_id` on an entry stays honest whether or not anything resolves it.
 */
async function readCategoryDictionary(root) {
  const readJson = async (file) => {
    try {
      return JSON.parse(await fs.readFile(file, "utf8"));
    } catch {
      return null;
    }
  };

  const localized = (value) => {
    if (!value) return null;
    if (typeof value === "string") return { zh: value, en: null };
    const zh = typeof value.zh === "string" ? value.zh : null;
    const en = typeof value.en === "string" ? value.en : null;
    return zh || en ? { zh, en } : null;
  };

  for (const candidate of [path.join(root, "manifest.json"), path.join(root, "categories.json")]) {
    if (!existsSync(candidate)) continue;
    const raw = await readJson(candidate);
    if (!raw) continue;
    const rows = Array.isArray(raw) ? raw : (raw.categories ?? raw.taxonomy ?? []);
    const items = [];
    for (const row of rows) {
      const id = row?.id ?? row?.categoryId ?? row?.category_id;
      if (!id) continue;
      const name = localized(row.name) ?? {
        zh: typeof row.zh === "string" ? row.zh : null,
        en: typeof row.en === "string" ? row.en : null,
      };
      if (!name.zh && !name.en) continue;
      const description =
        localized(row.description) ??
        (typeof row.description_zh === "string" || typeof row.description_en === "string"
          ? { zh: row.description_zh ?? null, en: row.description_en ?? null }
          : null);
      items.push({ id: String(id), name, ...(description ? { description } : {}) });
    }
    if (items.length) return items;
  }
  return [];
}

/** The market-level tag vocabulary (`marketplace.json` top-level `tags_*`). */
async function readMarketplaceTags(root) {
  const file = path.join(root, ".codebuddy-skill", "marketplace.json");
  if (!existsSync(file)) return [];
  let raw;
  try {
    raw = JSON.parse(await fs.readFile(file, "utf8"));
  } catch {
    return [];
  }
  const zh = Array.isArray(raw?.tags_zh) ? raw.tags_zh : [];
  const en = Array.isArray(raw?.tags_en) ? raw.tags_en : [];
  const out = [];
  for (let i = 0; i < Math.max(zh.length, en.length); i++) {
    const pair = { zh: zh[i] ?? null, en: en[i] ?? null };
    // Only fully paired rows travel: an unmatched locale renders a half label
    // in a filter list (doc `43` §3.1).
    if (pair.zh && pair.en) out.push(pair);
  }
  return out;
}

export class Markets {
  constructor(store, { assetBase = "http" } = {}) {
    this.store = store;
    this.assetBase = assetBase;
    this.state = store.state.marketplaces ?? (store.state.marketplaces = {});
  }

  list() {
    return Object.values(this.state).map(summary);
  }

  /** Sweep policy. This host never sweeps; the cadence is recorded, not run. */
  settings() {
    const policy = this.store.state.marketSettings ?? {
      auto_update_interval_hours: null,
      entry_auto_update_kinds: ["agent", "team", "skill"],
    };
    return policy;
  }

  /** `0` is the wire spelling for "off"; it reads back as `null`. */
  async patchSettings(patch) {
    const current = this.settings();
    const next = {
      auto_update_interval_hours:
        patch?.auto_update_interval_hours === undefined
          ? current.auto_update_interval_hours
          : patch.auto_update_interval_hours === 0
            ? null
            : patch.auto_update_interval_hours,
      entry_auto_update_kinds: patch?.entry_auto_update_kinds ?? current.entry_auto_update_kinds,
    };
    this.store.state.marketSettings = next;
    await this.store.save();
    return next;
  }

  async setAutoUpdate(marketplaceId, enabled) {
    const record = this.state[marketplaceId];
    if (!record) return null;
    record.auto_update = Boolean(enabled);
    await this.store.save();
    return summary(record);
  }

  /**
   * URL for one entry asset.
   *
   * Over HTTP it is the route this host serves. An in-memory host has no server,
   * so it publishes an absolute `file://` URL instead — absolute on purpose, so
   * a client resolves it without needing the host's base URL.
   */
  assetUrl(marketplaceId, entryName, relPath, entryDir) {
    if (this.assetBase === "file") {
      return pathToFileURL(path.join(entryDir, relPath)).toString();
    }
    return `/api/app-server/store/${marketplaceId}/entries/${entryName}/assets/${relPath}`;
  }

  /** What version the market currently advertises for an entry. */
  entryVersion(marketplaceId, entryName) {
    const entry = this.state[marketplaceId]?.entries.find((candidate) => candidate.name === entryName);
    return entry?.version ?? null;
  }

  get(marketplaceId) {
    const record = this.state[marketplaceId];
    if (!record) return null;
    return { ...summary(record), entries: record.entries.map((entry) => decorateEntry(this, record, entry)) };
  }

  async add({ name, source_kind: sourceKind, source, digest = null }) {
    if (!source) throw new Error("source is required");
    const kind = sourceKind ?? "directory";
    if (!["directory", "index", "zip", "url", "github", "git"].includes(kind)) {
      throw new Error(`unsupported marketplace source kind: ${kind}`);
    }
    // A git source is either a clone URL or a path git can clone from (local
    // repositories are legitimate, and they are what the tests use).
    if (kind === "git" && !/^((https?|ssh|file):\/\/|git@)/i.test(source) && !existsSync(source)) {
      throw new Error(`git source must be a clone URL or an existing path: ${source}`);
    }
    const marketplaceId = slug(name ?? path.basename(source, path.extname(source)) ?? "market");
    if (this.state[marketplaceId]) throw new Error(`marketplace ${marketplaceId} already exists`);

    const record = {
      marketplace_id: marketplaceId,
      name: name ?? marketplaceId,
      source_kind: kind,
      source,
      auto_update: false,
      enabled: true,
      declared_digest: digest,
      added_at: Date.now(),
      entries: [],
      resolved_revision: null,
      last_checked_at: null,
      version: null,
      description: null,
    };
    this.state[marketplaceId] = record;
    await this.refresh(marketplaceId);
    return summary(this.state[marketplaceId]);
  }

  async refresh(marketplaceId) {
    const record = this.state[marketplaceId];
    if (!record) throw new Error(`marketplace ${marketplaceId} not found`);

    const previous = record.resolved_revision;
    const warnings = [];

    switch (record.source_kind) {
      case "directory":
        await this._refreshDirectory(record, warnings);
        break;
      case "index":
        await this._refreshIndex(record, warnings);
        break;
      case "url":
        await this._refreshIndex(record, warnings, { remote: true });
        break;
      case "zip":
        await this._refreshZip(record, warnings);
        break;
      case "github":
        await this._refreshGithub(record, warnings);
        break;
      case "git":
        await this._refreshGit(record, warnings);
        break;
      default:
        throw new Error(`unsupported marketplace source kind: ${record.source_kind}`);
    }

    record.last_checked_at = Date.now();
    await this.store.save();
    return {
      marketplace_id: marketplaceId,
      changed: previous !== record.resolved_revision,
      resolved_revision: record.resolved_revision,
      entry_count: record.entries.length,
      warnings,
    };
  }

  async remove(marketplaceId) {
    if (!this.state[marketplaceId]) throw new Error(`marketplace ${marketplaceId} not found`);
    const snapshots = Object.values(this.store.state.installs)
      .filter((install) => install.marketplace_id === marketplaceId)
      .map((install) => install.snapshot_id);
    const uninstalled = [];
    for (const snapshotId of snapshots) {
      const install = this.store.state.installs[snapshotId];
      for (const skill of install.skills ?? []) {
        await fs.rm(path.join(this.store.dataDir, skill.path), { recursive: true, force: true });
        uninstalled.push(skill.id);
      }
      delete this.store.state.installs[snapshotId];
    }
    delete this.state[marketplaceId];
    await this.store.save();
    return { marketplace_id: marketplaceId, snapshots, uninstalled_components: uninstalled, warnings: [] };
  }

  /** Resolve one entry to a directory on disk (unpacking the archive if needed). */
  async resolveEntryDir(marketplaceId, entryName) {
    const record = this.state[marketplaceId];
    if (!record) return null;
    const entry = record.entries.find((candidate) => candidate.name === entryName);
    if (!entry) return null;
    return entry.local_path;
  }

  /** Winget-style projection across every enabled marketplace. */
  storeItems() {
    const items = [];
    for (const record of Object.values(this.state)) {
      if (!record.enabled) continue;
      // `category_id` is the raw reference; `category` is the dictionary join,
      // done here so the row carries what the Rust host's `store/list` carries
      // (`43` D1 / doc `44` D4). A miss is `null`, never guessed from the id.
      const dictionary = new Map((record.categories ?? []).map((row) => [row.id, row]));
      for (const entry of record.entries) {
        const categoryId = entry.category_id ?? null;
        const install = Object.values(this.store.state.installs).find(
          (candidate) => candidate.marketplace_id === record.marketplace_id && candidate.entry_name === entry.name,
        );
        items.push({
          id: `${record.marketplace_id}/${entry.name}`,
          marketplace_id: record.marketplace_id,
          marketplace_name: record.name,
          entry_name: entry.name,
          kind: entry.kind,
          name: entry.display_name ?? entry.name,
          description: entry.description ?? null,
          version: entry.version ?? "0.0.0",
          source_kind: record.source_kind,
          available: !entry.blocked_reason,
          unavailable_reason: entry.blocked_reason ?? null,
          installed: Boolean(install),
          update_available: false,
          snapshot_id: install?.snapshot_id ?? null,
          installed_version: install ? (this.store.state.snapshots[install.snapshot_id]?.version ?? null) : null,
          blocked_reason: entry.blocked_reason ?? null,
          required_connectors: [],
          category_id: categoryId,
          category: categoryId ? (dictionary.get(categoryId) ?? null) : null,
          tags: entry.tags ?? null,
          avatar_url: entry.avatar_path
            ? this.assetUrl(record.marketplace_id, entry.name, entry.avatar_path, entry.local_path)
            : null,
          items: [],
        });
      }
    }
    return items;
  }

  // -- sources ---------------------------------------------------------------

  async _refreshDirectory(record, warnings) {
    const root = path.resolve(record.source);
    const stat = await fs.stat(root);
    if (!stat.isDirectory()) throw new Error(`marketplace source is not a directory: ${root}`);

    const manifest = await readManifest(root);
    if (manifest) {
      record.version = manifest.version ?? null;
      record.description = manifest.description ?? null;
      record.entries = await Promise.all(
        (manifest.entries ?? []).map((entry) => resolveManifestEntry(root, entry)),
      );
    } else {
      record.entries = await probeDirectory(root);
      if (record.entries.length === 0) warnings.push(`no entries found under ${root}`);
    }
    // The dictionary and the tag vocabulary belong to the market root, not to
    // one entry: read them once per refresh so `store/categories` never has to
    // re-walk a tree it already has (`43` §3.3 — the Rust host memoizes the
    // same two files on their file stamps).
    record.categories = await readCategoryDictionary(root);
    record.marketplace_tags = await readMarketplaceTags(root);
    record.resolved_revision = `dir:${digestOfEntries(record.entries)}`;
  }

  async _refreshIndex(record, warnings, { remote = false } = {}) {
    const base = remote ? null : path.dirname(path.resolve(record.source));
    const text = await readSource(record.source, remote);
    const manifest = JSON.parse(text);
    record.version = manifest.version ?? null;
    record.description = manifest.description ?? null;

    const entries = [];
    for (const entry of manifest.entries ?? []) {
      const resolved = { ...entry };
      if (entry.digest) {
        const target = remote ? entry.source : path.resolve(base, entry.source);
        const actual = await digestSource(target, remote);
        if (!digestMatches(entry.digest, actual)) {
          warnings.push(`digest mismatch for ${entry.name}: declared ${entry.digest}, got ${actual}`);
          entries.push({
            ...emptyEntry(entry.name),
            kind: entry.kind ?? "agent",
            blocked_reason: "digest_mismatch",
          });
          continue;
        }
        resolved.verified_digest = actual;
      }
      entries.push(await resolveManifestEntry(remote ? null : base, resolved));
    }
    record.entries = entries;
    record.resolved_revision = `index:${sha256(Buffer.from(text))}`;
  }

  async _refreshZip(record, warnings) {
    const archivePath = path.resolve(record.source);
    const buffer = await fs.readFile(archivePath);
    const archiveDigest = sha256(buffer);
    if (record.declared_digest && !digestMatches(record.declared_digest, archiveDigest)) {
      throw new Error(
        `digest mismatch for archive ${record.name}: declared ${record.declared_digest}, got sha256:${archiveDigest}`,
      );
    }

    const liveDir = path.join(this.store.dataDir, "markets", record.marketplace_id, "live");
    await fs.rm(liveDir, { recursive: true, force: true });
    await fs.mkdir(liveDir, { recursive: true });
    await unzipTo(buffer, liveDir);

    const manifest = await readManifest(liveDir);
    if (manifest) {
      record.version = manifest.version ?? null;
      record.description = manifest.description ?? null;
      record.entries = await Promise.all(
        (manifest.entries ?? []).map((entry) => resolveManifestEntry(liveDir, entry)),
      );
    } else {
      record.entries = await probeDirectory(liveDir);
    }
    record.categories = await readCategoryDictionary(liveDir);
    record.marketplace_tags = await readMarketplaceTags(liveDir);
    record.resolved_revision = `zip:sha256:${archiveDigest}`;
  }

  /**
   * `owner/repo` (or a github URL, optionally `/tree/<ref>`): fetch the source
   * archive from codeload, verify it when a digest was declared, unpack, probe.
   */
  async _refreshGithub(record, warnings) {
    const { owner, repo, ref } = parseGithubSource(record.source);
    const url = `https://codeload.github.com/${owner}/${repo}/zip/${encodeURIComponent(ref || "HEAD")}`;
    const response = await fetch(url);
    if (!response.ok) throw new Error(`failed to download ${owner}/${repo}: ${response.status}`);
    const buffer = Buffer.from(await response.arrayBuffer());
    const digest = sha256(buffer);
    if (record.declared_digest && !digestMatches(record.declared_digest, digest)) {
      throw new Error(
        `digest mismatch for ${owner}/${repo}: declared ${record.declared_digest}, got sha256:${digest}`,
      );
    }

    const liveDir = path.join(this.store.dataDir, "markets", record.marketplace_id, "live");
    await fs.rm(liveDir, { recursive: true, force: true });
    await fs.mkdir(liveDir, { recursive: true });
    await unzipTo(buffer, liveDir);

    // GitHub archives wrap everything in `<repo>-<ref>/`; probe inside it when
    // the root itself carries no market layout.
    const root = (await probeDirectory(liveDir)).length > 0 ? liveDir : await firstSubdirectory(liveDir);
    const probeRoot = root ?? liveDir;
    const manifest = await readManifest(probeRoot);
    if (manifest) {
      record.version = manifest.version ?? null;
      record.description = manifest.description ?? null;
      record.entries = await Promise.all(
        (manifest.entries ?? []).map((entry) => resolveManifestEntry(probeRoot, entry)),
      );
    } else {
      record.entries = await probeDirectory(probeRoot);
      if (record.entries.length === 0) warnings.push(`no entries found in ${owner}/${repo}`);
    }
    record.categories = await readCategoryDictionary(probeRoot);
    record.marketplace_tags = await readMarketplaceTags(probeRoot);
    record.resolved_revision = `github:${owner}/${repo}@${ref || "HEAD"}:sha256:${digest}`;
  }

  /** `git`: shallow clone with the system git, then probe. */
  async _refreshGit(record, warnings) {
    const [url, ref] = String(record.source).split("#");
    const liveDir = path.join(this.store.dataDir, "markets", record.marketplace_id, "live");
    await fs.rm(liveDir, { recursive: true, force: true });
    await fs.mkdir(path.dirname(liveDir), { recursive: true });

    const args = ["clone", "--depth", "1"];
    if (ref) args.push("--branch", ref);
    args.push(url, liveDir);
    try {
      await execFileAsync(process.env.GIT_BIN ?? "git", args, { timeout: 120_000 });
    } catch (error) {
      throw new Error(`git clone failed for ${url}: ${error?.message ?? error}`);
    }
    const head = (
      await execFileAsync(process.env.GIT_BIN ?? "git", ["-C", liveDir, "rev-parse", "HEAD"])
    ).stdout.trim();

    const manifest = await readManifest(liveDir);
    if (manifest) {
      record.version = manifest.version ?? null;
      record.description = manifest.description ?? null;
      record.entries = await Promise.all(
        (manifest.entries ?? []).map((entry) => resolveManifestEntry(liveDir, entry)),
      );
    } else {
      record.entries = await probeDirectory(liveDir);
      if (record.entries.length === 0) warnings.push(`no entries found in ${url}`);
    }
    record.categories = await readCategoryDictionary(liveDir);
    record.marketplace_tags = await readMarketplaceTags(liveDir);
    // `resolved_revision` is the commit, so a client can tell whether the market
    // actually moved (same contract as the Rust `git` source).
    record.resolved_revision = `git:${head}`;
  }
}

/** `owner/repo`, `https://github.com/owner/repo[/tree/<ref>]`, optional `#ref`. */
export function parseGithubSource(source) {
  const raw = String(source).trim().replace(/^github:/i, "").replace(/\.git$/, "");
  const hashRef = raw.includes("#") ? raw.split("#")[1] : null;
  const withoutHash = raw.split("#")[0];

  const url = withoutHash.match(/^(?:https?:\/\/)?(?:www\.)?github\.com\/([^/]+)\/([^/]+)(?:\/tree\/([^/]+))?/i);
  if (url) {
    return { owner: url[1], repo: url[2], ref: url[3] ?? hashRef ?? null };
  }
  const short = withoutHash.match(/^([^/]+)\/([^/]+)$/);
  if (short) return { owner: short[1], repo: short[2], ref: hashRef ?? null };
  throw new Error(`not a github source: ${source}`);
}

async function firstSubdirectory(dir) {
  for (const dirent of await fs.readdir(dir, { withFileTypes: true })) {
    if (dirent.isDirectory()) return path.join(dir, dirent.name);
  }
  return null;
}

function summary(record) {
  return {
    marketplace_id: record.marketplace_id,
    name: record.name,
    description: record.description ?? null,
    source_kind: record.source_kind,
    version: record.version ?? null,
    auto_update: record.auto_update,
    enabled: record.enabled,
    entry_count: record.entries.length,
    added_at: record.added_at,
    resolved_revision: record.resolved_revision,
    last_checked_at: record.last_checked_at,
  };
}

function decorateEntry(markets, record, entry) {
  const install = Object.values(markets.store.state.installs).find(
    (candidate) => candidate.marketplace_id === record.marketplace_id && candidate.entry_name === entry.name,
  );
  return {
    name: entry.name,
    source_kind: record.source_kind,
    source: entry.source ?? "",
    version: entry.version ?? null,
    description: entry.description ?? null,
    keywords: entry.keywords ?? [],
    category: entry.category ?? null,
    localized: entry.localized ?? null,
    strict: entry.strict ?? null,
    blocked_reason: entry.blocked_reason ?? null,
    snapshot: install
      ? {
          snapshot_id: install.snapshot_id,
          name: markets.store.state.snapshots[install.snapshot_id]?.name ?? entry.name,
          version: markets.store.state.snapshots[install.snapshot_id]?.version ?? "0.0.0",
          status: "installed",
          component_count: (install.skills?.length ?? 0) + (install.personas?.length ?? 0),
          installed_count: (install.skills?.length ?? 0) + (install.personas?.length ?? 0),
          imported_at: Date.parse(install.installed_at ?? new Date().toISOString()),
        }
      : null,
  };
}

function emptyEntry(name) {
  return { name, kind: "agent", version: null, description: null, keywords: [], category: null };
}

async function readManifest(dir) {
  for (const candidate of MANIFEST_NAMES) {
    const file = path.join(dir, candidate);
    if (existsSync(file)) return JSON.parse(await fs.readFile(file, "utf8"));
  }
  return null;
}

async function resolveManifestEntry(base, entry) {
  const localPath = base ? path.resolve(base, entry.source ?? entry.name) : entry.source;
  const packFile = localPath ? path.join(localPath, "expert-pack.json") : null;
  const pluginFile = localPath ? path.join(localPath, ".codebuddy-plugin", "plugin.json") : null;
  let pack = {};
  if (packFile && existsSync(packFile)) pack = JSON.parse(await fs.readFile(packFile, "utf8"));
  else if (pluginFile && existsSync(pluginFile)) pack = JSON.parse(await fs.readFile(pluginFile, "utf8"));

  // A declared avatar is only surfaced when the file is really there: an item
  // must never point at bytes the host cannot serve (doc `51` INV-2).
  const declaredAvatar = typeof pack.avatar === "string" ? pack.avatar : null;
  const avatarPath =
    declaredAvatar && localPath && existsSync(path.join(localPath, declaredAvatar)) ? declaredAvatar : null;

  // `category_id` is the raw reference a classification travels as; `category`
  // is the same reference when an older manifest spells it as an object. The
  // manifest row wins over the pack — the market decides what an entry is, the
  // pack only describes itself.
  const categoryId =
    (typeof entry.category_id === "string" && entry.category_id) ||
    (typeof pack.category_id === "string" && pack.category_id) ||
    null;

  return {
    avatar_path: avatarPath,
    name: entry.name,
    kind: entry.kind ?? pack.kind ?? "agent",
    version: entry.version ?? pack.version ?? null,
    description: entry.description ?? pack.description ?? null,
    keywords: entry.keywords ?? [],
    category: entry.category ?? null,
    ...(categoryId ? { category_id: categoryId } : {}),
    localized: entry.localized ?? null,
    strict: entry.strict ?? null,
    blocked_reason: entry.blocked_reason ?? null,
    local_path: localPath,
    verified_digest: entry.verified_digest ?? null,
  };
}

/**
 * Probe a directory market, in the same order as the Rust `probe_directory`
 * (doc `05` §4.6): connector market → skill market → plugin market → plugin
 * root → CLI connector → plugin collection. A plain directory of packs is the
 * Node host's own fallback (it is a superset: the Rust host refuses those).
 */
export async function probeDirectory(root) {
  const has = (rel) => existsSync(path.join(root, rel));

  if (has(".codebuddy-connector/connectors.json")) {
    const manifest = JSON.parse(await fs.readFile(path.join(root, ".codebuddy-connector/connectors.json"), "utf8"));
    const rows = manifest.connectors ?? manifest.entries ?? manifest;
    return asList(rows).map((row) => ({
      ...emptyEntry(row.name ?? row.id),
      kind: "connector",
      description: row.description ?? null,
      // An index row may carry the category itself (the `index` market shape,
      // see `_refreshIndex`): keep it, so the connector's classification is the
      // market's own rather than something this host invented.
      ...(row.category_id ? { category_id: row.category_id } : {}),
      local_path: path.join(root, ".codebuddy-connector", row.path ?? ""),
    }));
  }

  if (has(".codebuddy-skill/marketplace.json")) {
    const manifest = JSON.parse(await fs.readFile(path.join(root, ".codebuddy-skill/marketplace.json"), "utf8"));
    return asList(manifest.skills ?? manifest.entries ?? manifest).map((row) => ({
      ...emptyEntry(row.name ?? row.id),
      kind: "skill",
      version: row.version ?? null,
      description: row.description ?? null,
      local_path: path.join(root, ".codebuddy-skill", row.path ?? row.name ?? row.id ?? ""),
    }));
  }

  if (has(".codebuddy-plugin/marketplace.json")) {
    const manifest = JSON.parse(await fs.readFile(path.join(root, ".codebuddy-plugin/marketplace.json"), "utf8"));
    const entries = [];
    for (const row of asList(manifest.plugins ?? manifest.entries ?? [])) {
      const name = row.name ?? row.id;
      const source = (row.source ?? `./plugins/${name}`).replace(/^\.\//, "");
      const localPath = path.resolve(root, source);
      const pluginFile = path.join(localPath, ".codebuddy-plugin", "plugin.json");
      const plugin = existsSync(pluginFile) ? JSON.parse(await fs.readFile(pluginFile, "utf8")) : null;
      const declaredAvatar = typeof plugin?.avatar === "string" ? plugin.avatar : null;
      entries.push({
        ...emptyEntry(name),
        kind: row.kind ?? plugin?.kind ?? "agent",
        version: row.version ?? plugin?.version ?? null,
        description: row.description ?? plugin?.description ?? null,
        keywords: row.keywords ?? [],
        category: row.category ?? null,
        strict: row.strict ?? null,
        avatar_path:
          declaredAvatar && existsSync(path.join(localPath, declaredAvatar)) ? declaredAvatar : null,
        // `strict` + no plugin.json blocks the install but stays visible, so the
        // market can explain itself (doc `02` §11.1).
        blocked_reason: row.strict && !plugin ? "plugin_manifest_missing" : null,
        local_path: localPath,
      });
    }
    return entries;
  }

  if (has(".codebuddy-plugin/plugin.json") || has("cli.json")) {
    return [await resolveManifestEntry(path.dirname(root), { name: path.basename(root), source: path.basename(root) })];
  }

  const collection = [];
  for (const dirent of await fs.readdir(root, { withFileTypes: true })) {
    if (!dirent.isDirectory()) continue;
    if (existsSync(path.join(root, dirent.name, ".codebuddy-plugin", "plugin.json"))) {
      collection.push(await resolveManifestEntry(root, { name: dirent.name, source: dirent.name }));
    }
  }
  if (collection.length > 0) return collection;

  // Node extension: a bare directory of expert packs.
  const entries = [];
  for (const dirent of await fs.readdir(root, { withFileTypes: true })) {
    if (!dirent.isDirectory()) continue;
    if (MANIFEST_NAMES.includes(dirent.name)) continue;
    const dir = path.join(root, dirent.name);
    const isPack =
      existsSync(path.join(dir, "expert-pack.json")) ||
      existsSync(path.join(dir, "skills")) ||
      existsSync(path.join(dir, "agents")) ||
      existsSync(path.join(dir, "experts"));
    if (!isPack) continue;
    entries.push(await resolveManifestEntry(root, { name: dirent.name, source: dirent.name }));
  }
  return entries;
}

function asList(value) {
  if (Array.isArray(value)) return value;
  if (value && typeof value === "object") return Object.entries(value).map(([name, row]) => ({ name, ...row }));
  return [];
}

async function readSource(source, remote) {
  if (remote || /^https?:\/\//i.test(source)) {
    const response = await fetch(source);
    if (!response.ok) throw new Error(`failed to fetch ${source}: ${response.status}`);
    return response.text();
  }
  return fs.readFile(path.resolve(source), "utf8");
}

async function digestSource(target, remote) {
  if (remote || /^https?:\/\//i.test(target)) {
    const response = await fetch(target);
    if (!response.ok) throw new Error(`failed to fetch ${target}: ${response.status}`);
    return sha256(Buffer.from(await response.arrayBuffer()));
  }
  return digestDirectory(path.resolve(target));
}

export async function digestDirectory(root) {
  // Same rule as `nomifun-importer::digest::tree_digest` so a digest produced
  // here can be compared with one produced by the Rust host.
  const hash = createHash("sha256");
  for (const rel of await walkFiles(root)) {
    const data = await fs.readFile(path.join(root, rel));
    hash.update(rel);
    hash.update("\n");
    hash.update(createHash("sha256").update(data).digest("hex"));
    hash.update("\n");
  }
  return hash.digest("hex");
}

async function walkFiles(root, prefix = "") {
  const out = [];
  for (const dirent of await fs.readdir(root, { withFileTypes: true })) {
    const rel = prefix ? path.posix.join(prefix, dirent.name) : dirent.name;
    if (dirent.isDirectory()) out.push(...(await walkFiles(path.join(root, dirent.name), rel)));
    else out.push(rel);
  }
  return out.sort();
}

export function digestText(text) {
  return `sha256:${sha256(Buffer.from(text))}`;
}

/** Accepts `sha256:<hex>`, bare `<hex>`; compares case-insensitively. */
export function digestMatches(declared, actual) {
  if (!declared) return true;
  const normalise = (value) => String(value).trim().toLowerCase().replace(/^sha256:/, "");
  return normalise(declared) === normalise(actual);
}

function digestOfEntries(entries) {
  return sha256(Buffer.from(entries.map((entry) => `${entry.name}@${entry.version ?? ""}`).join("\n")));
}

function sha256(buffer) {
  return createHash("sha256").update(buffer).digest("hex");
}

function sha256Hex(value) {
  return `sha256:${value}`;
}

function slug(value) {
  return String(value)
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "") || "market";
}
