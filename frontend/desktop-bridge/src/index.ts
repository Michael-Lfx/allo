import { isTauri } from "@tauri-apps/api/core";

// A presentation hint only. Session and authorization come from the host.
export function isDesktopEnvironment(): boolean {
  return isTauri();
}
