import { useEffect } from "react";
import { QueryClientProvider } from "@tanstack/react-query";
import { HashRouter } from "react-router-dom";
import { useTranslation } from "react-i18next";
import type { SessionController } from "./assistant-api/session";
import { AuthGate } from "./rome/AuthGate";
import { FlowyShellLayout } from "./rome/FlowyShellLayout";
import "./workspace.css";
import "@flowy/design-system/markdown.css";

export function Workspace({app}:{app:SessionController}) {
  const {i18n} = useTranslation();
  useEffect(()=>{ document.documentElement.lang = i18n.resolvedLanguage ?? "en"; },[i18n.resolvedLanguage]);
  useEffect(()=>{
    void app.start();
    const resume = () => {
      if (document.visibilityState === "visible" && !app.view.busy) void app.start();
    };
    document.addEventListener("visibilitychange",resume);
    return ()=>{
      document.removeEventListener("visibilitychange",resume);
      app.stop();
    };
  },[app]);
  return <QueryClientProvider client={app.cache}>
    <HashRouter><AuthGate app={app}><FlowyShellLayout app={app}/></AuthGate></HashRouter>
  </QueryClientProvider>;
}
