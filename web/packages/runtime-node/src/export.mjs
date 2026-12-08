// Expert-pack export (`agent/export` / `team/export`, doc 32 / doc 53 §3.5).
//
// A pack is a *definition*, never execution semantics: persona bodies verbatim,
// skills and assets by reference, provenance that doubles as a cache key. Two
// exports of one snapshot must be byte-identical, so nothing here reads a clock.

import { createHash } from "node:crypto";
import { promises as fs } from "node:fs";
import { existsSync } from "node:fs";
import path from "node:path";

/**
 * The artifact-contract version this host writes (doc `32` §4.4 — independent of
 * the wire fingerprint, which only says whether a client can talk to the host at
 * all).
 *
 * `5` adds the category metadata on `connectors[]` (`tags` / `category_id`),
 * matching the two fields `3` gave the pack itself; `4` added the per-entity
 * icons, `2` the plugin-level assets.
 */
export const PACK_FORMAT = 5;

/**
 * Build one pack from an installed snapshot.
 *
 * `agentId` selects the persona (`wb-agents-<slug>` / `wb-experts-<slug>`);
 * omitting it exports the snapshot's single persona, which is the SDK case —
 * its caller installs one entry at a time.
 */
export async function exportPack(store, { snapshotId, agentId = null } = {}) {
  const snapshot = store.state.snapshots[snapshotId];
  if (!snapshot) return null;
  const root = store.snapshotRoot(snapshotId);
  if (!existsSync(root)) return null;

  const install = store.state.installs[snapshotId];
  const personas = install?.personas ?? [];
  const persona = agentId ? personas.find((p) => p.id === agentId) : personas[0];
  if (!persona) return null;

  const packFile = path.join(root, "expert-pack.json");
  const declared = existsSync(packFile) ? JSON.parse(await fs.readFile(packFile, "utf8")) : {};

  const personaBody = await fs.readFile(path.join(root, persona.path), "utf8");
  const assets = await listAssetRefs(root);
  const skills = (install?.skills ?? []).map((skill) => ({
    id: skill.id,
    name: skill.name ?? skill.id.replace(/^skill-/, ""),
    icon: null,
  }));

  const declaredAvatar = typeof declared.avatar === "string" ? declared.avatar : null;
  const avatar =
    declaredAvatar && assets.some((asset) => asset.path === declaredAvatar) ? declaredAvatar : null;

  return {
    pack_format: PACK_FORMAT,
    kind: "agent",
    id: persona.id,
    version: snapshot.version,
    name: snapshot.name,
    display_name: null,
    description: declared.description ?? null,
    tags: null,
    category_id: declared.category ?? null,
    persona: { instructions: personaBody, memory: null, background: null },
    model: { declared: declared.model ?? null, resolved: null, effort: null, max_turns: null },
    skills,
    connectors: (install?.connectors ?? []).map((connector) => ({
      id: connector.id,
      name: connector.name,
      enabled: connector.enabled !== false,
      icon: null,
      // The connector component's own category declaration travels with the
      // pack (`pack_format 5`), raw for the same reason the pack's own
      // `category_id` is: resolving it needs `store/categories` on the
      // *consuming* host (doc `44`).
      category_id: connector.category_id ?? null,
      tags: connector.tags ?? null,
    })),
    assets,
    avatar,
    tool_policy: { tools: declared.tools ?? [], disallowed_tools: declared.disallowed_tools ?? [] },
    team: null,
    provenance: {
      source: install?.marketplace_id ?? "local",
      snapshot_id: snapshotId,
      content_digest: snapshot.content_digest,
      preset_id: null,
      preset_revision: null,
    },
    runtime_binding: { runtime: "node", portable: true },
  };
}

/** Build a team pack: the top-level roster plus fully expanded member packs. */
export async function exportTeamPack(store, { snapshotId } = {}) {
  const install = store.state.installs[snapshotId];
  const personas = install?.personas ?? [];
  if (personas.length === 0) return null;

  const members = [];
  for (const persona of personas) {
    const pack = await exportPack(store, { snapshotId, agentId: persona.id });
    if (pack) members.push(pack);
  }

  const lead = members[0];
  return {
    ...lead,
    kind: "team",
    id: `team-${store.state.snapshots[snapshotId].name}`,
    skills: [],
    team: {
      lead_agent_id: lead.id,
      member_agent_ids: members.map((member) => member.id),
      planner_policy: "sequential",
      routing_constraints: [],
      workflow_limits: {},
      team_runtime_capabilities: [],
      members,
    },
  };
}

async function listAssetRefs(root) {
  const refs = [];
  for (const dirName of ["avatars", "bin", "scripts"]) {
    const dir = path.join(root, dirName);
    if (!existsSync(dir)) continue;
    for (const rel of await walk(dir)) {
      const data = await fs.readFile(path.join(dir, rel));
      refs.push({
        path: path.posix.join(dirName, rel),
        kind: dirName === "avatars" ? "avatar" : "script",
        size: data.length,
        digest: createHash("sha256").update(data).digest("hex"),
      });
    }
  }
  return refs.sort((a, b) => a.path.localeCompare(b.path));
}

async function walk(root, prefix = "") {
  const out = [];
  for (const dirent of await fs.readdir(root, { withFileTypes: true })) {
    const rel = prefix ? path.posix.join(prefix, dirent.name) : dirent.name;
    if (dirent.isDirectory()) out.push(...(await walk(path.join(root, dirent.name), rel)));
    else out.push(rel);
  }
  return out.sort();
}
