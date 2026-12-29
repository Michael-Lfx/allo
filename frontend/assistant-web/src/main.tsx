import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { InfoDialog, Moon, Sun } from "@flowy/design-system";
import { isDesktopEnvironment } from "@flowy/desktop-bridge";
import "@flowy/design-system/styles.css";
import "./shell.css";

const copy = {
  "zh-CN": {
    palette: "切换主题", mode: "切换明暗模式",
    locked: "工作区已锁定",
    details: "运行信息",
    description: "此版本尚未接入登录。登录前，聊天、任务和文件均不可用。",
    environment: "运行环境",
    desktop: "桌面应用",
    web: "浏览器",
    close: "关闭",
  },
  en: {
    palette: "Switch theme", mode: "Toggle dark mode",
    locked: "Workspace locked",
    details: "Runtime details",
    description: "Sign-in is not available in this build. Chats, tasks and files stay locked until you sign in.",
    environment: "Environment",
    desktop: "Desktop app",
    web: "Browser",
    close: "Close",
  },
};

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
  const [language, setLanguage] = useState<keyof typeof copy>(
    navigator.language.startsWith("zh") ? "zh-CN" : "en",
  );
  const text = copy[language];
  const alternate = language === "en" ? "zh-CN" : "en";
  useEffect(() => { document.documentElement.lang = language; }, [language]);

  return (
    <main>
      <div className="preferences">
        <button aria-label={text.palette} onClick={() => changeTheme(theme === "ember" ? "slate" : "ember", dark)}>
          {theme === "ember" ? "Ember" : "Slate"}
        </button>
        <button aria-label={text.mode} aria-pressed={dark} onClick={() => changeTheme(theme, !dark)}>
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
        <h1>Flowy PA</h1>
        <p>{text.locked}</p>
        <InfoDialog title={text.details} description={text.description} closeLabel={text.close}>
          <dl>
            <dt>{text.environment}</dt>
            <dd>{isDesktopEnvironment() ? text.desktop : text.web}</dd>
          </dl>
        </InfoDialog>
      </section>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><App /></StrictMode>);
