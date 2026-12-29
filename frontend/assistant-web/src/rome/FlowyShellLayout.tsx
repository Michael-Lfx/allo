import { useEffect, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { NavLink, Navigate, Route, Routes, useNavigate } from "react-router-dom";
import { BookOpen, ChartColumn, MessageCircle, TimestampProvider, UiScaleProvider,
  type UiScalePreference } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { ProfileMenu } from "./ProfileMenu";
import { Chat } from "./Chat";
import { SettingsDialog } from "./SettingsDialog";

function initialScale():UiScalePreference {
  try {
    const value = localStorage.getItem("flowy-ui-scale");
    if (value==="large" || value==="medium") return value;
  } catch { /* No persistent preferences. */ }
  return "auto";
}

export function FlowyShellLayout({app}:{app:SessionController}) {
  const {t,i18n} = useTranslation();
  const navigate = useNavigate();
  const [scale,setScale] = useState(initialScale);
  const read = () => app.view;
  const {session,snapshot,usage,capabilities} = useSyncExternalStore(app.subscribe,read,read);
  useEffect(()=>{
    function shortcut(event:KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key===",") {
        event.preventDefault();
        navigate("/settings");
      }
    }
    window.addEventListener("keydown",shortcut);
    return ()=>window.removeEventListener("keydown",shortcut);
  },[navigate]);
  if (!session?.profile) return null;
  const text = capabilities?.features.text.state ?? "unknown";
  return <TimestampProvider locale={i18n.resolvedLanguage}>
    <UiScaleProvider scale={scale}>
      <div className="workspace">
        <nav>
          <strong>Flowy PA</strong>
          <NavLink to="/" end><MessageCircle/>{t("chat")}</NavLink>
          <NavLink to="/library"><BookOpen/>{t("library")}</NavLink>
          <NavLink to="/usage"><ChartColumn/>{t("usage")}</NavLink>
          <ProfileMenu name={session.profile.displayName}/>
        </nav>
        <main>
          <Routes>
            <Route path="/" element={<div className="chat-page">
              <div className="chat-context">
                <span>{t("text")} · {t(text==="available"?"available":text==="denied"?"pa.feature.denied":"pa.feature.checking")}</span>
                {!snapshot ? t("unconfirmed") : snapshot.tasks.length===0 ?
                  t("empty") : snapshot.tasks.map(task=><span key={task.taskId}>{task.title}</span>)}
              </div>
              <Chat app={app}/>
            </div>}/>
            <Route path="/usage" element={<article>
              <h1>{t("usage")}</h1>
              <p>{t("balance")}</p>
              <output>{usage?.balance.value ?? "—"}</output>
              {usage?.balance.state==="partial" && <p>{t("partial")}</p>}
              <p>{usage?.asOf ?? "—"}</p>
            </article>}/>
            <Route path="/settings" element={<SettingsDialog app={app} scale={scale} onScale={value=>{
              setScale(value);
              try { localStorage.setItem("flowy-ui-scale",value); } catch { /* ephemeral */ }
            }}/>}/>
            <Route path="/library" element={<article><h1>{t("library")}</h1><p>{t("unconfirmed")}</p></article>}/>
            <Route path="/login" element={<Navigate to="/" replace/>}/>
            <Route path="*" element={<Navigate to="/" replace/>}/>
          </Routes>
        </main>
      </div>
    </UiScaleProvider>
  </TimestampProvider>;
}
