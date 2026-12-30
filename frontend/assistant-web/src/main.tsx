import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { InfoDialog, Moon, Sun } from "@flowy/design-system";
import { isDesktopEnvironment } from "@flowy/desktop-bridge";
import "@flowy/design-system/styles.css";
import "./shell.css";

import { useTranslation } from "react-i18next";
import "./i18n";

function App() {
  const root = document.documentElement;
  const [theme, setTheme] = useState(root.dataset.theme ?? "ember");
  const [dark, setDark] = useState(root.classList.contains("dark"));
  function changeTheme(name: string, night: boolean) {
    root.dataset.theme = name;
    root.classList.toggle("dark", night);
    setTheme(name);
    setDark(night);
    try {
      localStorage.setItem("flowy-theme-name", name);
      localStorage.setItem("flowy-theme", night ? "dark" : "light");
    } catch { /* Preferences stay in memory. */ }
  }
  const { t, i18n } = useTranslation("common");
  const language = i18n.resolvedLanguage === "zh-CN" ? "zh-CN" : "en";
  function setLanguage(value: string) {
    void i18n.changeLanguage(value);
    try { localStorage.setItem("flowy-language", value); } catch { /* In-memory only. */ }
  }
  const alternate = language === "en" ? "zh-CN" : "en";
  useEffect(() => { document.documentElement.lang = language; }, [language]);

  return (
    <main className="locked-shell">
      <div className="preferences">
        <button aria-label={t("shell.palette")} onClick={() => changeTheme(theme === "ember" ? "slate" : "ember", dark)}>
          {theme === "ember" ? "Ember" : "Slate"}
        </button>
        <button aria-label={t("shell.mode")} aria-pressed={dark} onClick={() => changeTheme(theme, !dark)}>
          {dark ? <Moon size={17} /> : <Sun size={17} />}
        </button>
      </div>
      <button className="language" lang={alternate} onClick={() => setLanguage(alternate)}>
        {alternate === "en" ? "English" : "简体中文"}
      </button>
      <section>
        <svg aria-hidden="true" viewBox="0 0 80 80" width="80" fill="none"
          stroke="currentColor" strokeWidth="8" strokeLinecap="round">
          <path d="M14 37C32 37 23 15 47 15H65M14 51C39 51 31 29 49 29H60M14 65C47 65 41 43 53 43" />
        </svg>
        <h1>{t("appName")}</h1>
        <p>{t("shell.locked")}</p>
        <InfoDialog title={t("shell.details")} description={t("shell.description")} closeLabel={t("shell.close")}>
          <dl>
            <dt>{t("shell.environment")}</dt>
            <dd>{isDesktopEnvironment() ? t("shell.desktop") : t("shell.web")}</dd>
          </dl>
        </InfoDialog>
      </section>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><App /></StrictMode>);
