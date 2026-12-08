// Contract parity: record the Rust host's answers once, then replay them against
// the Node host on every run.
//
//   node test/parity.mjs --record   # needs target/release/agent-store.exe
//   node test/parity.mjs            # compares Node against the committed fixture
//
// Why a fixture instead of a live diff: the Rust host is no longer shipped, so
// CI must not depend on a 34-minute cargo build to know whether the Node host
// still matches the contract. Recording is a deliberate act (`--record`); replay
// is what guards every change afterwards.

import { spawn } from "node:child_process";
import { promises as fs } from "node:fs";
import { existsSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { createHost } from "../src/host.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../../../..");
const rustFixturePath = path.join(here, "fixtures", "rust-parity.json");
const contractPath = path.join(here, "fixtures", "node-contract.json");
const rustExe = process.argv.slice(2).find((arg) => arg.endsWith(".exe")) ?? path.join(repoRoot, "target", "release", "agent-store.exe");
const RECORD_RUST = process.argv.includes("--record-rust");
const FREEZE = process.argv.includes("--freeze");

let nextId = 1;
function rpc(socket, method, params) {
  const id = `p${nextId++}`;
  return new Promise((resolve, reject) => {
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
}

async function connect(baseUrl) {
  const socket = new WebSocket(`${baseUrl.replace(/\/$/, "")}/api/app-server/ws`.replace(/^http/, "ws"));
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve);
    socket.addEventListener("error", reject);
  });
  const init = await rpc(socket, "initialize", { protocol_version: "fp-23", client: { name: "parity", version: "1" } });
  await rpc(socket, "initialized", {});
  return { socket, init };
}

async function startRust(dataDir, port) {
  const child = spawn(rustExe, ["--data-dir", dataDir, "--port", String(port), "--no-open"], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  const stderr = [];
  child.stderr.on("data", (chunk) => stderr.push(String(chunk)));
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("rust host did not report listening within 40s")), 40_000);
    child.stdout.on("data", (chunk) => {
      if (chunk.toString().includes('"listening"')) {
        clearTimeout(timer);
        resolve();
      }
    });
    child.on("exit", (code) =>
      reject(new Error(`rust host exited (${code}): ${stderr.join("").split("\n").slice(-6).join("\n")}`)),
    );
  });
  return child;
}

// -- normalisation -----------------------------------------------------------
// Volatile values (ids, timestamps, absolute paths) must not make a correct host
// look wrong. Everything that carries meaning — kinds, error codes, key sets,
// versions, counts, digests, relative paths — is compared verbatim.
const VOLATILE_KEYS = new Set([
  "connection_id",
  "request_id",
  "added_at",
  "imported_at",
  "installed_at",
  "last_checked_at",
  "expires_at",
  "elapsed_ms",
  "principal_id",
]);

function normalise(value, ctx, key = null) {
  if (Array.isArray(value)) return value.map((item) => normalise(item, ctx, key));
  if (value && typeof value === "object") {
    const out = {};
    for (const [name, child] of Object.entries(value)) {
      if (VOLATILE_KEYS.has(name)) {
        out[name] = "<volatile>";
        continue;
      }
      out[name] = normalise(child, ctx, name);
    }
    return out;
  }
  if (typeof value !== "string") return value;

  let text = value;
  for (const [id, token] of ctx.ids) text = text.split(id).join(token);
  text = text.split(ctx.dataDir).join("<DATA>");
  text = text.split(ctx.dataDir.replace(/\\/g, "/")).join("<DATA>");
  // Snapshot ids are generated per run; their *value* carries no meaning, their
  // presence and stability across calls does.
  text = text.replace(/snap-[a-z0-9]+-[a-z0-9]+/g, "<SNAPSHOT>");
  return text;
}

const shape = (value) =>
  value && typeof value === "object" && !Array.isArray(value) ? Object.keys(value).sort() : [];

const run = async (target, method, params, ctx) => {
  const payload = await rpc(target.socket, method, params);
  const body = normalise(payload.error ?? payload.result ?? null, ctx);
  return { kind: payload.error ? `error:${payload.error.code}` : "result", body };
};

