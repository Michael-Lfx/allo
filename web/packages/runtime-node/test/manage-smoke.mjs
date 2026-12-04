// Management + transport smoke: connector register/get/status/test, install
// disable/enable, skill/get, models/list, and the HTTP asset routes that store
// avatars point at.

import { promises as fs } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { createHost } from "../src/host.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
let nextId = 1;

const rpc = (socket, method, params) =>
  new Promise((resolve, reject) => {
    const id = `m${nextId++}`;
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

const PNG = Buffer.from("89504e470d0a1a0a0000000d49484452", "hex");
const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-manage-"));

// Market entry carrying a declared avatar.
const market = path.join(workspace, "market");
const entry = path.join(market, "plugins", "branded");
await fs.mkdir(path.join(entry, ".codebuddy-plugin"), { recursive: true });
await fs.mkdir(path.join(entry, "avatars"), { recursive: true });
await fs.mkdir(path.join(entry, "skills", "hello"), { recursive: true });
await fs.mkdir(path.join(market, ".codebuddy-plugin"), { recursive: true });
await fs.writeFile(
  path.join(market, ".codebuddy-plugin", "marketplace.json"),
  JSON.stringify({ name: "manage", plugins: [{ name: "branded", source: "./plugins/branded" }] }),
);
await fs.writeFile(
  path.join(entry, ".codebuddy-plugin", "plugin.json"),
  JSON.stringify({ name: "branded", version: "1.0.0", kind: "agent", avatar: "avatars/logo.png", agents: [{ id: "branded", name: "Branded", path: "agents/branded.md" }] }),
);
await fs.mkdir(path.join(entry, "agents"), { recursive: true });
await fs.writeFile(path.join(entry, "agents", "branded.md"), "You are branded.\n");
await fs.writeFile(path.join(entry, "avatars", "logo.png"), PNG);
await fs.writeFile(path.join(entry, "skills", "hello", "SKILL.md"), "---\nname: hello\n---\n");

const host = await createHost({ dataDir: path.join(workspace, "host"), port: 0, mcpServers: {} });
const socket = new WebSocket(`${host.url.replace("http", "ws")}api/app-server/ws`);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve);
  socket.addEventListener("error", reject);
});
await rpc(socket, "initialize", { protocol_version: "fp-22", client: { name: "manage-smoke", version: "1" } });
await rpc(socket, "initialized", {});

// ---- connector lifecycle ---------------------------------------------------
const registered = await rpc(socket, "connector/register", {
  connector_id: "fake",
  name: "Fake",
  command: [process.execPath, path.join(here, "fake-mcp-server.mjs")],
  env: { TOKEN: "secret-value" },
});
check("connector/register", registered.result?.id === "fake", JSON.stringify(registered.error));

const got = await rpc(socket, "connector/get", { connector_id: "fake" });
check("connector/get reports env keys only", got.result?.env_keys?.[0] === "TOKEN" && !JSON.stringify(got.result).includes("secret-value"));

const before = await rpc(socket, "connector/status", { connector_id: "fake" });
check("connector/status before connect", before.result?.status === "disconnected", JSON.stringify(before.error));

const tested = await rpc(socket, "connector/test", { connector_id: "fake" });
check("connector/test connects and counts tools", tested.result?.ok === true && tested.result?.tool_count === 1, JSON.stringify(tested.error));

const after = await rpc(socket, "connector/status", { connector_id: "fake" });
check("connector/status after test", after.result?.status === "connected", JSON.stringify(after.error));

const call = await rpc(socket, "connector/call", { connector_id: "fake", tool: "echo", arguments: { text: "hi" } });
check("connector/call works after register", call.result?.result?.content?.[0]?.text === "hi", JSON.stringify(call.error));

const missing = await rpc(socket, "connector/test", { connector_id: "nope" });
check("connector/test unknown is not_found", missing.error?.code === "not_found");

// ---- market install, then disable / enable --------------------------------
await rpc(socket, "market/add", { name: "manage", source_kind: "directory", source: market });
const storeList = await rpc(socket, "store/list", {});
const item = storeList.result?.items?.[0];
check("store item exposes avatar_url", typeof item?.avatar_url === "string" && item.avatar_url.includes("/assets/avatars/logo.png"), item?.avatar_url);

const avatarResponse = await fetch(`${host.url.replace(/\/$/, "")}${item.avatar_url}`);
const avatarBytes = Buffer.from(await avatarResponse.arrayBuffer());
check("avatar route serves the file", avatarResponse.status === 200 && avatarBytes.equals(PNG), `${avatarResponse.status} ${avatarResponse.headers.get("content-type")}`);
check("avatar route sets image content type", avatarResponse.headers.get("content-type") === "image/png");

const traversal = await fetch(`${host.url.replace(/\/$/, "")}/api/app-server/store/manage/entries/branded/assets/../../../../etc/passwd`);
check("asset route refuses traversal", traversal.status === 400 || traversal.status === 404, String(traversal.status));

const installed = await rpc(socket, "store/install-entry", { marketplace_id: "manage", entry_id: "branded" });
check("install-entry ok", installed.result?.installed_count === 2, JSON.stringify(installed.error));
const snapshotId = installed.result?.snapshot_id;
const skillId = installed.result?.resources?.skills?.[0]?.id;

const single = await rpc(socket, "skill/get", { skill_id: skillId });
check("skill/get returns one summary", single.result?.id === skillId && single.result?.enabled === true, JSON.stringify(single.error));

const disabled = await rpc(socket, "install/disable", { snapshot_id: snapshotId, component_ids: [skillId] });
check("install/disable marks the component", disabled.result?.outcomes?.[0]?.code === "marked", JSON.stringify(disabled.error));
check("install/disable reports it off", disabled.result?.components?.find((c) => c.id === skillId)?.enabled === false);

const listAfterDisable = await rpc(socket, "skill/list", {});
check("skill/list honours the flag", listAfterDisable.result?.find((s) => s.id === skillId)?.enabled === false);

const enabled = await rpc(socket, "install/enable", { snapshot_id: snapshotId, component_ids: [skillId] });
check("install/enable restores it", enabled.result?.components?.find((c) => c.id === skillId)?.enabled === true);

// ---- models/list -----------------------------------------------------------
const models = await rpc(socket, "models/list", {});
check("models/list answers empty", Array.isArray(models.result) && models.result.length === 0, JSON.stringify(models.error));

socket.close();
await host.close();
await fs.rm(workspace, { recursive: true, force: true });
console.log(process.exitCode ? "\nMANAGE SMOKE FAILED" : "\nMANAGE SMOKE PASSED");
