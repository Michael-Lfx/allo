import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { APP_SERVER_PROTOCOL_VERSION } from "@flowy-agent-store/protocol";
import { assertProtocolCompatible, startHost } from "./host";

describe("startHost", () => {
  it("starts on an OS-assigned loopback port and reports its URL", async () => {
    const host = await startHost();
    try {
      expect(host.port).toBeGreaterThan(0);
      expect(host.url).toBe(`http://127.0.0.1:${host.port}/`);
      expect(host.protocolVersion).toBe(APP_SERVER_PROTOCOL_VERSION);
      const response = await fetch(`${host.url.replace(/\/$/, "")}/api/health`);
      expect(response.status).toBe(200);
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

  it("refuses a non-loopback bind address", async () => {
    await expect(startHost({ host: "0.0.0.0" })).rejects.toThrow(/loopback/);
  });

  it("rejects a protocol mismatch", () => {
    expect(() => assertProtocolCompatible("fp-21")).toThrow(/protocol version mismatch/);
    expect(() => assertProtocolCompatible(APP_SERVER_PROTOCOL_VERSION)).not.toThrow();
  });
});
