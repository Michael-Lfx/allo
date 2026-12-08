// Data-dir state for the Node host.
//
// Layout (POSIX-relative to the data dir):
//   store/snapshots/<snapshot_id>/…   immutable snapshot tree (the one byte source)
//   skills/<skill_dir>/…              instalments: hard links into the snapshot, 0 extra bytes
//   runtime-state.json                snapshots + installs + connectors bookkeeping
//
// The Rust host keeps this in SQLite; the SDK never shares that database with
// the desktop app (it owns a temp data dir and deletes it on close, doc `53`
// §1), so a JSON index is enough here — but the *file layout* stays compatible
// because callers' own agents read the snapshot tree in place.

import { createHash } from "node:crypto";
import { promises as fs } from "node:fs";
import { existsSync } from "node:fs";
import path from "node:path";

const STATE_FILE = "runtime-state.json";
const SNAPSHOTS_DIR = path.join("store", "snapshots");
const SKILLS_DIR = "skills";

export class Store {
  constructor(dataDir) {
    this.dataDir = path.resolve(dataDir);
    this.state = { snapshots: {}, installs: {}, connectors: {} };
  }

  async load() {
    await fs.mkdir(this.dataDir, { recursive: true });
    const file = path.join(this.dataDir, STATE_FILE);
    if (existsSync(file)) {
      const raw = await fs.readFile(file, "utf8");
      const parsed = JSON.parse(raw);
      this.state = {
        snapshots: parsed.snapshots ?? {},
        installs: parsed.installs ?? {},
        connectors: parsed.connectors ?? {},
      };
    }
    return this;
  }

  async save() {
    const file = path.join(this.dataDir, STATE_FILE);
    await fs.writeFile(file, JSON.stringify(this.state, null, 2), "utf8");
  }

  snapshotRoot(snapshotId) {
    return path.join(this.dataDir, SNAPSHOTS_DIR, snapshotId);
  }

