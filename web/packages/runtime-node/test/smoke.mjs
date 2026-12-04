// End-to-end smoke: import a pack directory → install → resources → skill reads.
// Also asserts the runtime face answers `unsupported_operation` (store-core口径).

import { promises as fs } from "node:fs";
import os from "node:os";
import path from "node:path";

import { createHost } from "../src/host.mjs";

let nextId = 1;
function rpc(socket, method, params) {
  const id = `t${nextId++}`;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`${method}: timeout`)), 10_000);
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

const dataDir = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-node-"));
const packDir = path.join(dataDir, "pack-source");
await fs.mkdir(path.join(packDir, "skills", "hello"), { recursive: true });
await fs.writeFile(
  path.join(packDir, "skills", "hello", "SKILL.md"),
  "---\nname: hello\ndescription: say hello\n---\n\n# hello\n",
);
await fs.writeFile(path.join(packDir, "skills", "hello", "notes.md"), "reference notes\n");
await fs.mkdir(path.join(packDir, "agents"), { recursive: true });
await fs.writeFile(path.join(packDir, "agents", "lead.md"), "You are the lead.\n");
await fs.writeFile(
  path.join(packDir, "expert-pack.json"),
  JSON.stringify({ name: "demo-pack", version: "1.2.3", pack_format: 4, connectors: [] }),
);

const host = await createHost({ dataDir: path.join(dataDir, "host"), port: 0 });
const socket = new WebSocket(`${host.url.replace("http", "ws")}api/app-server/ws`);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve);
  socket.addEventListener("error", reject);
});

const init = await rpc(socket, "initialize", { protocol_version: "fp-22", client: { name: "smoke", version: "1" } });
check("initialize fp-22", init.result?.protocol_version === "fp-22");
check("capabilities.resources", init.result?.capabilities?.resources === true);
await rpc(socket, "initialized", {});

const imported = await rpc(socket, "import/run", { path: packDir });
const snapshotId = imported.result?.snapshot_id;
check("import/run returns a snapshot", typeof snapshotId === "string", JSON.stringify(imported.error));

const installed = await rpc(socket, "install/run", { snapshot_id: snapshotId });
check("install/run installed 2 components", installed.result?.installed_count === 2, JSON.stringify(installed.error));
check("install/run carries resources", installed.result?.resources?.snapshot_id === snapshotId);

const resources = await rpc(socket, "store/resources", { snapshot_id: snapshotId });
const manifest = resources.result;
check("resources.root exists on disk", manifest && (await fs.stat(manifest.root)).isDirectory());
check("resources.skills has hello", manifest?.skills?.some((s) => s.name === "hello"));
check("resources.personas has lead", manifest?.personas?.some((p) => p.name === "lead"));
check("resources.content_digest", typeof manifest?.content_digest === "string" && /^[0-9a-f]{64}$/.test(manifest.content_digest));

const skills = await rpc(socket, "skill/list", {});
const hello = (Array.isArray(skills.result) ? skills.result : skills.result?.items)?.find((s) => s.name === "hello");
check("skill/list lists hello", Boolean(hello));
check("skill/list carries description", hello?.description === "say hello");

const files = await rpc(socket, "skill/files", { skill_id: hello?.id });
check("skill/files lists 2 files", files.result?.files?.length === 2, JSON.stringify(files.error));

const file = await rpc(socket, "skill/file", { skill_id: hello?.id, path: "notes.md" });
check("skill/file returns base64", file.result?.encoding === "base64" && file.result?.content === Buffer.from("reference notes\n").toString("base64"));

const escape = await rpc(socket, "skill/file", { skill_id: hello?.id, path: "../../../../etc/passwd" });
check("skill/file rejects path escape", escape.error?.code === "invalid_params", JSON.stringify(escape.error));

const agents = await rpc(socket, "agent/list", {});
check("agent/list lists the persona", (Array.isArray(agents.result) ? agents.result : agents.result?.items)?.some((a) => a.id?.includes("lead")));

const runGet = await rpc(socket, "run/get", { run_id: "x" });
check("run/get unsupported_operation", runGet.error?.code === "unsupported_operation", JSON.stringify(runGet.error));

const missing = await rpc(socket, "store/resources", { snapshot_id: "nope" });
check("store/resources not_found", missing.error?.code === "not_found");

// Hard-link proof: instalments share bytes with the snapshot.
const installedPath = path.join(dataDir, "host", "skills", hello?.id ?? "", "notes.md");
const snapshotCopy = path.join(manifest.root, "skills", "hello", "notes.md");
const a = await fs.stat(installedPath);
const b = await fs.stat(snapshotCopy);
check("install hard-links skill bytes", a.ino === b.ino, `${a.ino} vs ${b.ino}`);

socket.close();
await host.close();
await fs.rm(dataDir, { recursive: true, force: true });
console.log(process.exitCode ? "\nSMOKE FAILED" : "\nSMOKE PASSED");
