// Only persist shell geometry. Never store user or workspace data.
const memoryStore = new Map<string, string>();

export function readStored(key: string): string | null {
  try {
    switch (key) {
      case "rome-sidebar-names":
        return localStorage.getItem("flowy-sidebar-names");
      case "rome-sidebar-collapsed":
        return localStorage.getItem("flowy-sidebar-collapsed");
      case "rome-sidebar-chats-width":
        return localStorage.getItem("flowy-sidebar-width");
    }
  } catch {
    /* ephemeral */
  }
  return memoryStore.get(key) ?? null;
}

export function writeStored(key: string, value: string | null) {
  try {
    switch (key) {
      case "rome-sidebar-names":
        localStorage.setItem("flowy-sidebar-names", value ?? "1");
        return;
      case "rome-sidebar-collapsed":
        localStorage.setItem("flowy-sidebar-collapsed", value ?? "0");
        return;
      case "rome-sidebar-chats-width":
        localStorage.setItem("flowy-sidebar-width", value ?? "");
        return;
    }
  } catch {
    /* ephemeral */
  }
  if (value === null) memoryStore.delete(key);
  else memoryStore.set(key, value);
}

export function readStoredJson(key: string): unknown {
  const raw = readStored(key);
  if (raw === null) return null;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

export function writeStoredJson(key: string, value: unknown): void {
  try {
    writeStored(key, JSON.stringify(value));
  } catch {
    /* ephemeral */
  }
}
