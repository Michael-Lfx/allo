import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Input,
  FieldGroup,
  Field,
  FieldLabel,
  InputOTP,
  InputOTPGroup,
  InputOTPSlot,
  REGEXP_ONLY_DIGITS,
} from "@flowy/design-system";
import { AuthScreen, AuthError } from "../components/auth-screen";
import type { SessionController } from "../assistant-api/session";

export function LoginPage({ app }: { app?: SessionController }) {
  const { t } = useTranslation("auth");
  const [email, setEmail] = useState("");
  const [code, setCode] = useState("");
  const { challengeId, busy, error } = app?.view ?? {};
  const screen = (
    <AuthScreen title={t("login.title")}>
      <form
        className="w-full text-left"
        autoComplete="off"
        onSubmit={(event) => {
          event.preventDefault();
          if (!app || busy || app.view.busy || (challengeId ? code.length !== 6 : !email.trim())) return;
          if (challengeId) {
            setCode("");
            void app.finish(code);
          } else void app.begin(email);
        }}
      >
        <FieldGroup>
          <Field data-invalid={error === "invalid" || error === "invalidEmail" || undefined}>
            {challengeId ? (
              <>
                <FieldLabel htmlFor="otp">{t("login.code")}</FieldLabel>
                <InputOTP
                  id="otp"
                  type="password"
                  autoComplete="off"
                  inputMode="numeric"
                  maxLength={6}
                  pattern={REGEXP_ONLY_DIGITS}
                  value={code}
                  onChange={setCode}
                  disabled={busy || !app}
                >
                  <InputOTPGroup>
                    {Array.from({ length: 6 }, (_, index) => (
                      <InputOTPSlot key={index} index={index} size="sm" masked />
                    ))}
                  </InputOTPGroup>
                </InputOTP>
                <Button
                  type="button"
                  variant="ghost"
                  disabled={busy || !app}
                  onClick={() => {
                    setCode("");
                    app?.resetChallenge();
                  }}
                >
                  {t("login.change")}
                </Button>
              </>
            ) : (
              <>
                <FieldLabel htmlFor={app ? "email" : "locked-email"}>{t("login.email")}</FieldLabel>
                <Input
                  id={app ? "email" : "locked-email"}
                  required
                  type="email"
                  value={email}
                  disabled={busy || !app}
                  autoComplete="off"
                  placeholder="name@example.com"
                  onChange={(event) => setEmail(event.currentTarget.value)}
                />
              </>
            )}
          </Field>
          {error && (
            <AuthError>
              {t(
                error === "invalid"
                  ? "login.invalid"
                  : error === "invalidEmail"
                    ? "login.invalidEmail"
                    : "login.errorFallback",
              )}
            </AuthError>
          )}
          <Button
            type="submit"
            aria-busy={busy || undefined}
            className="w-full touch-target"
            disabled={!app || busy || (challengeId ? code.length !== 6 : !email.trim())}
          >
            {t(busy ? "login.signingIn" : challengeId ? "login.submit" : "login.send")}
          </Button>
        </FieldGroup>
      </form>
    </AuthScreen>
  );
  if (!app) return screen;
  return (
    <div className="contents
      [@media(max-height:520px)]:[&>main]:h-dvh
      [@media(max-height:520px)]:[&>main>div:first-child]:min-h-0
      [@media(max-height:520px)]:[&>main>div:first-child]:items-start
      [@media(max-height:520px)]:[&>main>div:first-child]:overflow-y-auto
      [@media(max-height:520px)]:[&>main>div:first-child]:py-3
      [@media(max-height:520px)]:[&>main>div:last-child]:shrink-0">
      {screen}
    </div>
  );
}
