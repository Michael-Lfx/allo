import { ThemeProvider, useTheme } from "./hooks/use-theme";
import { LoginPage } from "./auth/LoginPage";
import { StrictMode, useEffect } from "react";
import { createRoot } from "react-dom/client";
import { InfoDialog, Moon, Sun } from "@flowy/design-system";
import { isDesktopEnvironment } from "@flowy/desktop-bridge";
import "@flowy/design-system/styles.css";
import "./shell.css";

import { useTranslation } from "react-i18next";
import "./i18n";

function App() {
  const { theme, setTheme, resolved, setPreference } = useTheme();
  const dark = resolved === "dark";
  const { t, i18n } = useTranslation("common");
  const language = i18n.resolvedLanguage === "zh-CN" ? "zh-CN" : "en";
  useEffect(() => { document.documentElement.lang = language; }, [language]);

  return (
    <>
      <LoginPage />
      <div className="preferences">
        <button aria-label={t("shell.palette")} onClick={() => setTheme(theme === "ember" ? "slate" : "ember")}>
          {theme === "ember" ? "Ember" : "Slate"}
        </button>
        <button aria-label={t("shell.mode")} aria-pressed={dark} onClick={() => setPreference(dark ? "light" : "dark")}>
          {dark ? <Moon size={17} /> : <Sun size={17} />}
        </button>
      </div>
      <section className="runtime-status">
        <InfoDialog title={t("shell.details")} description={t("shell.description")} closeLabel={t("shell.close")}>
          <dl>
            <dt>{t("shell.environment")}</dt>
            <dd>{isDesktopEnvironment() ? t("shell.desktop") : t("shell.web")}</dd>
          </dl>
        </InfoDialog>
      </section>
    </>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><ThemeProvider><App /></ThemeProvider></StrictMode>);
