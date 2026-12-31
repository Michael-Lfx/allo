import { useEffect, useRef, useState } from "react";
import { INSTALLATIONS_UNKNOWN_RETRY_WINDOW_MS } from "./lib/connections-offline";
import type { ApiConnection, Kind } from "./lib/connections-offline";

export interface InstallStep {
  unavailable: boolean;
  /** The guardian pressed Connect on this page. */
  watch: () => void;
  /** A connect this page showed finished. */
  connected: () => void;
}

// PA has no installation handoff. Notify only the page that watched the connection.
export function useInstallStep(kind: Kind, connections: readonly ApiConnection[]): InstallStep {
  const [unavailable,setUnavailable] = useState(false);
  const own = connections.filter((entry) => entry.connectionKind === kind.kind);
  const install = own.find((entry) => entry.install)?.install;
  const url = install?.url ?? null;
  const installations = install?.installations ?? null;
  const account = kind.accounts[0];
  const state = account ? (account.status.state === "broken" ? "broken" : "connected") : null;

  const [justConnected, setJustConnected] = useState(false);
  // The list can show the new account before the setup's last poll, which
  // removes Connect, so the page notices the change too. Only a connect this
  // page started or showed counts, not one from another browser that a refresh
  // happens to bring.
  const unconnected = useRef(state === null);
  const watched = useRef(false);
  if (own.some((entry) => Object.keys(entry.setups).length > 0)) watched.current = true;
  useEffect(() => {
    if (unconnected.current && watched.current && state === "connected") {
      setJustConnected(true);
    }
    unconnected.current = state === null;
    watched.current = false;
  }, [state]);
  useEffect(() => {
    if (!justConnected) return;
    const expire = setTimeout(() => setJustConnected(false), INSTALLATIONS_UNKNOWN_RETRY_WINDOW_MS);
    return () => clearTimeout(expire);
  }, [justConnected]);
  useEffect(() => {
    if (!justConnected || state !== "connected" || installations === null) return;
    setJustConnected(false);
    setUnavailable(installations === 0 && !!url);
  }, [justConnected, state, installations, url]);

  return {
    unavailable,
    watch: () => {
      setUnavailable(false);
      watched.current = true;
    },
    connected: () => {
      setJustConnected(true);
    },
  };
}
