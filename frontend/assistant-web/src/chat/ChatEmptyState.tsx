import { useTranslation } from "react-i18next";
import { RomeLogo } from "../components/logo";

// The main chat has no app icon or quick entries.
export function DraftGreeting({ name }: { name: string }) {
  const { t } = useTranslation();
  const firstName = name.trim().split(/\s+/)[0];
  const greeting = firstName
    ? t("chatEmpty.greeting", { name: firstName })
    : t("chatEmpty.greetingFallback");
  return (
    <header className="max-w-3xl">
      <RomeLogo
        className="rome-empty-rise h-9 w-9 text-foreground"
        style={{ animationDelay: "80ms" }}
        aria-hidden
      />
      <p
        className="rome-empty-rise mt-5 text-display text-muted-foreground"
        style={{ animationDelay: "140ms", fontOpticalSizing: "auto" }}
      >
        {greeting}
      </p>
      <h1
        className="rome-empty-rise mt-1 font-serif text-[2.65rem] font-normal leading-[1.05] tracking-[-0.025em] text-foreground md:text-[3.35rem]"
        style={{ animationDelay: "200ms", fontOpticalSizing: "auto" }}
      >
        {t("chatEmpty.mainHeadline")}
      </h1>
    </header>
  );
}
