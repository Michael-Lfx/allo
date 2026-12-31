import { ChatListLayoutRow } from "../../components/chat-list-layout-row";
import { ProfileNames } from "../../components/profile-names";
import { useRef, useId, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { SUPPORTED_LANGUAGES, LANGUAGE_LABELS, selectAppLanguage, type SupportedLanguage } from "../../i18n";
import "../settings-flat.css";
import type { SessionController } from "../../assistant-api/session";
import {
  Dialog,
  DialogTitle,
  IconButton,
  ScrollArea,
  X,
  cn,
  Page,
  Measure,
  Section,
  FormRows,
  FormRow,
  FormRowIcon,
  FormRowHeading,
  FormRowLabel,
  FormRowControl,
  Select,
  SelectTrigger,
  SelectValue,
  SelectContent,
  SelectItem,
  Sun,
  Moon,
  Monitor,
  Languages,
  Palette,
  Button,
  type UiScalePreference,
  LogOut,
} from "@flowy/design-system";
import { useTheme } from "../../hooks/use-theme";
import type { ThemePreference } from "../../lib/theme";
import { SettingsGroup, SettingsGroupFooter } from "../../components/settings-group";
import { ConnectionsSection } from "../../connections/ConnectionsSection";

const shortcuts = [
  ["openSettings", "Ctrl / ⌘ + ,"],
  ["searchChats", "Ctrl / ⌘ + K"],
  ["newTopic", "Ctrl / ⌘ + Shift + O"],
  ["dismiss", "Esc"],
] as const;

function UnavailableRows({ items }: { items: string[] }) {
  const { t } = useTranslation("settings");
  return (
    <FormRows>
      {items.map((item) => (
        <FormRow key={item}>
          <FormRowHeading>
            <FormRowLabel>{t(item)}</FormRowLabel>
          </FormRowHeading>
          <FormRowControl>
            <Button size="sm" variant="outline" disabled>
              {t("unavailable")}
            </Button>
          </FormRowControl>
        </FormRow>
      ))}
    </FormRows>
  );
}

export function SettingsTabPagePaBridge({
  app,
  path,
  children,
}: {
  app: SessionController;
  path: string;
  children?: ReactNode;
}) {
  const { t } = useTranslation("settings");
  const profile = app.view.session?.profile;
  const features = app.view.capabilities?.features;
  switch (path) {
    case "/settings/connections":
      return <ConnectionsSection />;
    case "/settings/account":
      return (
        <>
          <SettingsGroup title={profile?.displayName} className="wrap-anywhere">
            <p>{profile?.plan ?? "—"}</p>
            {app.phase === "p1" && (
              <Link className="py-2 underline" to="/sessions">
                {t("activity:title")}
              </Link>
            )}
          </SettingsGroup>
          <ProfileNames displayName={profile?.displayName} />
        </>
      );
    case "/settings/models":
      return (
        <div data-settings-panel="models" className="grid gap-6">
          <Link className="underline" to="/assistants">
            {t("directory.title")}
          </Link>
          <SettingsGroup title={t("model")}>
            <UnavailableRows items={["modelChoice", "reasoning"]} />
          </SettingsGroup>
          <SettingsGroup title={t("permissions")}>
            <FormRows>
              {(["text", "upload", "parseText", "vision", "search", "fetch"] as const).map((key) => (
                <FormRow key={key} data-capability={key}>
                  <FormRowHeading>
                    <FormRowLabel>{t("features." + key)}</FormRowLabel>
                  </FormRowHeading>
                  <FormRowControl>{t("states." + (features?.[key].state ?? "unknown"))}</FormRowControl>
                </FormRow>
              ))}
            </FormRows>
            <SettingsGroupFooter>{t("scope")}</SettingsGroupFooter>
          </SettingsGroup>
          <SettingsGroup title={t("automation")}>
            <UnavailableRows items={["computerUse"]} />
          </SettingsGroup>
        </div>
      );
    case "/settings/advanced":
      return (
        <div data-settings-panel="advanced">
          <SettingsGroup title={t("pa.system")}>
            <UnavailableRows items={["diagnose", "updates"]} />
            <SettingsGroupFooter>{t("noReport")}</SettingsGroupFooter>
          </SettingsGroup>
        </div>
      );
    case "/settings/shortcuts":
      return (
        <div data-settings-panel="shortcuts" className="grid gap-6">
          <SettingsGroup title={t("keys")}>
            <dl className="divide-y divide-border">
              {shortcuts.map(([name, keys]) => (
                <div key={name} className="flex flex-wrap items-center justify-between gap-2 py-3">
                  <dt>{t(name)}</dt>
                  <dd>
                    <kbd className="rounded-6 border border-border px-2 py-1 font-mono text-aux">
                      {keys}
                    </kbd>
                  </dd>
                </div>
              ))}
            </dl>
          </SettingsGroup>
          <SettingsGroup title={t("about")}>
            <p>Flowy PA</p>
            <Link className="py-2 underline" to="/onboard">
              {t("onboard:title")}
            </Link>
          </SettingsGroup>
        </div>
      );
    default:
      return (
        <>
          <SettingsGroup title={t("appearance.title")}>{children}</SettingsGroup>
          {app.phase === "p1" && (
            <div data-voice>
              <SettingsGroup title={t("pa.voice")}>
                <UnavailableRows items={["dictation", "terms", "conversation", "recaps"]} />
                <SettingsGroupFooter>{t("noAudio")}</SettingsGroupFooter>
              </SettingsGroup>
            </div>
          )}
        </>
      );
  }
}

export function SettingsDialogPaBridge({
  app,
  close,
}: {
  app: SessionController;
  close: () => void;
}) {
  const { t } = useTranslation("settings");
  const navigate = useNavigate();
  const section = useRef<HTMLDivElement>(null);
  const { pathname } = useLocation();
  const tabs = [
    { title: t("general"), path: "/settings" },
    { title: t("account"), path: "/settings/account" },
    ...(app.phase === "p1"
      ? [
          { title: t("models"), path: "/settings/models" },
          { title: t("apps:connections"), path: "/settings/connections" },
          { title: t("pa.advanced"), path: "/settings/advanced" },
          { title: t("pa.shortcuts"), path: "/settings/shortcuts" },
        ]
      : []),
  ];
  const current =
    tabs.slice(1).find((tab) => pathname === tab.path || pathname.startsWith(tab.path + "/")) ?? tabs[0];
  return (
    <Dialog
      open
      onClose={close}
      size="lg"
      data-settings-flat=""
      data-fills-viewport
      initialFocusRef={section}
      aria-describedby={undefined}
      className="flex h-[min(760px,calc(100dvh-2rem))] max-w-[946px] flex-col overflow-hidden p-0 max-sm:h-dvh max-sm:rounded-none sm:w-[calc(100vw-2rem)] sm:flex-row"
    >
      <div className="flex shrink-0 flex-col gap-3 border-border p-3 max-sm:border-b sm:w-60 sm:border-r">
        <DialogTitle className="flex h-8 items-center px-2 text-section">{t("title")}</DialogTitle>
        <nav aria-label={t("title")} className="overflow-x-auto">
          <ul className="flex gap-1 sm:flex-col">
            {tabs.map((tab) => {
              const active = tab === current;
              return (
                <li key={tab.path}>
                  <button
                    type="button"
                    onClick={() => navigate(tab.path, { replace: true })}
                    aria-current={active ? "page" : undefined}
                    className={cn(
                      "flex h-8 w-full items-center rounded-8 px-2 text-ui whitespace-nowrap transition-colors duration-150",
                      active
                        ? "bg-accent text-foreground"
                        : "text-muted-foreground hover:bg-accent hover:text-foreground",
                    )}
                  >
                    {tab.title}
                  </button>
                </li>
              );
            })}
          </ul>
        </nav>
      </div>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-app-canvas">
        <div className="flex h-12 shrink-0 items-center px-4 max-sm:hidden sm:h-14 sm:px-6 sm:pr-12 lg:pl-8">
          <h2 className="truncate text-title text-foreground">{current.title}</h2>
        </div>
        <ScrollArea
          key={current.path}
          className="min-h-0 flex-1"
          viewportRef={section}
          viewportProps={{ tabIndex: -1 }}
          viewportClassName="sm:[&>div>[data-slot=page]]:pt-0"
        >
          <Page>
            <Measure>
              <Section className="gap-8">
                <SettingsTabPagePaBridge app={app} path={current.path}>
                  <AppearanceRows />
                </SettingsTabPagePaBridge>
                <footer className="flex flex-wrap gap-2">
                  <Button variant="outline" onClick={() => navigate("/usage")}>
                    {t("usage:title")}
                  </Button>
                  <Button variant="outline" disabled={app.view.busy} onClick={() => void app.logout()}>
                    <LogOut />
                    {t("logout")}
                  </Button>
                </footer>
              </Section>
            </Measure>
          </Page>
        </ScrollArea>
      </div>
      <IconButton
        label={t("common:shell.close")}
        size="sm"
        className="absolute top-7 right-4 -mr-[var(--control-action-offset-sm)] -translate-y-1/2 sm:right-5 lg:right-7"
        onClick={close}
        icon={<X aria-hidden />}
      />
    </Dialog>
  );
}

export function AppearanceRows() {
  const { t, i18n } = useTranslation("settings");
  const { scale, onScale, theme, setTheme, themes, preference, setPreference } = useTheme();
  const uid = useId();

  const currentLang: SupportedLanguage = (SUPPORTED_LANGUAGES as readonly string[]).includes(
    i18n.resolvedLanguage ?? "",
  )
    ? (i18n.resolvedLanguage as SupportedLanguage)
    : "en";

  const modeIcon =
    preference === "dark" ? <Moon /> : preference === "light" ? <Sun /> : <Monitor />;

  return (
    <FormRows>
      <FormRow>
        <FormRowIcon>
          <Languages />
        </FormRowIcon>
        <FormRowHeading>
          <FormRowLabel htmlFor={`${uid}-language`}>{t("appearance.language.title")}</FormRowLabel>
        </FormRowHeading>
        <FormRowControl>
          <Select value={currentLang} onValueChange={selectAppLanguage}>
            {/* `aria-label` alongside the label element: a Radix trigger is a
              `button`, and a button takes its accessible name from its own
              content, so the visible label would leave the name reading as the
              selected value. */}
            <SelectTrigger id={`${uid}-language`} aria-label={t("appearance.language.title")}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent position="popper" align="end">
              {SUPPORTED_LANGUAGES.map((lang) => (
                <SelectItem key={lang} value={lang}>
                  {LANGUAGE_LABELS[lang]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FormRowControl>
      </FormRow>

      <FormRow>
        <FormRowIcon>
          <Palette />
        </FormRowIcon>
        <FormRowHeading>
          <FormRowLabel htmlFor={`${uid}-theme`}>{t("appearance.theme.title")}</FormRowLabel>
        </FormRowHeading>
        <FormRowControl>
          <Select value={theme} onValueChange={(next) => setTheme(next)}>
            <SelectTrigger id={`${uid}-theme`} aria-label={t("appearance.theme.title")}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent position="popper" align="end">
              {themes.map((entry) => (
                <SelectItem key={entry.id} value={entry.id}>
                  {entry.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FormRowControl>
      </FormRow>

      <FormRow>
        <FormRowIcon>{modeIcon}</FormRowIcon>
        <FormRowHeading>
          <FormRowLabel htmlFor={`${uid}-mode`}>{t("appearance.mode.title")}</FormRowLabel>
        </FormRowHeading>
        <FormRowControl>
          <Select
            value={preference}
            onValueChange={(next) => setPreference(next as ThemePreference)}
          >
            <SelectTrigger id={`${uid}-mode`} aria-label={t("appearance.mode.title")}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent position="popper" align="end">
              <SelectItem value="system">
                <Monitor />
                {t("appearance.mode.system")}
              </SelectItem>
              <SelectItem value="light">
                <Sun />
                {t("appearance.mode.light")}
              </SelectItem>
              <SelectItem value="dark">
                <Moon />
                {t("appearance.mode.dark")}
              </SelectItem>
            </SelectContent>
          </Select>
        </FormRowControl>
      </FormRow>

      <FormRow>
        <FormRowIcon>
          <Monitor />
        </FormRowIcon>
        <FormRowHeading>
          <FormRowLabel htmlFor={uid + "-scale"}>{t("scale")}</FormRowLabel>
        </FormRowHeading>
        <FormRowControl>
          <Select value={scale} onValueChange={(v) => onScale(v as UiScalePreference)}>
            <SelectTrigger id={uid + "-scale"} aria-label={t("scale")}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent position="popper" align="end">
              <SelectItem value="auto">{t("appearance.mode.system")}</SelectItem>
              <SelectItem value="medium">{t("normal")}</SelectItem>
              <SelectItem value="large">{t("large")}</SelectItem>
            </SelectContent>
          </Select>
        </FormRowControl>
      </FormRow>
      <ChatListLayoutRow />
    </FormRows>
  );
}
