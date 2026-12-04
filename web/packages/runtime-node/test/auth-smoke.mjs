// Credentials, OAuth, market policy and store upgrade.
//
// The OAuth flow is exercised end to end against a local authorization/token
// server: `connector/auth/start` → "browser" hits the redirect → status flips to
// authorized and the token lands in the encrypted store.

import { promises as fs } from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { createHost } from "../src/host.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
let nextId = 1;

const rpc = (socket, method, params) =>
  new Promise((resolve, reject) => {
    const id = `a${nextId++}`;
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

const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-auth-"));

// ---- local OAuth server ----------------------------------------------------
let tokenRequests = 0;
const oauthServer = http.createServer((req, res) => {
  if (req.url?.startsWith("/token")) {
    tokenRequests += 1;
    let body = "";
    req.on("data", (chunk) => (body += chunk));
    req.on("end", () => {
      const params = new URLSearchParams(body);
      const ok = params.get("code") === "good-code" && params.get("code_verifier");
      res.writeHead(ok ? 200 : 400, { "content-type": "application/json" });
      res.end(JSON.stringify(ok ? { access_token: "tok-123", token_type: "Bearer", expires_in: 3600 } : { error: "invalid_grant" }));
    });
    return;
  }
  res.writeHead(404).end("nope");
});
await new Promise((resolve) => oauthServer.listen(0, "127.0.0.1", resolve));
const oauthPort = oauthServer.address().port;

const host = await createHost({ dataDir: path.join(workspace, "host"), port: 0 });
const socket = new WebSocket(`${host.url.replace("http", "ws")}api/app-server/ws`);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve);
  socket.addEventListener("error", reject);
});
await rpc(socket, "initialize", { protocol_version: "fp-22", client: { name: "auth-smoke", version: "1" } });
await rpc(socket, "initialized", {});

// ---- credentials -----------------------------------------------------------
await rpc(socket, "connector/register", {
  connector_id: "envprobe",
  command: [process.execPath, path.join(here, "fake-mcp-env-server.mjs")],
  credential_fields: [{ key: "TOKEN", kind: "secret", required: true }],
});

const before = await rpc(socket, "connector/credential/get", { connector_id: "envprobe" });
check("credential/get requires input", before.result?.status === "requires_input" && before.result?.missing?.[0] === "TOKEN", JSON.stringify(before.error));
check("credential/get never returns a secret value", before.result?.fields?.[0]?.value === null);

const set = await rpc(socket, "connector/credential/set", { connector_id: "envprobe", values: { TOKEN: "s3cret-value" } });
check("credential/set flips status to configured", set.result?.status === "configured", JSON.stringify(set.error));

const rawState = await fs.readFile(path.join(workspace, "host", "secrets.json"), "utf8");
check("secrets are encrypted at rest", !rawState.includes("s3cret-value"), rawState.slice(0, 80));

const call = await rpc(socket, "connector/call", { connector_id: "envprobe", tool: "env", arguments: {} });
check("stored credential reaches the MCP process", call.result?.result?.content?.[0]?.text === "TOKEN=set:12", JSON.stringify(call.error));

const cleared = await rpc(socket, "connector/credential/clear", { connector_id: "envprobe" });
check("credential/clear returns to requires_input", cleared.result?.status === "requires_input", JSON.stringify(cleared.error));

// ---- OAuth -----------------------------------------------------------------
await rpc(socket, "connector/register", {
  connector_id: "oauthconn",
  command: [process.execPath, path.join(here, "fake-mcp-env-server.mjs")],
  oauth: {
    authorization_url: `http://127.0.0.1:${oauthPort}/authorize`,
    token_url: `http://127.0.0.1:${oauthPort}/token`,
    client_id: "client-1",
    scopes: ["read"],
  },
});

const started = await rpc(socket, "connector/auth/start", { connector_id: "oauthconn" });
const authUrl = started.result?.authorization_url;
check("auth/start returns an authorization URL", typeof authUrl === "string" && authUrl.includes("code_challenge_method=S256"), JSON.stringify(started.error));

const pending = await rpc(socket, "connector/auth/status", { connector_id: "oauthconn" });
check("auth/status is pending before the callback", pending.result?.status === "pending", JSON.stringify(pending.error));

