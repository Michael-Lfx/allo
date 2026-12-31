import { UiScaleProvider, useUiScale, type UiScalePreference } from "@flowy/design-system";
import { useCallback, useContext, useEffect, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { ThemeContext, type ThemeContextValue } from "./theme-context";
import {
  applyTheme,
  applyThemeName,
  themes,
  readStoredPreference,
  readStoredThemeName,
  systemPrefersDark,
  type ResolvedTheme,
  type ThemeName,
  type ThemePreference,
} from "../lib/theme";

function initialScale(): UiScalePreference {
  try {
    const value = localStorage.getItem("flowy-ui-scale");
    if (value === "large" || value === "medium") return value;
  } catch { /* No persistent preferences. */ }
  return "auto";
}

function RootScale() {
  const scale = useUiScale();
  useEffect(() => {
    const root = document.documentElement;
    const previous = root.getAttribute("data-ui-scale");
    root.setAttribute("data-ui-scale", scale);
    return () => {
      if (previous === null) root.removeAttribute("data-ui-scale");
      else root.setAttribute("data-ui-scale", previous);
    };
  }, [scale]);

  return null;
}

export function ThemeProvider({ children }: { children: ReactNode }) {
  const [scale, setScale] = useState(initialScale);
  const onScale = useCallback((value: UiScalePreference) => {
    setScale(value);
    try { localStorage.setItem("flowy-ui-scale", value); } catch { /* In-memory only. */ }
  }, []);
  const [preference, setPreferenceState] = useState<ThemePreference>(() => readStoredPreference());
  const [systemDark, setSystemDark] = useState<boolean>(() => systemPrefersDark());
  const [theme, setThemeState] = useState<ThemeName>(() => readStoredThemeName());

  const resolved: ResolvedTheme = useMemo(() => {
    if (preference === "light" || preference === "dark") return preference;
    return systemDark ? "dark" : "light";
  }, [preference, systemDark]);

  useEffect(() => {
    applyTheme(resolved);
  }, [resolved]);

  useEffect(() => {
    applyThemeName(theme);
  }, [theme]);

  useEffect(() => {
    if (typeof window === "undefined" || !window.matchMedia) return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = (event: MediaQueryListEvent) => setSystemDark(event.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  const setPreference = useCallback((next: ThemePreference) => {
    setPreferenceState(next);
    try { localStorage.setItem("flowy-theme", next); } catch { /* In-memory only. */ }
  }, []);

  const setTheme = useCallback((name: string) => {
    const next = themes.find(entry => entry.id === name)?.id;
    if (!next) return;
    setThemeState(next);
    try { localStorage.setItem("flowy-theme-name", next); } catch { /* In-memory only. */ }
  }, []);

  const value = useMemo<ThemeContextValue>(
    () => ({ preference, resolved, setPreference, theme, setTheme, themes, scale, onScale }),
    [preference, resolved, setPreference, theme, setTheme, scale, onScale],
  );

  return (
    <ThemeContext.Provider value={value}>
      <UiScaleProvider scale={scale}>
        <RootScale />
        {children}
      </UiScaleProvider>
    </ThemeContext.Provider>
  );
}

export function useTheme(): ThemeContextValue {
  const ctx = useContext(ThemeContext);
  if (!ctx) throw new Error("useTheme must be used inside a ThemeProvider");
  return ctx;
}
