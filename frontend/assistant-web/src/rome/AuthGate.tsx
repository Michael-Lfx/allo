import { useSyncExternalStore, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { LoginPage } from "./LoginPage";

export function AuthGate({app,children}:{app:SessionController; children?:ReactNode}) {
  const {t} = useTranslation("auth");
  const read = () => app.view;
  const {session,error,busy} = useSyncExternalStore(app.subscribe,read,read);
  if (session?.state === "signedIn" && session.profile) return <>{children}</>;
  const login = session?.state === "signedOut" || session?.state === "reauthRequired";
  return <main className="identity">
    <div className="identity-card">
      <svg aria-hidden="true" viewBox="0 0 80 80" width="58" fill="none"
        stroke="currentColor" strokeWidth="8" strokeLinecap="round">
        <path d="M14 37C32 37 23 15 47 15H65M14 51C39 51 31 29 49 29H60M14 65C47 65 41 43 53 43" />
      </svg>
      {login ? <LoginPage app={app} /> : <>
        <h1>{t("common:shell.locked")}</h1>
        <p role="status">{t(error==="logout"?"login.exitFailed":error==="exitChanged"?"login.exitChanged":"login.check")}</p>
        <Button disabled={busy} onClick={()=>void app.retryIdentity()}>
          {t(error==="logout"?"login.retryCleanup":error==="exitChanged"?"login.confirmCurrent":"login.retry")}
        </Button>
      </>}
    </div>
  </main>;
}
