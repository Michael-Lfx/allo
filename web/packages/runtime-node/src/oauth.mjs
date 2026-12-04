// OAuth (authorization code + PKCE) for connectors.
//
// The host is local, so the redirect target is a loopback listener this process
// owns: it starts on demand, takes exactly one callback, and shuts down. Tokens
// land in the encrypted credential store — the same place `connector/credential`
// writes — so a connector's env injection has one source of truth.

import { createHash, randomBytes } from "node:crypto";
import http from "node:http";

export class OAuthFlows {
  constructor(secrets) {
    this.secrets = secrets;
    this.pending = new Map(); // state -> {connectorId, verifier, tokenUrl, clientId, redirectUri, server, createdAt}
    this.tokens = new Map(); // connectorId -> {access_token, refresh_token, expires_at, token_type}
  }

  /**
   * Begin a flow. `config` is the connector's `oauth` declaration:
   * `{ authorization_url, token_url, client_id, scopes?, redirect_port? }`.
   */
  async start(connectorId, config) {
    if (!config?.authorization_url || !config?.token_url || !config?.client_id) {
      throw new Error("oauth config needs authorization_url, token_url and client_id");
    }
    const state = base64url(randomBytes(24));
    const verifier = base64url(randomBytes(32));
    const challenge = base64url(createHash("sha256").update(verifier).digest());

    const server = http.createServer();
    await new Promise((resolve, reject) => {
      server.once("error", reject);
      server.listen(config.redirect_port ?? 0, "127.0.0.1", resolve);
    });
    const { port } = server.address();
    const redirectUri = `http://127.0.0.1:${port}/callback`;

    const flow = { connectorId, verifier, tokenUrl: config.token_url, clientId: config.client_id, redirectUri, server };
    this.pending.set(state, flow);
    server.on("request", (req, res) => this._onCallback(req, res, state));

    const url = new URL(config.authorization_url);
    url.searchParams.set("response_type", "code");
    url.searchParams.set("client_id", config.client_id);
    url.searchParams.set("redirect_uri", redirectUri);
    url.searchParams.set("state", state);
    url.searchParams.set("code_challenge", challenge);
    url.searchParams.set("code_challenge_method", "S256");
    if (config.scopes?.length) url.searchParams.set("scope", config.scopes.join(" "));

    return { connector_id: connectorId, authorization_url: url.toString(), state, redirect_uri: redirectUri };
  }

  status(connectorId) {
    const token = this.tokens.get(connectorId);
    if (token) {
      return {
        connector_id: connectorId,
        status: "authorized",
        expires_at: token.expires_at ?? null,
      };
    }
    const pending = [...this.pending.values()].some((flow) => flow.connectorId === connectorId);
    return { connector_id: connectorId, status: pending ? "pending" : "none" };
  }

  logout(connectorId) {
    for (const [state, flow] of this.pending) {
      if (flow.connectorId === connectorId) {
        this._close(state);
      }
    }
    this.tokens.delete(connectorId);
    return { connector_id: connectorId, status: "none" };
  }

  /** Stop every listener (host shutdown). */
  closeAll() {
    for (const state of [...this.pending.keys()]) this._close(state);
  }

  _close(state) {
    const flow = this.pending.get(state);
    if (!flow) return;
    this.pending.delete(state);
    try {
      flow.server.close();
    } catch {
      // already closed
    }
  }

  async _onCallback(req, res, state) {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    if (url.pathname !== "/callback") {
      res.writeHead(404).end("not found");
      return;
    }
    const flow = this.pending.get(state);
    if (!flow) {
      res.writeHead(400, { "content-type": "text/plain" }).end("unknown or expired authorization state");
      return;
    }
    const code = url.searchParams.get("code");
    const error = url.searchParams.get("error");
    if (error || !code) {
      this._close(state);
      res.writeHead(400, { "content-type": "text/plain" }).end(`authorization failed: ${error ?? "missing code"}`);
      return;
    }
    try {
      const token = await this._exchange(flow, code);
      this.tokens.set(flow.connectorId, token);
      // Access tokens go into the credential store so `connector/call` injects
      // them exactly like a hand-entered token.
      await this.secrets.set(flow.connectorId, { OAUTH_ACCESS_TOKEN: token.access_token });
      this._close(state);
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" }).end(
        "<html><body>Authorized. You can close this window and return to the app.</body></html>",
      );
    } catch (exchangeError) {
      this._close(state);
      res.writeHead(502, { "content-type": "text/plain" }).end(`token exchange failed: ${exchangeError.message}`);
    }
  }

  async _exchange(flow, code) {
    const body = new URLSearchParams({
      grant_type: "authorization_code",
      code,
      client_id: flow.clientId,
      redirect_uri: flow.redirectUri,
      code_verifier: flow.verifier,
    });
    const response = await fetch(flow.tokenUrl, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
      body,
    });
    if (!response.ok) throw new Error(`token endpoint returned ${response.status}`);
    const payload = await response.json();
    return {
      access_token: payload.access_token,
      refresh_token: payload.refresh_token ?? null,
      token_type: payload.token_type ?? "Bearer",
      expires_at: payload.expires_in ? Date.now() + payload.expires_in * 1000 : null,
    };
  }
}

function base64url(buffer) {
  return buffer.toString("base64").replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
