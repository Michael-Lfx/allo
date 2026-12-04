/**
 * Start the Agent Store host **in this process**.
 *
 * The SDK no longer spawns a runtime binary: `@flowy-agent-store/runtime-node`
 * is the host, it speaks the same `fp-22` contract on the same loopback URL,
 * and it costs ~220 KB instead of a 142 MiB executable per platform.
 *
 * What the binary used to bring, and where it lives now:
 *   - port allocation   → `port: 0`, the OS assigns it, `url` reports it
 *   - data dir          → a fresh temp dir, removed on `close()` unless the
 *                         caller passed one
 *   - startup handshake → `initialize` still happens on the socket, so the wire
 *                         contract is unchanged (`launchHarness()` connects the
 *                         same `WebSocketTransport`)
 */

import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { APP_SERVER_PROTOCOL_VERSION } from "@flowy-agent-store/protocol";

/** One MCP server the host may spawn for `connector/call` (stdio transport). */
export interface HostMcpServer {
  name?: string;
  command: string[];
  env?: Record<string, string>;
}

/** How the SDK reaches the host. */
export type HostTransport = "memory" | "ws";

export interface HostOptions {
  /** Data directory the host owns. Defaults to a fresh temp dir, removed on `close`. */
  dataDir?: string;
  /**
   * `"memory"` (default) calls the host's method table directly — no port, no
   * socket. `"ws"` binds loopback and serves the same methods over WebSocket,
   * which is what an external consumer (or a wire-level test) needs.
   */
  transport?: HostTransport;
  /** Bind address, `"ws"` only. Loopback only; the SDK refuses anything else (P0-4). */
  host?: string;
  /** Port to bind, `"ws"` only. Defaults to `0` (OS-assigned) and is reported as `port`. */
  port?: number;
  /** MCP servers registered at boot; more can be added with `connector/register`. */
  mcpServers?: Record<string, HostMcpServer>;
}

export interface HostHandle {
  /** The transport chosen at start. */
  readonly transport: HostTransport;
  /** `http://host:port` in `"ws"` mode; `undefined` in `"memory"` mode. */
  readonly url?: string;
  /** Bind host in `"ws"` mode. */
  readonly host?: string;
  /** Bound port in `"ws"` mode; `undefined` in `"memory"` mode. */
  readonly port?: number;
  /** Direct method dispatch — only in `"memory"` mode. */
  readonly dispatch?: (method: string, params: unknown) => Promise<unknown>;
  readonly dataDir: string;
  /** True when the host created the data dir (and will delete it on `close`). */
  readonly ownsDataDir: boolean;
  readonly protocolVersion: string;
  /** Settles once `close()` finished. Never rejects. */
  readonly closed: Promise<void>;
  /** Stop the server, close MCP children, remove an auto-created data dir. Idempotent. */
  close(): Promise<void>;
}

export function assertProtocolCompatible(runtimeVersion: string): void {
  if (runtimeVersion !== APP_SERVER_PROTOCOL_VERSION) {
    throw new Error(
      `protocol version mismatch: host speaks ${runtimeVersion}, SDK expects ${APP_SERVER_PROTOCOL_VERSION}`,
    );
  }
}

export async function startHost(options: HostOptions = {}): Promise<HostHandle> {
  const transport = options.transport ?? "memory";
  const host = options.host ?? "127.0.0.1";
  if (transport === "ws" && host !== "127.0.0.1" && host !== "::1" && host !== "localhost") {
    throw new Error(`refusing to bind the host outside loopback: ${host}`);
  }

  const ownsDataDir = options.dataDir === undefined;
  const dataDir = ownsDataDir ? await mkdtemp(join(tmpdir(), "agent-store-sdk-")) : (options.dataDir as string);

  const runtime = await import("@flowy-agent-store/runtime-node");
  // `memory` has no HTTP routes, so store assets are published as absolute
  // `file://` URLs instead of `/api/app-server/store/...`.
  const instance =
    transport === "memory"
      ? await runtime.createService({ dataDir, mcpServers: options.mcpServers ?? {}, assetBase: "file" })
      : await runtime.createHost({ dataDir, host, port: options.port ?? 0, mcpServers: options.mcpServers ?? {} });

  try {
    assertProtocolCompatible(instance.protocolVersion);
  } catch (error) {
    await instance.close();
    if (ownsDataDir) await rm(dataDir, { recursive: true, force: true }).catch(() => undefined);
    throw error;
  }

  let resolveClosed: () => void = () => undefined;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });

  let closing: Promise<void> | null = null;
  const handle: HostHandle = {
    transport,
    ...(transport === "ws"
      ? { url: (instance as { url: string }).url, host, port: (instance as { port: number }).port }
      : { dispatch: (instance as { dispatch: HostHandle["dispatch"] }).dispatch }),
    dataDir,
    ownsDataDir,
    protocolVersion: instance.protocolVersion,
    closed,
    close: () => {
      closing ??= (async () => {
        try {
          await instance.close();
        } finally {
          if (ownsDataDir) await rm(dataDir, { recursive: true, force: true }).catch(() => undefined);
          resolveClosed();
        }
      })();
      return closing;
    },
  };
  return handle;
}
