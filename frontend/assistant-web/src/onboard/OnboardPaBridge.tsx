import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { Button } from "@flowy/design-system";
import { AppearanceRows } from "../shell/SettingsDialog";

export function OnboardPaBridge() {
  const { t } = useTranslation("onboard");
  const [step, setStep] = useState(0);
  const steps = ["welcome", "appearance", "ready"];
  return (
    <div data-onboard className="mx-auto flex min-h-full max-w-xl flex-col justify-center gap-5 p-4 sm:p-8">
      <header className="space-y-3 text-center">
        <h1 className="text-title">{t("title")}</h1>
        <progress className="w-full" max={steps.length} value={step + 1} aria-label={t("title")} />
      </header>
      <section className="space-y-5 rounded-12 border border-border bg-surface p-5 sm:p-8">
        <h2 aria-live="polite" className="text-section">
          {t(steps[step])}
        </h2>
        {step === 1 ? (
          <AppearanceRows />
        ) : (
          <p className="text-muted-foreground">{t(step === 0 ? "intro" : "unavailable")}</p>
        )}
        <div className="flex flex-wrap justify-end gap-2">
          {step > 0 && (
            <Button variant="outline" onClick={() => setStep(step - 1)}>
              {t("back")}
            </Button>
          )}
          {step < steps.length - 1 ? (
            <Button onClick={() => setStep(step + 1)}>{t("next")}</Button>
          ) : (
            <Button disabled>{t("finish")}</Button>
          )}
        </div>
      </section>
      <Link to="/" className="self-center text-ui underline">
        {t("chat")}
      </Link>
    </div>
  );
}
