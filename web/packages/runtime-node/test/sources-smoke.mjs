// Source-kind smoke: github source parsing, a real `git` source (local repo),
// and the import read faces (import/list · import/get · import/assets ·
// import/asset · market/entry-import).

import { execFileSync } from "node:child_process";
import { promises as fs } from "node:fs";
import os from "node:os";
import path from "node:path";

import { createHost } from "../src/host.mjs";
import { parseGithubSource } from "../src/market.mjs";

let nextId = 1;
const rpc = (socket, method, params) =>
  new Promise((resolve, reject) => {
    const id = `s${nextId++}`;
    const timer = setTimeout(() => reject(new Error(`${method}: timeout`)), 30_000);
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

const check = (label, condition, detail) => {
  if (!condition) {
    console.error(`FAIL ${label}${detail ? `: ${detail}` : ""}`);
    process.exitCode = 1;
  } else {
    console.log(`ok   ${label}`);
  }
};

// ---- github source parsing (pure) ------------------------------------------
const short = parseGithubSource("fluxy/market");
check("github owner/repo", short.owner === "fluxy" && short.repo === "market" && short.ref === null);
const url = parseGithubSource("https://github.com/fluxy/market/tree/next");
check("github URL with ref", url.owner === "fluxy" && url.repo === "market" && url.ref === "next");
const hash = parseGithubSource("fluxy/market#v1.2.0");
check("github #ref", hash.ref === "v1.2.0");
const dotGit = parseGithubSource("https://github.com/fluxy/market.git");
check("github strips .git", dotGit.repo === "market");

// ---- fixture market in a git repo -----------------------------------------
const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-sources-"));
const repo = path.join(workspace, "repo");
const entry = path.join(repo, "plugins", "solo");
await fs.mkdir(path.join(entry, ".codebuddy-plugin"), { recursive: true });
await fs.mkdir(path.join(entry, "agents"), { recursive: true });
await fs.mkdir(path.join(repo, ".codebuddy-plugin"), { recursive: true });
await fs.mkdir(path.join(entry, "avatars"), { recursive: true });
await fs.writeFile(
  path.join(repo, ".codebuddy-plugin", "marketplace.json"),
  JSON.stringify({ name: "git-market", plugins: [{ name: "solo", source: "./plugins/solo" }] }),
);
await fs.writeFile(
  path.join(entry, ".codebuddy-plugin", "plugin.json"),
  JSON.stringify({ name: "solo", version: "3.1.0", kind: "agent", agents: [{ id: "solo", name: "Solo", path: "agents/solo.md" }] }),
);
await fs.writeFile(path.join(entry, "agents", "solo.md"), "# Solo\nYou work alone.\n");
await fs.writeFile(path.join(entry, "avatars", "solo.png"), Buffer.from("89504e470d0a1a0a", "hex"));

let gitAvailable = true;
try {
  execFileSync("git", ["init", "-q"], { cwd: repo });
  execFileSync("git", ["-c", "user.email=t@t", "-c", "user.name=t", "add", "-A"], { cwd: repo });
  execFileSync("git", ["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "init"], { cwd: repo });
} catch {
  gitAvailable = false;
  console.log("skip git source (git not available)");
}

const host = await createHost({ dataDir: path.join(workspace, "host"), port: 0 });
const socket = new WebSocket(`${host.url.replace("http", "ws")}api/app-server/ws`);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve);
  socket.addEventListener("error", reject);
});
await rpc(socket, "initialize", { protocol_version: "fp-23", client: { name: "sources-smoke", version: "1" } });
await rpc(socket, "initialized", {});

if (gitAvailable) {
  const added = await rpc(socket, "market/add", { name: "viagit", source_kind: "git", source: repo });
  check("market/add git", added.result?.entry_count === 1, JSON.stringify(added.error));
  check("git resolved_revision is a commit", /^git:[0-9a-f]{7,}/.test(added.result?.resolved_revision ?? ""), added.result?.resolved_revision);
}

const imported = await rpc(socket, "market/entry-import", { marketplace_id: "viagit", entry_name: "solo" });
check("market/entry-import imports only", typeof imported.result?.snapshot_id === "string", JSON.stringify(imported.error));
check("entry-import leaves it uninstalled", (await rpc(socket, "store/list", {})).result?.items?.every((item) => !item.installed));

const snapshotId = imported.result?.snapshot_id;
const list = await rpc(socket, "import/list", {});
check("import/list lists the snapshot", list.result?.some((row) => row.snapshot_id === snapshotId), JSON.stringify(list.error));

const detail = await rpc(socket, "import/get", { snapshot_id: snapshotId });
check("import/get digest", /^[0-9a-f]{64}$/.test(detail.result?.content_digest ?? ""), JSON.stringify(detail.error));
check("import/get components", detail.result?.components?.length === 1, JSON.stringify(detail.result?.components));
check("import/get component_status", detail.result?.component_status?.semantic_status === "compatible");

const assets = await rpc(socket, "import/assets", { snapshot_id: snapshotId });
check("import/assets lists the avatar", assets.result?.assets?.some((a) => a.path === "avatars/solo.png"), JSON.stringify(assets.error));

const asset = await rpc(socket, "import/asset", { snapshot_id: snapshotId, path: "avatars/solo.png" });
check("import/asset returns bytes", asset.result?.encoding === "base64" && asset.result?.content?.length > 0, JSON.stringify(asset.error));

const escaping = await rpc(socket, "import/asset", { snapshot_id: snapshotId, path: "../../escape.png" });
check("import/asset rejects traversal", escaping.error?.code === "not_found", JSON.stringify(escaping.error));

socket.close();
await host.close();
await fs.rm(workspace, { recursive: true, force: true });
console.log(process.exitCode ? "\nSOURCES SMOKE FAILED" : "\nSOURCES SMOKE PASSED");
