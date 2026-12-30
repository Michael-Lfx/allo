import { useEffect, useState } from "react";
import { QueryClientProvider } from "@tanstack/react-query";
import { HashRouter } from "react-router-dom";
import { useTranslation } from "react-i18next";
import type { SessionController } from "./assistant-api/session";
import { AuthGate } from "./auth/AuthGate";
import { FlowyShellLayout } from "./shell/FlowyShellLayout";
import "./workspace.css";

export function Workspace({app}:{app:SessionController}) {
  const {i18n} = useTranslation();
  useEffect(()=>{
    const media=matchMedia("(prefers-color-scheme: dark)");
    const update=()=>{
      try {
        const mode=localStorage.getItem("flowy-theme");
        if(mode!=="light" && mode!=="dark") document.documentElement.classList.toggle("dark",media.matches);
      } catch { /* Keep the session preference. */ }
    };
    media.addEventListener("change",update);
    return ()=>media.removeEventListener("change",update);
  },[]);
  const [hidden,setHidden]=useState(()=>document.visibilityState!=="visible");
  useEffect(()=>{ document.documentElement.lang = i18n.resolvedLanguage ?? "en"; },[i18n.resolvedLanguage]);
  useEffect(()=>{
    const visibility=()=>{
      const background=document.visibilityState!=="visible";
      // Unmount portal content before wake. Keep an outstanding identity
      // operation serialized, but release all signed-in UI subscriptions.
      if (background) {
        setHidden(true);
        if (!app.view.busy && !app.view.challengeId) app.suspend();
      } else {
        if (!app.view.busy) void app.start();
        setHidden(false);
      }
    };
    visibility();
    const resume = () => {
      if (document.visibilityState === "visible" && !app.view.busy && (app.view.session || app.view.error)) void app.start();
    };
    const timer=window.setInterval(()=>{
      if (document.visibilityState==="visible") void app.reconcile();
    },15000);
    document.addEventListener("visibilitychange",visibility);
    window.addEventListener("focus",resume);
    window.addEventListener("online",resume);
    return ()=>{
      document.removeEventListener("visibilitychange",visibility);
      window.clearInterval(timer);
      window.removeEventListener("focus",resume);
      window.removeEventListener("online",resume);
      app.suspend();
    };
  },[app]);
  if (hidden) return null;
  return <QueryClientProvider client={app.cache}>
    <HashRouter><AuthGate app={app}><FlowyShellLayout app={app}/></AuthGate></HashRouter>
  </QueryClientProvider>;
}
