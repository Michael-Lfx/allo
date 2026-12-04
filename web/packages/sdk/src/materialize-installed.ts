/**
 * Zero-copy materialization from an installed snapshot (docs/agent-store/53 §3.4).
 *
 * Kept separate from `export.ts` on purpose: that module moves bytes over the
 * wire for a portable artifact, this one only links bytes that are already on
 * the same disk. Both are `node:fs`-privileged SDK code, never `client` code.
 */
import {
  copyFile,
  link,
  mkdir,
  readdir,
  rm,
  writeFile,
} from "node:fs/promises";
import { dirname, join, resolve } from "node:path";

import type { ResourceManifest } from "@flowy-agent-store/protocol";

/** The one wire face {@link materializeInstalled} needs. */
export interface InstalledMaterializeDeps {
  store: { resources(snapshotId: string): Promise<ResourceManifest> };
}

export interface MaterializeInstalledOptions {
  /**
   * Hard-link files when the filesystem allows it (default `true`); each
   * failure falls back to a copy for that file. Pass `false` to force copies —
   * e.g. when the caller will edit the tree and must not modify the snapshot.
   */
  link?: boolean;
}

/**
 * Where the bytes came from, how many were shared rather than duplicated, and
 * what was placed. `linked + copied` counts files; a directory is not a file.
 */
export interface MaterializeInstalledResult {
  dir: string;
  linked: number;
  copied: number;
  skills: string[];
  personas: string[];
  assets: string[];
  assets_truncated: boolean;
}

/**
 * Materialize an **installed** snapshot into a directory without re-downloading
 * it (`store/resources`, doc `53` §3.3).
 *
 * `exportAgent` / `exportTeam` fetch every skill byte over the wire because they
 * target a portable artifact. When the caller runs on the same machine as the
 * host — which the SDK always does, it spawned that host — the installed bytes
 * are already on disk, so this function mirrors them with **hard links** and
 * reports `linked` / `copied`. The layout stays snapshot-relative
 * (`skills/<slug>/…`, `agents/*.md`, `bin/…`), plus a `resource-manifest.json`
 * so the consumer can map component ids to paths; whenever there is exactly one
 * persona it is also written as `persona.md`, matching the export layout.
 *
 * Links are safe for portability: `cp -r`, zip and `docker COPY` all
 * materialize the bytes, so only an in-place edit aliases back into the
 * snapshot. Pass `{ link: false }` when that edit is expected.
 */
export async function materializeInstalled(
  deps: InstalledMaterializeDeps,
  snapshotId: string,
  dir: string,
  options: MaterializeInstalledOptions = {},
): Promise<MaterializeInstalledResult> {
  const manifest = await deps.store.resources(snapshotId);
  const root = resolve(manifest.root);
  const target = resolve(dir);
  if (target === root) {
    throw new Error("refusing to materialize into the snapshot root itself");
  }

  const linkFiles = options.link !== false;
  const counters = { linked: 0, copied: 0 };

  await mkdir(target, { recursive: true });
  await writeFile(join(target, "resource-manifest.json"), JSON.stringify(manifest, null, 2));

  const skills: string[] = [];
  for (const skill of manifest.skills) {
    const rel = safeRelative(skill.path);
    await mirrorDirectory(join(root, rel), join(target, rel), linkFiles, counters);
    skills.push(skill.name);
  }

  const personas: string[] = [];
  for (const persona of manifest.personas) {
    const rel = safeRelative(persona.path);
    await placeFile(join(root, rel), join(target, rel), linkFiles, counters);
    personas.push(persona.id);
  }
  if (manifest.personas.length === 1) {
    const only = safeRelative(manifest.personas[0].path);
    await placeFile(join(root, only), join(target, "persona.md"), linkFiles, counters);
  }

  const assets: string[] = [];
  for (const asset of manifest.assets) {
    const rel = safeRelative(asset.path);
    await placeFile(join(root, rel), join(target, rel), linkFiles, counters);
    assets.push(asset.path);
  }

  return {
    dir: target,
    linked: counters.linked,
    copied: counters.copied,
    skills,
    personas,
    assets,
    assets_truncated: manifest.assets_truncated,
  };
}

/** Reject anything that could address outside the snapshot root. */
function safeRelative(value: string): string {
  if (!value || value.startsWith("/") || value.startsWith("\\") || value.includes(":")) {
    throw new Error(`unsafe snapshot-relative path: ${value}`);
  }
  const parts = value.replace(/\\/g, "/").split("/").filter((part) => part !== "" && part !== ".");
  if (parts.length === 0 || parts.some((part) => part === "..")) {
    throw new Error(`unsafe snapshot-relative path: ${value}`);
  }
  return join(...parts);
}

/** Recursively place `source` under `target`, refusing symlinks. */
async function mirrorDirectory(
  source: string,
  target: string,
  linkFiles: boolean,
  counters: { linked: number; copied: number },
): Promise<void> {
  await mkdir(target, { recursive: true });
  for (const entry of await readdir(source, { withFileTypes: true })) {
    const from = join(source, entry.name);
    const to = join(target, entry.name);
    if (entry.isSymbolicLink()) {
      throw new Error(`refusing to materialize a symlinked skill entry: ${from}`);
    }
    if (entry.isDirectory()) {
      await mirrorDirectory(from, to, linkFiles, counters);
    } else if (entry.isFile()) {
      await placeFile(from, to, linkFiles, counters);
    }
  }
}

/** Hard-link one file, falling back to a copy; counts what actually happened. */
async function placeFile(
  source: string,
  target: string,
  linkFiles: boolean,
  counters: { linked: number; copied: number },
): Promise<void> {
  await mkdir(dirname(target), { recursive: true });
  if (linkFiles) {
    // A link cannot overwrite; a stale copy would otherwise keep old bytes.
    await rm(target, { force: true }).catch(() => undefined);
    try {
      await link(source, target);
      counters.linked += 1;
      return;
    } catch {
      // Cross-volume, non-NTFS or permission-denied: copy instead.
    }
  }
  await copyFile(source, target);
  counters.copied += 1;
}
