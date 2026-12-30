// Only persist shell geometry. Never store user or workspace data.
export function readStored(key: string) {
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
  return null;
}
export function writeStored(key: string, value: string | null) {
  try {
    switch (key) {
      case "rome-sidebar-names":
        localStorage.setItem("flowy-sidebar-names", value ?? "1");
        break;
      case "rome-sidebar-collapsed":
        localStorage.setItem("flowy-sidebar-collapsed", value ?? "0");
        break;
      case "rome-sidebar-chats-width":
        localStorage.setItem("flowy-sidebar-width", value ?? "");
        break;
    }
  } catch {
    /* ephemeral */
  }
}
