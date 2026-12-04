// Market + export smoke: directory source, zip source with digest verification,
// store projection, install-entry cascade and deterministic expert packs.

import { createHash } from "node:crypto";
import { promises as fs } from "node:fs";
import os from "node:os";
import path from "node:path";

import { createHost } from "../src/host.mjs";
import { writeZip } from "../src/zip.mjs";

let nextId = 1;
function rpc(socket, method, params) {
  const id = `k${nextId++}`;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`${method}: timeout`)), 15_000);
    const onMessage = (event) => {
      let payload;
      try {
        payload = JSON.parse(event.data);
      } catch {
        return;
      }
      if (payload.id !== id) return;
      clearTimeout(timer);
      socket.removeEventListener("message", onMessage);
      resolve(payload);
    };
    socket.addEventListener("message", onMessage);
    socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params: params ?? {} }));
  });
}

const check = (label, condition, detail) => {
  if (!condition) {
    console.error(`FAIL ${label}${detail ? `: ${detail}` : ""}`);
    process.exitCode = 1;
  } else {
    console.log(`ok   ${label}`);
  }
};

const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-market-"));

// ---- fixture: a directory market with two entries ---------------------------
const marketDir = path.join(workspace, "market");
await fs.mkdir(path.join(marketDir, "team-a", "agents"), { recursive: true });
await fs.mkdir(path.join(marketDir, "team-a", "skills", "hello"), { recursive: true });
await fs.writeFile(
  path.join(marketDir, "team-a", "expert-pack.json"),
  JSON.stringify({ name: "team-a", version: "2.0.0", pack_format: 4, description: "a demo team" }),
);
await fs.writeFile(path.join(marketDir, "team-a", "agents", "lead.md"), "You lead the team.\n");
await fs.writeFile(path.join(marketDir, "team-a", "agents", "writer.md"), "You write.\n");
await fs.writeFile(path.join(marketDir, "team-a", "skills", "hello", "SKILL.md"), "---\nname: hello\n---\n");

await fs.mkdir(path.join(marketDir, "solo", "agents"), { recursive: true });
await fs.writeFile(
  path.join(marketDir, "solo", "expert-pack.json"),
  JSON.stringify({ name: "solo", version: "1.0.0", pack_format: 4 }),
);
await fs.writeFile(path.join(marketDir, "solo", "agents", "solo.md"), "You are solo.\n");

// ---- fixture: a zip market --------------------------------------------------
const zipEntries = [
  { path: "store.json", data: JSON.stringify({ version: "1", entries: [{ name: "zipped", source: "zipped" }] }) },
  {
    path: "zipped/expert-pack.json",
    data: JSON.stringify({ name: "zipped", version: "0.9.0", pack_format: 4 }),
  },
  { path: "zipped/agents/zipped.md", data: "You came from a zip.\n" },
];
const zipBuffer = writeZip(zipEntries);
const zipPath = path.join(workspace, "market.zip");
await fs.writeFile(zipPath, zipBuffer);
const zipDigest = `sha256:${createHash("sha256").update(zipBuffer).digest("hex")}`;

const host = await createHost({ dataDir: path.join(workspace, "host"), port: 0 });
const socket = new WebSocket(`${host.url.replace("http", "ws")}api/app-server/ws`);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve);
  socket.addEventListener("error", reject);
});
const init = await rpc(socket, "initialize", { protocol_version: "fp-22", client: { name: "market-smoke", version: "1" } });
check("capabilities.marketplaces", init.result?.capabilities?.marketplaces === true);
check("capabilities.expert_export", init.result?.capabilities?.expert_export === true);
await rpc(socket, "initialized", {});

// ---- directory market -------------------------------------------------------
const added = await rpc(socket, "market/add", { name: "demo", source_kind: "directory", source: marketDir });
check("market/add directory", added.result?.entry_count === 2, JSON.stringify(added.error));

const markets = await rpc(socket, "market/list", {});
check("market/list lists demo", markets.result?.some((m) => m.marketplace_id === "demo"));

const detail = await rpc(socket, "market/get", { marketplace_id: "demo" });
check("market/get entries", detail.result?.entries?.length === 2, JSON.stringify(detail.error));

const storeList = await rpc(socket, "store/list", {});
check("store/list two items", storeList.result?.items?.length === 2, JSON.stringify(storeList.error));
check("store/list composite id", storeList.result?.items?.some((i) => i.id === "demo/team-a"));

// ---- install from the market ------------------------------------------------
const installed = await rpc(socket, "store/install-entry", { marketplace_id: "demo", entry_id: "team-a" });
check("store/install-entry installs", installed.result?.installed_count === 3, JSON.stringify(installed.error));
check("store/install-entry returns resources", installed.result?.resources?.skills?.length === 1);

const afterInstall = await rpc(socket, "store/list", {});
const teamItem = afterInstall.result?.items?.find((i) => i.id === "demo/team-a");
check("store/list marks installed", teamItem?.installed === true && Boolean(teamItem?.snapshot_id));

// ---- expert packs -----------------------------------------------------------
const agentId = installed.result?.resources?.personas?.[0]?.id;
const pack = await rpc(socket, "agent/export", { agent_id: agentId });
check("agent/export pack_format 4", pack.result?.pack_format === 4, JSON.stringify(pack.error));
check("agent/export persona body", pack.result?.persona?.instructions?.includes("You lead the team"));
check("agent/export provenance digest", /^[0-9a-f]{64}$/.test(pack.result?.provenance?.content_digest ?? ""));
check("agent/export skills by reference", pack.result?.skills?.[0]?.name === "hello" || pack.result?.skills?.length === 1);

const packAgain = await rpc(socket, "agent/export", { agent_id: agentId });
check("agent/export is deterministic", JSON.stringify(pack.result) === JSON.stringify(packAgain.result));

const teamPack = await rpc(socket, "team/export", { snapshot_id: itemSnapshot(teamItem) });
check("team/export expands members", teamPack.result?.team?.members?.length === 2, JSON.stringify(teamPack.error));

// ---- zip market with digest verification -----------------------------------
const zipped = await rpc(socket, "market/add", {
  name: "zipped",
  source_kind: "zip",
  source: zipPath,
  digest: zipDigest,
});
check("market/add zip verifies digest", zipped.result?.entry_count === 1, JSON.stringify(zipped.error));

const badZip = await rpc(socket, "market/add", {
  name: "bad",
  source_kind: "zip",
  source: zipPath,
  digest: "sha256:" + "0".repeat(64),
});
check("market/add zip rejects a bad digest", badZip.error?.code === "invalid_params" && /digest mismatch/i.test(badZip.error?.message ?? ""), JSON.stringify(badZip.error));

// ---- cascade removal --------------------------------------------------------
const removed = await rpc(socket, "market/remove", { marketplace_id: "demo" });
check("market/remove cascades installs", removed.result?.snapshots?.length === 1, JSON.stringify(removed.error));

const afterRemove = await rpc(socket, "store/list", {});
check("store/list after removal", afterRemove.result?.items?.length === 1, JSON.stringify(afterRemove.error));

socket.close();
await host.close();
await fs.rm(workspace, { recursive: true, force: true });
console.log(process.exitCode ? "\nMARKET SMOKE FAILED" : "\nMARKET SMOKE PASSED");

function itemSnapshot(item) {
  return item?.snapshot_id ?? null;
}
