/**
 * In-memory transport: call the host's method table directly.
 *
 * The host and the SDK live in one process, so a loopback socket is pure
 * overhead (measured: 0.083 ms per no-op RPC, plus a listening port and the
 * Windows firewall prompt that can come with it). This transport removes the
 * port while keeping the client contract — `AppServerClient` cannot tell the
 * difference, because what it sends is still `(method, params)` and what it gets
 * back is still the wire result or an `AppServerError`.
 *
 * Trade-off, stated where it matters: the default path is no longer the wire, so
 * protocol drift is caught by the wire tests (`transport: "ws"`) rather than by
 * every single call. `launchHarness({ transport: "ws" })` exists for exactly
 * that, and the e2e suite exercises both.
 */

import type {
  NotificationListener,
  Transport,
  TransportLifecycleListener,
} from "@flowy-agent-store/client";
import { AppServerError, TransportError } from "@flowy-agent-store/protocol";

/** What the host's `dispatch()` throws: `{ code, message, details }`. */
export interface DispatchError extends Error {
  code?: string;
  details?: Record<string, unknown>;
}

export type Dispatch = (method: string, params: unknown) => Promise<unknown>;

export class MemoryTransport implements Transport {
  private closed = false;
  private listeners = new Set<NotificationListener>();

  constructor(private readonly dispatch: Dispatch) {}

  async connect(): Promise<void> {
    if (this.closed) throw new TransportError("connect", "transport is closed");
  }

  async request<T>(method: string, params: unknown): Promise<T> {
    if (this.closed) throw new TransportError("send", `transport is closed (${method})`);
    try {
      return (await this.dispatch(method, params)) as T;
    } catch (error) {
      const failure = error as DispatchError;
      throw new AppServerError({
        code: failure?.code ?? "internal_error",
        message: failure?.message ?? String(error),
        details: failure?.details ?? {},
        request_id: `${method}#memory`,
        retryable: false,
      });
    }
  }

  /** Fire-and-forget. The host has no server-side notifications to emit. */
  notify(_method: string, _params: unknown): void {
    // Intentionally empty: `initialized` is the only notification the client
    // sends, and the in-memory host does not gate on it.
  }

  onNotification(listener: NotificationListener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  onLifecycle(listener: TransportLifecycleListener): () => void {
    listener("open");
    return () => undefined;
  }

  close(): void {
    this.closed = true;
    this.listeners.clear();
  }
}