// Play the browser: hit the redirect URI with the code and the same state.
const redirect = new URL(started.result.redirect_uri);
redirect.searchParams.set("code", "good-code");
redirect.searchParams.set("state", started.result.state);
const callbackResponse = await fetch(redirect.toString());
check("callback accepts the code", callbackResponse.status === 200, String(callbackResponse.status));
check("token endpoint was called with PKCE", tokenRequests === 1, String(tokenRequests));

const authorized = await rpc(socket, "connector/auth/status", { connector_id: "oauthconn" });
check("auth/status flips to authorized", authorized.result?.status === "authorized", JSON.stringify(authorized.error));

const credentialAfterAuth = await rpc(socket, "connector/credential/get", { connector_id: "oauthconn" });
check("oauth token lands in the credential store", credentialAfterAuth.result?.missing?.includes("OAUTH_ACCESS_TOKEN") === false);

const loggedOut = await rpc(socket, "connector/auth/logout", { connector_id: "oauthconn" });
check("auth/logout returns to none", loggedOut.result?.status === "none", JSON.stringify(loggedOut.error));

// ---- market policy ---------------------------------------------------------
const settings = await rpc(socket, "market/settings", {});
check("market/settings reports no sweep", settings.result?.sweep_enabled === false && settings.result?.auto_update_interval_hours === null, JSON.stringify(settings.error));

const patched = await rpc(socket, "market/settings-set", { auto_update_interval_hours: 6, entry_auto_update_kinds: ["agent"] });
check("settings-set stores the cadence", patched.result?.auto_update_interval_hours === 6 && patched.result?.entry_auto_update_kinds?.[0] === "agent", JSON.stringify(patched.error));

const off = await rpc(socket, "market/settings-set", { auto_update_interval_hours: 0 });
check("0 reads back as null (off)", off.result?.auto_update_interval_hours === null, JSON.stringify(off.result));

// ---- store upgrade ---------------------------------------------------------
const market = path.join(workspace, "market");
const entry = path.join(market, "plugins", "tools");
await fs.mkdir(path.join(entry, ".codebuddy-plugin"), { recursive: true });
await fs.mkdir(path.join(market, ".codebuddy-plugin"), { recursive: true });
await fs.mkdir(path.join(entry, "skills", "hello"), { recursive: true });
await fs.writeFile(
  path.join(market, ".codebuddy-plugin", "marketplace.json"),
  JSON.stringify({ name: "up", plugins: [{ name: "tools", source: "./plugins/tools" }] }),
);
const writePlugin = (version) =>
  fs.writeFile(path.join(entry, ".codebuddy-plugin", "plugin.json"), JSON.stringify({ name: "tools", version, kind: "agent", agents: [{ id: "tools", name: "Tools", path: "agents/tools.md" }] }));
await writePlugin("1.0.0");
await fs.mkdir(path.join(entry, "agents"), { recursive: true });
await fs.writeFile(path.join(entry, "agents", "tools.md"), "You are tools.\n");
await fs.writeFile(path.join(entry, "skills", "hello", "SKILL.md"), "---\nname: hello\n---\n");

await rpc(socket, "market/add", { name: "up", source_kind: "directory", source: market });
const installed = await rpc(socket, "store/install-entry", { marketplace_id: "up", entry_id: "tools" });
check("install-entry before upgrade", installed.result?.installed_count === 2, JSON.stringify(installed.error));

const autoUpdate = await rpc(socket, "market/auto-update", { marketplace_id: "up", enabled: true });
check("market/auto-update flips the flag", autoUpdate.result?.auto_update === true, JSON.stringify(autoUpdate.error));

await writePlugin("2.0.0");
await rpc(socket, "market/refresh", { marketplace_id: "up" });

const noop = await rpc(socket, "store/update-entry", { marketplace_id: "up", entry_id: "tools" });
check("update-entry reports the previous version", noop.result?.previous_version === "1.0.0", JSON.stringify(noop.error ?? noop.result));
check("update-entry installs the advertised version", noop.result?.version === "2.0.0" && noop.result?.reused === false);
check("update-entry released the old artefact", noop.result?.released_count === 1, String(noop.result?.released_count));

const again = await rpc(socket, "store/update-entry", { marketplace_id: "up", entry_id: "tools" });
check("update-entry at the same version is a no-op", again.result?.reused === true, JSON.stringify(again.result));

socket.close();
await host.close();
await new Promise((resolve) => oauthServer.close(resolve));
await fs.rm(workspace, { recursive: true, force: true });
console.log(process.exitCode ? "\nAUTH SMOKE FAILED" : "\nAUTH SMOKE PASSED");