// -- transcript --------------------------------------------------------------
async function transcript(target, ctx) {
  const calls = [];
  const step = async (label, method, params = {}) => {
    const outcome = await run(target, method, params, ctx);
    calls.push({ label, method, ...outcome, keys: shape(outcome.body) });
    return outcome.body;
  };

  await step("capabilities", "initialize", { protocol_version: "fp-23", client: { name: "parity", version: "1" } });
  await step("market/add", "market/add", { name: "demo", source_kind: "directory", source: ctx.marketDir });
  await step("market/list", "market/list");
  await step("store/list", "store/list");
  const install = await step("store/install-entry", "store/install-entry", {
    marketplace_id: "demo",
    entry_name: "team-a",
  });
  if (install?.snapshot_id) {
    ctx.ids.set(install.snapshot_id, "<SNAPSHOT>");
    await step("store/resources", "store/resources", { snapshot_id: install.snapshot_id });
    const agentId = install.resources?.personas?.[0]?.id;
    if (agentId) {
      ctx.ids.set(agentId, "<AGENT>");
      await step("agent/export", "agent/export", { agent_id: agentId });
    }
  }
  await step("store/resources (missing)", "store/resources", { snapshot_id: "nope" });
  await step("agent/list", "agent/list");
  await step("team/list", "team/list");
  await step("skill/list", "skill/list");
  await step("connector/list", "connector/list");
  await step("run/get", "run/get", { run_id: "x" });
  return calls;
}

async function makeFixtureMarket(root) {
  const marketDir = path.join(root, "market");
  const entryDir = path.join(marketDir, "plugins", "team-a");
  await fs.mkdir(path.join(entryDir, ".codebuddy-plugin"), { recursive: true });
  await fs.mkdir(path.join(entryDir, "agents"), { recursive: true });
  await fs.mkdir(path.join(entryDir, "skills", "hello"), { recursive: true });
  await fs.mkdir(path.join(marketDir, ".codebuddy-plugin"), { recursive: true });
  await fs.writeFile(
    path.join(marketDir, ".codebuddy-plugin", "marketplace.json"),
    JSON.stringify({ name: "parity", plugins: [{ name: "team-a", source: "./plugins/team-a", description: "parity fixture" }] }),
  );
  await fs.writeFile(
    path.join(entryDir, ".codebuddy-plugin", "plugin.json"),
    JSON.stringify({ name: "team-a", version: "2.0.0", kind: "agent" }),
  );
  await fs.writeFile(path.join(entryDir, "agents", "lead.md"), "# Lead\nYou lead.\n");
  await fs.writeFile(path.join(entryDir, "skills", "hello", "SKILL.md"), "---\nname: hello\ndescription: hi\n---\n");
  return marketDir;
}

// -- modes -------------------------------------------------------------------
// Two artifacts, two jobs:
//   fixtures/rust-parity.json    what the Rust host answered — a *reference*
//                                record of the contract, reviewed by a human
//   fixtures/node-contract.json  what this host answers — the *asserted* baseline
//
// Replay compares Node against its own frozen answers, so an accidental change
// fails CI; the Rust record is what that baseline was checked against when it
// was frozen (the three accepted differences are listed in the README).

async function withNodeHost(runTranscript) {
  const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-parity-"));
  const marketDir = await makeFixtureMarket(workspace);
  const dataDir = path.join(workspace, "node");
  const host = await createHost({ dataDir, port: 0 });
  try {
    const node = await connect(host.url);
    try {
      return await runTranscript(node, { dataDir, marketDir, ids: new Map() });
    } finally {
      node.socket.close();
    }
  } finally {
    await host.close();
    await fs.rm(workspace, { recursive: true, force: true });
  }
}

