import { SessionsPage } from "../sessions/SessionsPage";
import { OnboardPage } from "../onboard/OnboardPage";
import { AssistantsPage } from "../assistants/AssistantsPage";
import AppsIndexPage from "../apps/AppsIndexPage";
import AppDetailPage from "../apps/AppDetailPage";
import AppFullPage from "../apps/AppFullPage";
import AppEmbeddedPage from "../apps/AppEmbeddedPage";
import AppInstallConfirmPage from "../apps/AppInstallConfirmPage";
import AppRemixConfirmPage from "../apps/AppRemixConfirmPage";
import { TaskList } from "../tasks/TaskList";
import { MemoryPage } from "../memory/MemoryPage";
import RoutineDetailPage from "../routines/RoutineDetailPage";
import RoutinesPage from "../routines/RoutinesPage";
import ConnectAccountPage from "../connections/ConnectAccountPage";
import { ViewedChats } from "./ChatSearchDialog";
import type { Transcript } from "../assistant-api/transcript";
import { useMemo, lazy, Suspense, useRef, useEffect, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Navigate, Route, Routes, useNavigate } from "react-router-dom";
import { TimestampProvider } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { FileContext } from "../files/OutputsPanel";
import { FileView } from "../files/FileView";
import { ProjectDashboard } from "../usage-dashboard/ProjectDashboard";
import { Library } from "../library/Library";
import { RomeShellLayout } from "./RomeShellLayout";
import { PageShell, PageHeader, PageBody } from "./PageShell";
import { FreeGrid } from "./FreeGrid";
import { useSettingsBackdrop } from "../hooks/use-settings-backdrop";
import { SettingsDialog } from "./SettingsDialog";

const MorningBrief = lazy(async()=>({default:(await import("@flowy/morning-brief")).MorningBriefApp}));

function BriefPage({app,epoch}:{app:SessionController;epoch:string}) {
  const navigate=useNavigate();
  const active=useRef(false);
  useEffect(()=>{
    active.current=true;
    return ()=>{active.current=false;};
  },[]);
  const {i18n}=useTranslation();
  const port=app.briefPort;
  if (!port) return null;
  const current=()=>active.current && port===app.briefPort;
  return <Suspense fallback={<progress/>}>
    <MorningBrief locale={i18n.resolvedLanguage} key={epoch} port={port} epoch={epoch}
      onSessionInvalid={()=>{ if(current()) void app.start(); }}
      openSource={async source=>{
        await app.openBriefSource(source,current);
        if(current()) navigate("/");
      }}/>
  </Suspense>;
}

export function FlowyShellLayout({app}:{app:SessionController}) {
  const {t,i18n} = useTranslation();
  const navigate = useNavigate();
  const { settingsOpen, backdrop, close } = useSettingsBackdrop();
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
  const viewed=useMemo(()=>new Set<Transcript>(),[files]);
  const workspace=app.phase==="p1";
  useEffect(()=>{
    if (!files) return;
    void files.listen(position=>{
      let target=files.dropTarget;
      if (position) {
        const node=document.elementFromPoint(position.x/window.devicePixelRatio,position.y/window.devicePixelRatio);
        const area=node?.closest<HTMLElement>("[data-upload-target]");
        if (!area || area.closest("[inert],[hidden]")) return;
        target=area.dataset.uploadTarget || null;
        if (target!==null && target!==app.targetTask) return;
      }
      if (target===undefined || !["","#/"].includes(location.hash) ||
          document.querySelector('[role="dialog"]') || app.features(target)?.upload.state!=="available") return;
      const status=app.inputs?.get(target)?.status;
      if(status!=="pending" && status!=="unknown") return target;
    }).catch(()=>{files.dropTarget=undefined;});
  },[app,files]);
  if (!session?.profile) return null;
  return <TimestampProvider locale={i18n.resolvedLanguage}>
    <ViewedChats.Provider value={viewed}>
    <RomeShellLayout key={session.epoch} app={app}>
      <div className="pa-route min-w-0 flex-1 overflow-auto">
        <FileContext.Provider value={app}>
        {files && <FileView files={files}/>}
        <Routes location={backdrop}>
          <Route path="/" element={workspace?<FreeGrid app={app}/>:<PageShell>
            <PageBody>
              <PageHeader title={session.profile.displayName} description={t("accountOnly")}/>
              <section>
                <h2>{t("tasks")}</h2>
                <p className="text-muted-foreground">{app.view.snapshot?.tasks.length===0?t("empty"):t("unconfirmed")}</p>
              </section>
            </PageBody>
          </PageShell>}/>
          {app.briefPort && <Route path="/apps/morning-brief" element={<BriefPage app={app} epoch={session.epoch}/>}/>}
          {app.briefPort && <Route path="/full/apps/morning-brief" element={<BriefPage app={app} epoch={session.epoch}/>}/>}
          {app.briefPort && <Route path="/apps" element={<AppsIndexPage/>}/>}
          {app.briefPort && <Route path="/app-details/:appId" element={<AppDetailPage/>}/>}
          {app.briefPort && <Route path="/full/apps/:appId/*" element={<AppFullPage/>}/>}
          {app.briefPort && <Route path="/apps/:appId/*" element={<AppEmbeddedPage/>}/>}
          {app.briefPort && <Route path="/install-app/:handle/:slug?" element={<AppInstallConfirmPage/>}/>}
          {app.briefPort && <Route path="/remix-app" element={<AppRemixConfirmPage/>}/>}
          {workspace && <Route path="/connect-account" element={<ConnectAccountPage/>}/>}
          <Route path="/usage" element={<ProjectDashboard app={app}/>}/>
          {workspace && <Route path="/assistants" element={<AssistantsPage/>}/>}
          {workspace && <Route path="/onboard" element={<OnboardPage/>}/>}
          {workspace && <Route path="/sessions/*" element={<SessionsPage/>}/>}
          {workspace && <Route path="/tasks" element={<PageShell><PageBody>
            <section data-task-center className="space-y-5">
              <PageHeader title={t("tasks")} />
              <TaskList variant="center" tasks={app.view.snapshot?.tasks} queue={app.inputs}
                selected={app.targetTask ?? null} open={id => { app.selectTask(id); navigate("/"); }} />
            </section>
          </PageBody></PageShell>}/>}
          {workspace && <Route path="/memory" element={<MemoryPage/>}/>}
          {workspace && <Route path="/routines" element={<RoutinesPage/>}/>}
          {workspace && <Route path="/routines/:id" element={<RoutineDetailPage/>}/>}
          {workspace && <Route path="/library" element={<Library app={app}/>}/>}
          <Route path="/login" element={<Navigate to="/" replace/>}/>
          <Route path="*" element={<Navigate to="/" replace/>}/>
        </Routes>
        {settingsOpen && <SettingsDialog app={app} close={close}/>}
        </FileContext.Provider>
      </div>
    </RomeShellLayout>
    </ViewedChats.Provider>
  </TimestampProvider>;
}