  /** Import a local pack directory into an immutable snapshot. */
  async importDirectory(sourceDir) {
    const src = path.resolve(sourceDir);
    const stat = await fs.stat(src);
    if (!stat.isDirectory()) throw new Error(`not a directory: ${src}`);

    // Version/name come from the expert-pack manifest when present, else from
    // the CodeBuddy plugin manifest — a plugin pack carries them there.
    const packPath = path.join(src, "expert-pack.json");
    const pluginPath = path.join(src, ".codebuddy-plugin", "plugin.json");
    const pack = existsSync(packPath)
      ? JSON.parse(await fs.readFile(packPath, "utf8"))
      : existsSync(pluginPath)
        ? JSON.parse(await fs.readFile(pluginPath, "utf8"))
        : {};

    const snapshotId = `snap-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
    const root = this.snapshotRoot(snapshotId);
    await copyTree(src, root, { exclude: new Set(["node_modules", ".git"]) });

    const files = await listFiles(root);
    this.state.snapshots[snapshotId] = {
      id: snapshotId,
      name: pack.name ?? path.basename(src),
      version: pack.version ?? "0.0.0",
      // A directory with no manifest declares no format, so the snapshot is
      // labelled with the one this host writes today (`export.mjs`).
      pack_format: pack.pack_format ?? 5,
      imported_at: new Date().toISOString(),
      content_digest: await digestTree(root, files),
    };
    await this.save();
    return { snapshot_id: snapshotId, name: this.state.snapshots[snapshotId].name, version: this.state.snapshots[snapshotId].version };
  }

  /**
   * Install a snapshot's components.
   *
   * store-core semantics (doc `53` §3.4): skills land as hard links into the
   * snapshot (0 extra bytes), agents/teams are recorded as paths only and no
   * Preset is created.
   */
  async install(snapshotId, meta = {}) {
    const snapshot = this.state.snapshots[snapshotId];
    if (!snapshot) return null;
    const root = this.snapshotRoot(snapshotId);
    const components = await detectComponents(root);

    const outcomes = [];
    const skills = [];
    for (const skill of components.skills) {
      const targetRel = skill.id;
      const target = path.join(this.dataDir, SKILLS_DIR, targetRel);
      try {
        await linkTree(path.join(root, skill.path), target);
        outcomes.push({ component_id: skill.id, kind: "skill", action: "created", ok: true, code: "created" });
        skills.push({ id: skill.id, path: path.posix.join(SKILLS_DIR, targetRel), snapshot_path: skill.path });
      } catch (error) {
        outcomes.push({
          component_id: skill.id,
          kind: "skill",
          action: "failed",
          ok: false,
          code: "io_error",
          message: String(error?.message ?? error),
        });
      }
    }
    for (const agent of components.personas) {
      outcomes.push({ component_id: agent.id, kind: "agent", action: "created", ok: true, code: "no_preset" });
    }

    this.state.installs[snapshotId] = {
      snapshot_id: snapshotId,
      installed_at: new Date().toISOString(),
      skills,
      personas: components.personas,
      connectors: components.connectors,
      // Provenance for the market cascade (`market/remove`) and for install
      // state on `store/list`. Absent for a plain directory import.
      marketplace_id: meta.marketplaceId ?? null,
      entry_name: meta.entryName ?? null,
    };
    await this.save();

    return {
      snapshot_id: snapshotId,
      // `entry_name` / `marketplace_id` echo the request when the install came
      // from a market entry, exactly like the Rust host does.
      entry_name: meta.entryName ?? null,
      marketplace_id: meta.marketplaceId ?? null,
      name: snapshot.name,
      version: snapshot.version,
      installed_count: components.skills.length + components.personas.length,
      skipped: [],
      reused: [],
      warnings: [],
      errors: outcomes.filter((o) => !o.ok).map((o) => o.message ?? o.code ?? "failed"),
      outcomes,
    };
  }

  async manifest(snapshotId) {
    const snapshot = this.state.snapshots[snapshotId];
    if (!snapshot) return null;
    const root = this.snapshotRoot(snapshotId);
    if (!existsSync(root)) return null;
    const components = await detectComponents(root);
    const assets = await listAssets(root);

    return {
      snapshot_id: snapshotId,
      version: snapshot.version,
      pack_format: snapshot.pack_format,
      root,
      content_digest: snapshot.content_digest,
      personas: components.personas.map((p) => ({ id: p.id, name: p.name, path: p.path })),
      skills: components.skills.map((s) => ({ id: s.id, name: s.name, path: s.path })),
      assets,
      assets_truncated: false,
      connectors: components.connectors,
    };
  }

  installedSkills() {
    const out = [];
    for (const [snapshotId, install] of Object.entries(this.state.installs)) {
      for (const skill of install.skills ?? []) {
        out.push({ ...skill, snapshot_id: snapshotId });
      }
    }
    return out;
  }
}

/** Detect pack components: skills/, agents|experts personas. */
export async function detectComponents(root) {
  const skills = [];
  const personas = [];
  const connectors = [];

  const skillsRoot = path.join(root, "skills");
  if (existsSync(skillsRoot)) {
    for (const entry of await fs.readdir(skillsRoot, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const dirRel = path.posix.join("skills", entry.name);
      const skillFile = path.join(skillsRoot, entry.name, "SKILL.md");
      let name = entry.name;
      if (existsSync(skillFile)) {
        const head = await fs.readFile(skillFile, "utf8");
        const match = head.match(/^---\n([\s\S]*?)\n---/);
        const nameLine = match?.[1]?.match(/^name:\s*(.+)$/m);
        if (nameLine) name = nameLine[1].trim().replace(/^["']|["']$/g, "");
      }
      skills.push({ id: `skill-${entry.name}`, name, path: dirRel });
    }
  }

  // Declared personas win: the Rust importer only materialises what the package
  // declares, so inferring ahead of a declaration would disagree with it on the
  // same pack. Inference is the extension for packs that declare nothing.
  const declared = await declaredPersonas(root);
  if (declared.length > 0) personas.push(...declared);
  else {
    for (const dirName of ["agents", "experts"]) {
      const dir = path.join(root, dirName);
      if (!existsSync(dir)) continue;
      for (const entry of await fs.readdir(dir, { withFileTypes: true })) {
        if (!entry.isFile() || !entry.name.endsWith(".md")) continue;
        personas.push({
          id: `wb-${dirName}-${entry.name.replace(/\.md$/, "")}`,
          name: entry.name.replace(/\.md$/, ""),
          path: path.posix.join(dirName, entry.name),
        });
      }
    }
  }

  const packPath = path.join(root, "expert-pack.json");
  if (existsSync(packPath)) {
    const pack = JSON.parse(await fs.readFile(packPath, "utf8"));
    for (const connector of pack.connectors ?? []) {
      const component = {
        id: connector.id ?? connector.name,
        name: connector.name ?? connector.id,
        mcp_server_id: connector.mcp_server_id ?? null,
        enabled: connector.enabled !== false,
      };
      // Category metadata is the component's own declaration, carried **raw**:
      // resolving it needs `store/categories`, which only the host that owns the
      // market dictionary can do (`fp-23`, doc `50` §3.1 / doc `44`).
      //
      // Written only when the pack declares it. `undefined` (no declaration) and
      // an explicit empty list are different answers, so neither is defaulted
      // here (`50` INV-3).
      if (typeof connector.category_id === "string") component.category_id = connector.category_id;
      if (Array.isArray(connector.tags)) component.tags = connector.tags;
      connectors.push(component);
    }
  }

  return { skills, personas, connectors };
}

/**
 * Personas the package itself declares.
 *
 * `plugin.json` is the CodeBuddy layout (`agents: [{ id, name, path }]`);
 * `expert-pack.json` is the expert-pack layout (`personas` / `agents`). Both are
 * read because one snapshot can carry either.
 */
async function declaredPersonas(root) {
  const personas = [];
  for (const manifestPath of [path.join(root, ".codebuddy-plugin", "plugin.json"), path.join(root, "expert-pack.json")]) {
    if (!existsSync(manifestPath)) continue;
    const manifest = JSON.parse(await fs.readFile(manifestPath, "utf8"));
    for (const row of manifest.personas ?? manifest.agents ?? []) {
      if (typeof row === "string") {
        personas.push({ id: `wb-agents-${row.replace(/\.md$/, "")}`, name: row.replace(/\.md$/, ""), path: `agents/${row}` });
        continue;
      }
      const file = row.path ?? row.file ?? `agents/${row.id ?? row.name}.md`;
      personas.push({
        id: row.component_id ?? row.id ?? `wb-agents-${(row.name ?? row.id).replace(/\s+/g, "-")}`,
        name: row.name ?? row.id,
        path: path.posix.normalize(file),
      });
    }
  }
  return personas;
}

async function listAssets(root) {
  const assets = [];
  for (const dirName of ["avatars", "bin", "scripts"]) {
    const dir = path.join(root, dirName);
    if (!existsSync(dir)) continue;
    for (const rel of await listFiles(dir)) {
      assets.push({ path: path.posix.join(dirName, rel), kind: dirName });
    }
  }
  return assets;
}

async function listFiles(root, prefix = "") {
  const out = [];
  const entries = await fs.readdir(root, { withFileTypes: true });
  for (const entry of entries) {
    const rel = prefix ? path.posix.join(prefix, entry.name) : entry.name;
    if (entry.isDirectory()) out.push(...(await listFiles(path.join(root, entry.name), rel)));
    else out.push(rel);
  }
  return out.sort();
}

async function digestTree(root, files) {
  // Must equal `nomifun-importer::digest::tree_digest`: sorted relative path,
  // "\n", per-file sha256 hex, "\n" — bare hex, no algorithm prefix. A caller
  // that caches by digest has to see the same value from either host.
  const hash = createHash("sha256");
  for (const rel of [...files].sort()) {
    const data = await fs.readFile(path.join(root, rel));
    hash.update(rel);
    hash.update("\n");
    hash.update(createHash("sha256").update(data).digest("hex"));
    hash.update("\n");
  }
  return hash.digest("hex");
}

async function copyTree(src, dest, { exclude } = {}) {
  await fs.mkdir(dest, { recursive: true });
  for (const entry of await fs.readdir(src, { withFileTypes: true })) {
    if (exclude?.has(entry.name)) continue;
    const from = path.join(src, entry.name);
    const to = path.join(dest, entry.name);
    if (entry.isDirectory()) await copyTree(from, to, { exclude });
    else if (entry.isFile()) await fs.copyFile(from, to);
  }
}

/** Hard-link a directory tree, so instalments cost zero extra bytes. */
async function linkTree(src, dest) {
  await fs.mkdir(dest, { recursive: true });
  for (const entry of await fs.readdir(src, { withFileTypes: true })) {
    const from = path.join(src, entry.name);
    const to = path.join(dest, entry.name);
    if (entry.isDirectory()) {
      await linkTree(from, to);
      continue;
    }
    try {
      await fs.link(from, to);
    } catch {
      // Different volume, or the link exists: copy instead (still correct).
      await fs.copyFile(from, to);
    }
  }
}
