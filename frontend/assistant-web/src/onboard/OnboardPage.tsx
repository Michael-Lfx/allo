import { Link } from "react-router-dom";
import { AppearanceRows } from "../shell/SettingsDialog";
import { useState } from "react";
import { useForm } from "./lib/onboard-offline";
import { useTranslation } from "react-i18next";
import { Eye, EyeOff } from "@flowy/design-system";
import { z } from "./lib/onboard-offline";

import { RomeLogo } from "./lib/onboard-offline";
import { Button } from "@flowy/design-system";
import { Field, FieldError, FieldGroup, FieldLabel, FormError } from "@flowy/design-system";
import { Input } from "@flowy/design-system";
// PA is already signed in. The original account fields are read-only until BG-030.
export function OnboardPage() {
  const { t } = useTranslation("onboard");
  const [step,setStep]=useState(0);
  const steps=["welcome","appearance","ready"];
  return (
    <main data-onboard className="flex min-h-dvh items-center justify-center bg-surface-muted px-4 pb-[calc(3rem+var(--rome-safe-area-bottom))] pt-[calc(3rem+var(--rome-safe-area-top))]">
      <div className="w-full max-w-xl">
        <div className="mb-2 flex items-center justify-center gap-2 text-foreground">
          <RomeLogo className="h-7 w-7" aria-hidden />
          <h1 className="text-title">{t("page.title")}</h1>
        </div>
        <p className="mb-7 text-center text-ui text-muted-foreground">{t("intro")}</p>
        <div className="rounded-12 border border-border bg-surface p-6 shadow-1 sm:p-8">
          <progress className="h-1.5 w-full overflow-hidden rounded-full appearance-none bg-muted [&::-webkit-progress-bar]:bg-muted [&::-webkit-progress-value]:bg-primary [&::-moz-progress-bar]:bg-primary" max={steps.length} value={step+1} aria-label={t("title")} />
          <h2 className="my-4 text-section" aria-live="polite">{t(steps[step])}</h2>
          {step===0 ? <>
            <p className="mb-3 text-ui text-muted-foreground">{t("accountUnavailable")}</p>
            <AccountStep />
          </> : step===1 ? <AppearanceRows /> : <p>{t("unavailable")}</p>}
          <div className="mt-4 flex flex-wrap items-center justify-end gap-2">
            <Link to="/" className="mr-auto text-ui underline">{t("chat")}</Link>
            {step>0 && <Button variant="outline" onClick={()=>setStep(step-1)}>{t("back")}</Button>}
            {step<steps.length-1 ? <Button onClick={()=>setStep(step+1)}>{t("next")}</Button> :
              <Button disabled>{t("finish")}</Button>}
          </div>
        </div>
      </div>
    </main>
  );
}

function AccountStep() {
  const { t } = useTranslation("onboard");
  const [serverError, setServerError] = useState("");
  const [showPassword, setShowPassword] = useState(false);

  const schema = z.object({
    userId: z.string().trim().min(1, t("account.errorUsernameRequired")),
    password: z.string().min(8, t("account.errorPasswordTooShort")),
  });

  const form = useForm({
    defaultValues: { userId: "", password: "" },
    validators: { onChange: schema, onSubmit: schema },
    onSubmit: async () => setServerError(t("accountUnavailable")),
  });

  return (
    <form
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        void form.handleSubmit();
      }}
    >
      <fieldset disabled>
      <FieldGroup>
        <form.Field name="userId">
          {(field) => {
            const invalid = field.state.meta.isTouched && field.state.meta.errors.length > 0;
            return (
              <Field data-invalid={invalid || undefined}>
                <FieldLabel htmlFor={field.name}>{t("account.username")}</FieldLabel>
                <Input
                  id={field.name}
                  name={field.name}
                  type="text"
                  autoComplete="off"
                  value={field.state.value}
                  onChange={(event) => field.handleChange(event.target.value)}
                  onBlur={field.handleBlur}
                  aria-invalid={invalid || undefined}
                  aria-describedby={invalid ? `${field.name}-error` : undefined}
                />
                <FieldError
                  id={`${field.name}-error`}
                  errors={invalid ? field.state.meta.errors : undefined}
                />
              </Field>
            );
          }}
        </form.Field>

        <form.Field name="password">
          {(field) => {
            const invalid = field.state.meta.isTouched && field.state.meta.errors.length > 0;
            const hintId = `${field.name}-hint`;
            const errorId = `${field.name}-error`;
            return (
              <Field data-invalid={invalid || undefined}>
                <FieldLabel htmlFor={field.name}>{t("account.password")}</FieldLabel>
                <div className="relative">
                  <Input
                    id={field.name}
                    name={field.name}
                    type={showPassword ? "text" : "password"}
                    autoComplete="off"
                    value={field.state.value}
                    onChange={(event) => field.handleChange(event.target.value)}
                    onBlur={field.handleBlur}
                    aria-invalid={invalid || undefined}
                    aria-describedby={invalid ? errorId : hintId}
                    className="pr-10"
                  />
                  <button
                    type="button"
                    onClick={() => setShowPassword((v) => !v)}
                    aria-label={
                      showPassword ? t("account.hidePassword") : t("account.showPassword")
                    }
                    aria-pressed={showPassword}
                    className="absolute inset-y-0 right-0 flex items-center px-3 text-subtle-foreground transition-colors hover:text-foreground focus:outline-none focus:ring-1 focus:ring-ring focus:ring-offset-0 rounded-8"
                  >
                    {showPassword ? (
                      <EyeOff className="h-4 w-4" aria-hidden />
                    ) : (
                      <Eye className="h-4 w-4" aria-hidden />
                    )}
                  </button>
                </div>
                {invalid ? (
                  <FieldError id={errorId} errors={field.state.meta.errors} />
                ) : (
                  <p id={hintId} className="text-aux text-subtle-foreground">
                    {t("account.passwordHint")}
                  </p>
                )}
              </Field>
            );
          }}
        </form.Field>

        {serverError && <FormError>{serverError}</FormError>}

        <form.Subscribe<boolean> selector={(state) => state.isSubmitting}>
          {(isSubmitting) => (
            <Button type="submit" size="md" disabled={isSubmitting} className="w-full touch-target">
              {isSubmitting ? t("account.submitting") : t("account.submit")}
            </Button>
          )}
        </form.Subscribe>
      </FieldGroup>
      </fieldset>
    </form>
  );
}
