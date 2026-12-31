export type ThemePreference = "light" | "dark" | "system";
export type ResolvedTheme = "light" | "dark";
export type ThemeName = "ember" | "slate";
export const themes: { id: ThemeName; label: string }[] = [
  { id: "ember", label: "Ember" },
  { id: "slate", label: "Slate" },
];

export function readStoredPreference(): ThemePreference {
  try {
    const raw = localStorage.getItem("flowy-theme");
    if (raw === "light" || raw === "dark") return raw;
  } catch { /* Storage may be disabled. */ }
  return "system";
}

export function readStoredThemeName(): ThemeName {
  return document.documentElement.dataset.theme === "slate" ? "slate" : "ember";
}

export function systemPrefersDark(): boolean {
  if (typeof window === "undefined" || !window.matchMedia) return false;
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

export function applyTheme(resolved: ResolvedTheme): void {
  document.documentElement.classList.toggle("dark", resolved === "dark");
}

export function applyThemeName(theme: ThemeName): void {
  document.documentElement.dataset.theme = theme;
}
