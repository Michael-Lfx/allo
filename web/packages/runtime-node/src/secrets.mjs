// Connector credential store.
//
// Rules this file exists to enforce:
//   * a secret value never crosses the wire — reads return key names and the
//     `configured` flag, never plaintext (protocol `ConnectorCredential`);
//   * values are encrypted at rest with a key that lives outside the state file,
//     so copying `runtime-state.json` leaks nothing;
//   * the key file is created 0600 and is never regenerated silently, because a
//     new key would silently orphan every stored credential.

import { createCipheriv, createDecipheriv, randomBytes } from "node:crypto";
import { promises as fs } from "node:fs";
import { existsSync } from "node:fs";
import path from "node:path";

export class SecretStore {
  constructor(dataDir) {
    this.dataDir = path.resolve(dataDir);
    this.keyFile = path.join(this.dataDir, "secret.key");
    this.file = path.join(this.dataDir, "secrets.json");
    this.entries = {};
    this.key = null;
  }

  async load() {
    await fs.mkdir(this.dataDir, { recursive: true });
    if (existsSync(this.keyFile)) {
      this.key = await fs.readFile(this.keyFile);
    } else {
      this.key = randomBytes(32);
      await fs.writeFile(this.keyFile, this.key, { mode: 0o600 });
      // Windows ignores POSIX modes; re-assert through chmod where supported.
      await fs.chmod(this.keyFile, 0o600).catch(() => undefined);
    }
    if (existsSync(this.file)) {
      this.entries = JSON.parse(await fs.readFile(this.file, "utf8"));
    }
    return this;
  }

  /** Key names stored for a connector — never the values. */
  keys(connectorId) {
    return Object.keys(this.entries[connectorId]?.fields ?? {}).sort();
  }

  has(connectorId) {
    return this.keys(connectorId).length > 0;
  }

  /** Decrypted values, for injecting into a spawned server's environment. */
  values(connectorId) {
    const out = {};
    for (const [key, blob] of Object.entries(this.entries[connectorId]?.fields ?? {})) {
      out[key] = this._decrypt(blob);
    }
    return out;
  }

  /** `values` is `{ KEY: "plaintext" }`; empty string stores nothing. */
  async set(connectorId, values) {
    const fields = this.entries[connectorId]?.fields ?? {};
    for (const [key, value] of Object.entries(values ?? {})) {
      if (value === null || value === undefined || value === "") continue;
      fields[key] = this._encrypt(String(value));
    }
    this.entries[connectorId] = { fields, updated_at: new Date().toISOString() };
    await this.save();
    return this.keys(connectorId);
  }

  /** Clear the named keys, or every key when `keys` is empty/absent. */
  async clear(connectorId, keys) {
    const fields = this.entries[connectorId]?.fields ?? {};
    const targets = keys?.length ? keys : Object.keys(fields);
    for (const key of targets) delete fields[key];
    if (Object.keys(fields).length === 0) delete this.entries[connectorId];
    else this.entries[connectorId] = { fields, updated_at: new Date().toISOString() };
    await this.save();
    return targets;
  }

  async save() {
    await fs.writeFile(this.file, JSON.stringify(this.entries, null, 2), "utf8");
  }

  _encrypt(plaintext) {
    const iv = randomBytes(12);
    const cipher = createCipheriv("aes-256-gcm", this.key, iv);
    const data = Buffer.concat([cipher.update(plaintext, "utf8"), cipher.final()]);
    return {
      v: 1,
      iv: iv.toString("base64"),
      tag: cipher.getAuthTag().toString("base64"),
      data: data.toString("base64"),
    };
  }

  _decrypt(blob) {
    const decipher = createDecipheriv("aes-256-gcm", this.key, Buffer.from(blob.iv, "base64"));
    decipher.setAuthTag(Buffer.from(blob.tag, "base64"));
    return Buffer.concat([decipher.update(Buffer.from(blob.data, "base64")), decipher.final()]).toString("utf8");
  }
}
