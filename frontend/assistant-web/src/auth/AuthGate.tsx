import { AuthScreen } from "../components/auth-screen";
import { useSyncExternalStore, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { LoginPage } from "./LoginPage";

export function AuthGate({ app, children }: { app: SessionController; children?: ReactNode }) {
  const { t } = useTranslation("auth");
  const read = () => app.view;
  const { session, error, busy } = useSyncExternalStore(app.subscribe, read, read);
  if (session?.state === "signedIn" && session.profile) return <>{children}</>;
  const login = session?.state === "signedOut" || session?.state === "reauthRequired";
  if (login) return <LoginPage app={app} />;
  return (
    <AuthScreen title={t("common:shell.locked")}>
      <p role="status" className="mb-4 text-ui text-muted-foreground">
        {t(
          error === "logout"
            ? "login.exitFailed"
            : error === "exitChanged"
              ? "login.exitChanged"
              : "login.check",
        )}
      </p>
      <Button disabled={busy} onClick={() => void app.retryIdentity()}>
        {t(
          error === "logout"
            ? "login.retryCleanup"
            : error === "exitChanged"
              ? "login.confirmCurrent"
              : "login.retry",
        )}
      </Button>
    </AuthScreen>
  );
}
