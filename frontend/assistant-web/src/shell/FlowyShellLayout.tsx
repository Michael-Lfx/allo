import { useEffect, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { NavLink, Navigate, Route, Routes, useNavigate } from "react-router-dom";
import { BookOpen, ChartColumn, MessageCircle, TimestampProvider, UiScaleProvider,
  type UiScalePreference } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { FileContext } from "../files/OutputsPanel";
import { FileView } from "../files/FileView";
import { ProjectDashboard } from "../usage-dashboard/ProjectDashboard";
import { Library } from "../library/Library";
import { ProfileMenu } from "./ProfileMenu";
import { FreeGrid } from "./FreeGrid";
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
  const {session} = useSyncExternalStore(app.subscribe,read,read);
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
  const files=app.files;
  const workspace=app.phase==="p1";
  useEffect(()=>{
    if (!files) return;
    void files.listen(()=>{
      const target=files.dropTarget;
      if (target===undefined || !["","#/"].includes(location.hash) ||
          document.querySelector('[role="dialog"]') || app.features(target)?.upload.state!=="available") return;
      const status=app.inputs?.get(target)?.status;
      if(status!=="pending" && status!=="unknown") return target;
    }).catch(()=>{files.dropTarget=undefined;});
  },[app,files]);
  if (!session?.profile) return null;
  return <TimestampProvider locale={i18n.resolvedLanguage}>
    <UiScaleProvider scale={scale}>
      <div className="workspace">
        <nav>
          <strong>Flowy PA</strong>
          <NavLink to="/" end><MessageCircle/>{t(workspace?"chat":"overview")}</NavLink>
          {workspace && <NavLink to="/library"><BookOpen/>{t("library")}</NavLink>}
          <NavLink to="/usage"><ChartColumn/>{t("usage")}</NavLink>
          <ProfileMenu name={session.profile.displayName}/>
        </nav>
        <main>
          <FileContext.Provider value={app}>
          {files && <FileView files={files}/>}
          <Routes>
            <Route path="/" element={workspace?<FreeGrid app={app}/>:<article>
              <h1>{session.profile.displayName}</h1>
              <p>{t("accountOnly")}</p>
              <h2>{t("tasks")}</h2>
              <p>{app.view.snapshot?.tasks.length===0?t("empty"):t("unconfirmed")}</p>
            </article>}/>
            <Route path="/usage" element={<ProjectDashboard app={app}/>}/>
            <Route path="/settings" element={<SettingsDialog app={app} scale={scale} onScale={value=>{
              setScale(value);
              try { localStorage.setItem("flowy-ui-scale",value); } catch { /* ephemeral */ }
            }}/>}/>
            {workspace && <Route path="/library" element={<Library app={app}/>}/>}
            <Route path="/login" element={<Navigate to="/" replace/>}/>
            <Route path="*" element={<Navigate to="/" replace/>}/>
          </Routes>
          </FileContext.Provider>
        </main>
      </div>
    </UiScaleProvider>
  </TimestampProvider>;
}
