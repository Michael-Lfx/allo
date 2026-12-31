import { ThemeProvider, useTheme } from "./hooks/use-theme";
import { LoginPage } from "./auth/LoginPage";
import { StrictMode, useEffect } from "react";
import { createRoot } from "react-dom/client";
import { InfoDialog, Moon, Sun } from "@flowy/design-system";
import { desktop, isDesktopEnvironment, type Port } from "@flowy/desktop-bridge";
import "@flowy/design-system/styles.css";
import "./shell.css";

import { useTranslation } from "react-i18next";
import "./i18n";
import { mount } from "./mount";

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

export function startEntry(
  node: HTMLElement,
  options: {
    isDesktop?: boolean;
    port?: Port;
    mountDesktop?: (target: HTMLElement, port: Port) => () => void;
    mountLocked?: (target: HTMLElement) => () => void;
  } = {},
) {
  const {
    isDesktop = isDesktopEnvironment(),
    port = desktop,
    mountDesktop = (target, ipc) => mount(target, ipc),
    mountLocked = (target) => {
      const root = createRoot(target);
      root.render(<StrictMode><ThemeProvider><App /></ThemeProvider></StrictMode>);
      return () => root.unmount();
    },
  } = options;
  return isDesktop ? mountDesktop(node, port) : mountLocked(node);
}

const rootElement = typeof document !== "undefined" ? document.getElementById("root") : null;
if (rootElement) {
  startEntry(rootElement);
}
