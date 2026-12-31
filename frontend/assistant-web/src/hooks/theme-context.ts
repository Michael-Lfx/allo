import type { UiScalePreference } from "@flowy/design-system";
import { createContext } from "react";
import type { ResolvedTheme, ThemeName, ThemePreference } from "../lib/theme";

export interface ThemeContextValue {
  scale: UiScalePreference;
  onScale: (value: UiScalePreference) => void;
  preference: ThemePreference;
  resolved: ResolvedTheme;
  setPreference: (next: ThemePreference) => void;
  theme: ThemeName;
  setTheme: (next: string) => void;
  themes: { id: ThemeName; label: string }[];
}

// Keep context identity stable when theme definitions hot-reload.
export const ThemeContext = createContext<ThemeContextValue | null>(null);