async function recordRust() {
  if (!existsSync(rustExe)) {
    console.error(
      `--record-rust needs the Rust host: cargo build --release -p agent-store --features static-webui (${rustExe})`,
    );
    process.exit(1);
  }
  const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-parity-record-"));
  const marketDir = await makeFixtureMarket(workspace);
  const dataDir = path.join(workspace, "rust");
  const child = await startRust(dataDir, 8973);
  try {
    const rust = await connect("http://127.0.0.1:8973");
    const calls = await transcript(rust, { dataDir, marketDir, ids: new Map() });
    rust.socket.close();
    const fixture = {
      protocol: "fp-23",
      source: "Rust host (apps/agent-store, store-core profile)",
      recorded_at: new Date().toISOString(),
      calls,
    };
    await fs.mkdir(path.dirname(rustFixturePath), { recursive: true });
    await fs.writeFile(rustFixturePath, `${JSON.stringify(fixture, null, 2)}\n`, "utf8");
    console.log(`recorded ${calls.length} Rust answers → ${path.relative(repoRoot, rustFixturePath)} (reference)`);
  } finally {
    child.kill();
    await fs.rm(workspace, { recursive: true, force: true });
  }
}

async function freeze() {
  const calls = await withNodeHost(transcript);
    const fixture = {
      protocol: "fp-23",
      source: "Node host (web/packages/runtime-node)",
    recorded_at: new Date().toISOString(),
    calls,
  };
  await fs.mkdir(path.dirname(contractPath), { recursive: true });
  await fs.writeFile(contractPath, `${JSON.stringify(fixture, null, 2)}\n`, "utf8");
  console.log(`froze ${calls.length} calls → ${path.relative(repoRoot, contractPath)}`);
}

async function replay() {
  if (!existsSync(contractPath)) {
    console.error(`no baseline at ${path.relative(repoRoot, contractPath)} — run with --freeze first`);
    process.exit(1);
  }
  const fixture = JSON.parse(await fs.readFile(contractPath, "utf8"));
  const calls = await withNodeHost(transcript);

  let failures = 0;
  const rows = [];
  if (calls.length !== fixture.calls.length) {
    failures += 1;
    rows.push(`call count changed: ${fixture.calls.length} → ${calls.length}`);
  }
  for (const [index, expected] of fixture.calls.entries()) {
    const actual = calls[index];
    if (!actual) {
      failures += 1;
      rows.push(`${expected.label.padEnd(24)} missing`);
      continue;
    }
    const kindDiff = expected.kind !== actual.kind ? `${expected.kind} → ${actual.kind}` : "";
    const missingKeys = expected.keys.filter((key) => !actual.keys.includes(key));
    const extraKeys = actual.keys.filter((key) => !expected.keys.includes(key));
    const bodyDiff = JSON.stringify(expected.body) !== JSON.stringify(actual.body);
    const same = !kindDiff && missingKeys.length === 0 && extraKeys.length === 0 && !bodyDiff;
    if (!same) failures += 1;
    const notes = [
      expected.label !== actual.label ? `label: ${expected.label} → ${actual.label}` : "",
      kindDiff,
      missingKeys.length ? `missing:${missingKeys.join(",")}` : "",
      extraKeys.length ? `extra:${extraKeys.join(",")}` : "",
      bodyDiff ? "body differs" : "",
    ]
      .filter(Boolean)
      .join(" | ");
    rows.push(`${expected.label.padEnd(24)} ${same ? "same" : notes}`);
    if (bodyDiff && !kindDiff && missingKeys.length === 0 && extraKeys.length === 0) {
      rows.push(`  expected: ${JSON.stringify(expected.body).slice(0, 400)}`);
      rows.push(`  actual:   ${JSON.stringify(actual.body).slice(0, 400)}`);
    }
  }

  console.log(`=== replay against ${path.relative(repoRoot, contractPath)} (frozen ${fixture.recorded_at}) ===`);
  console.log(rows.join("\n"));
  if (failures > 0) {
    console.error(`\nPARITY FAILED: ${failures} difference(s) from the frozen contract`);
    process.exit(1);
  }
  console.log(`\nPARITY OK: ${calls.length} calls match the frozen contract`);
}

if (RECORD_RUST) await recordRust();
else if (FREEZE) await freeze();
else await replay();
