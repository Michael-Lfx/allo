/**
 * `@flowy-agent-store/sdk` — start the Agent Store host **in process**, connect
 * over loopback, hand back a ready `AppServerClient`.
 *
 * The object `launchHarness` resolves to **is** that client (doc `31`): the
 * `conversations` / `store` / `agents` surface sits on it directly, and the host
 * it owns is reachable as `host` / `handshake` / `close()`.
 *
 * No native binary is involved: the host is `@flowy-agent-store/runtime-node`,
 * which speaks the same `fp-22` contract on the same loopback URL. That keeps
 * the wire shape (and therefore `@flowy-agent-store/client`) unchanged while
 * removing the process, the per-platform executable and the readiness handshake.
 */
import {
  AppServerClient,
  WebSocketTransport,
  isLoopbackUrl,
  type Transport,
} from "@flowy-agent-store/client";
import type {
  ClientCapabilities,
  ClientInfo,
  InitializeResult,
} from "@flowy-agent-store/protocol";
import {
  exportAgent,
  exportTeam,
  materializePack,
  type ExportDeps,
  type ExportOptions,
  type ExportResult,
  type MarketStore,
  type MaterializeOptions,
} from "./export";
import { assertProtocolCompatible, startHost, type HostHandle, type HostMcpServer, type HostOptions, type HostTransport } from "./host";
import { MemoryTransport } from "./memory-transport";
import {
  materializeInstalled,
  type InstalledMaterializeDeps,
  type MaterializeInstalledOptions,
  type MaterializeInstalledResult,
} from "./materialize-installed";

export {
  assertProtocolCompatible,
  startHost,
  MemoryTransport,
  type HostHandle,
  type HostMcpServer,
  type HostOptions,
  type HostTransport,
};
export {
  exportAgent,
  exportTeam,
  materializeInstalled,
  materializePack,
  type ExportDeps,
  type ExportOptions,
  type ExportResult,
  type InstalledMaterializeDeps,
  type MaterializeInstalledOptions,
  type MaterializeInstalledResult,
  type MarketStore,
  type MaterializeOptions,
};

export interface HarnessOptions extends HostOptions {
  client: ClientInfo;
  capabilities?: ClientCapabilities;
  token?: string;
  requestTimeoutMs?: number;
}

/**
 * A connected `AppServerClient` that **owns the host it started** (doc `31`
 * §5 方案 B).
 *
 * Every `AppServerClient` member is available directly — `conversations`,
 * `store`, `agents`, `onNotification`, … — because a factory that returned a
 * *wrapper* was the lie this shape removes.
 */
export interface Harness extends AppServerClient {
  /** The in-process host: `url` / `dataDir` / `closed` / `close`. */
  readonly host: HostHandle;
  /**
   * Root URL of the App Server (`http://host:port`), for resolving relative
   * store asset routes via `harness.store.avatarUrl(item)`.
   */
  readonly serverRootUrl: string;
  /**
   * The handshake response captured at launch (**never null**).
   *
   * Not named `initializeResult`: that is a private field of the base class
   * (`client.ts`), and the base's public `initializeInfo` is the *current*
   * connection state — it goes back to `null` after `close()`. This member is
   * the snapshot that proves which protocol fingerprint the session was
   * admitted under.
   */
  readonly handshake: InitializeResult;
  /** Unsubscribe → close the transport → stop the host → remove an auto-created data dir. */
  close(): Promise<void>;
}

/**
 * Start a loopback host with its own data dir and return a connected,
 * initialized client. Rejects non-loopback contact outright (P0-4): this entry
 * point only ever dials the host it just started.
 */
export async function launchHarness(options: HarnessOptions): Promise<Harness> {
  const host = await startHost(options);

  // `memory` calls the host's method table directly; `ws` dials the loopback the
  // host just bound. Both hand `AppServerClient` the same `Transport` shape.
  let transport: Transport;
  let serverRootUrl: string;
  if (host.transport === "memory" && host.dispatch) {
    transport = new MemoryTransport(host.dispatch);
    // No server to resolve against: the host already publishes absolute
    // `file://` asset URLs, so this base is only a fallback.
    serverRootUrl = `file://${host.dataDir.replace(/\\/g, "/")}`;
  } else {
    serverRootUrl = (host.url ?? "").replace(/\/$/, "");
    const wsUrl = `${serverRootUrl.replace(/^http/, "ws")}/api/app-server/ws`;
    if (!isLoopbackUrl(wsUrl)) {
      await host.close();
      throw new Error(`refusing to connect outside loopback: ${wsUrl}`);
    }
    transport = new WebSocketTransport(wsUrl, {
      requestTimeoutMs: options.requestTimeoutMs,
      token: options.token,
    });
  }

  const client = new AppServerClient({
    transport,
    client: options.client,
    capabilities: options.capabilities,
    baseUrl: serverRootUrl,
  });
  // Capture the base method **before** the assignment below shadows it:
  // `client.close` resolves through the own property afterwards, so calling it
  // from inside the new `close` would recurse until the stack blows.
  const closeTransport = client.close.bind(client);
  try {
    const handshake = await client.connect();
    let closed = false;
    return Object.assign(client, {
      host,
      serverRootUrl,
      handshake,
      close: async (): Promise<void> => {
        if (closed) return;
        closed = true;
        closeTransport();
        await host.close();
      },
    }) as Harness;
  } catch (error) {
    client.close();
    await host.close();
    throw error;
  }
}
