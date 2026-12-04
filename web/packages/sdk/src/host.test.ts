import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { APP_SERVER_PROTOCOL_VERSION } from "@flowy-agent-store/protocol";
import { assertProtocolCompatible, startHost } from "./host";

describe("startHost (memory transport, default)", () => {
  it("starts with no socket and dispatches directly", async () => {
    const host = await startHost();
    try {
      expect(host.transport).toBe("memory");
      expect(host.url).toBeUndefined();
      expect(host.port).toBeUndefined();
      expect(host.protocolVersion).toBe(APP_SERVER_PROTOCOL_VERSION);
      const init = (await host.dispatch?.("initialize", {
        protocol_version: APP_SERVER_PROTOCOL_VERSION,
        client: { name: "host-test", version: "1" },
      })) as { protocol_version: string };
      expect(init.protocol_version).toBe(APP_SERVER_PROTOCOL_VERSION);
    } finally {
      await host.close();
    }
  });

  it("surfaces a wire-shaped error from dispatch", async () => {
    const host = await startHost();
    try {
      await expect(host.dispatch?.("store/resources", { snapshot_id: "nope" })).rejects.toMatchObject({
        code: "not_found",
      });
    } finally {
      await host.close();
    }
  });

  it("owns a temp data dir and removes it on close", async () => {
    const host = await startHost();
    const dataDir = host.dataDir;
    expect(host.ownsDataDir).toBe(true);
    expect(existsSync(dataDir)).toBe(true);
    await host.close();
    expect(existsSync(dataDir)).toBe(false);
    await host.closed;
  });

  it("keeps a caller-provided data dir", async () => {
    const dataDir = await mkdtemp(join(tmpdir(), "sdk-host-test-"));
    const host = await startHost({ dataDir });
    try {
      expect(host.ownsDataDir).toBe(false);
      expect(host.dataDir).toBe(dataDir);
    } finally {
      await host.close();
    }
    expect(existsSync(dataDir)).toBe(true);
    await rm(dataDir, { recursive: true, force: true });
  });

  it("close is idempotent", async () => {
    const host = await startHost();
    await Promise.all([host.close(), host.close()]);
    await host.close();
    await host.closed;
  });
});

describe("startHost (ws transport)", () => {
  it("binds loopback, reports the URL and serves health", async () => {
    const host = await startHost({ transport: "ws" });
    try {
      expect(host.transport).toBe("ws");
      expect(host.port).toBeGreaterThan(0);
      expect(host.url).toBe(`http://127.0.0.1:${host.port}/`);
      const response = await fetch(`${host.url?.replace(/\/$/, "")}/api/health`);
      expect(response.status).toBe(200);
    } finally {
      await host.close();
    }
  });

  it("refuses a non-loopback bind address", async () => {
    await expect(startHost({ transport: "ws", host: "0.0.0.0" })).rejects.toThrow(/loopback/);
  });
});

describe("assertProtocolCompatible", () => {
  it("rejects a different fingerprint", () => {
    expect(() => assertProtocolCompatible("fp-21")).toThrow(/protocol version mismatch/);
    expect(() => assertProtocolCompatible(APP_SERVER_PROTOCOL_VERSION)).not.toThrow();
  });
});
