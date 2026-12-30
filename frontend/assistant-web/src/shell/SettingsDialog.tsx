import {useState, useRef, useId} from "react";
import {useTranslation} from "react-i18next";
import {useNavigate} from "react-router-dom";
import {SUPPORTED_LANGUAGES, LANGUAGE_LABELS, selectAppLanguage, type SupportedLanguage} from "../i18n";
import {SettingsGroup} from "../components/settings-group";
import "./settings-flat.css";
import type {SessionController} from "../assistant-api/session";
import {Dialog, DialogTitle, IconButton, ScrollArea, X, cn, Page, Measure, Section, FormRows, FormRow, FormRowIcon, FormRowHeading, FormRowLabel, FormRowControl,
 Select,SelectTrigger, SelectValue, SelectContent, SelectItem, Sun, Moon, Monitor, Languages, Palette, Button,
 type UiScalePreference, LogOut} from "@flowy/design-system";

type ThemePreference="light"|"dark"|"system";
type ScaleProps={scale:UiScalePreference;onScale:(value:UiScalePreference)=>void};
const themes=[{id:"ember",label:"Ember"},{id:"slate",label:"Slate"}];

export function SettingsDialog({app,scale,onScale}:ScaleProps & {app:SessionController}) {
  const {t}=useTranslation("settings");
  const navigate=useNavigate();
  const close=()=>navigate("/",{replace:true});
  const profile=app.view.session?.profile;
  const section = useRef<HTMLDivElement>(null);
  const [account, setAccount] = useState(false);
  const tabs = [t("appearance.title"), t("common:profile.menuLabel")];
  return (
    <Dialog open onClose={close} size="lg" data-settings-flat="" data-fills-viewport initialFocusRef={section}
      aria-describedby={undefined}
      className="flex h-[min(760px,calc(100dvh-2rem))] max-w-[946px] flex-col overflow-hidden p-0 max-sm:h-dvh max-sm:rounded-none sm:w-[calc(100vw-2rem)] sm:flex-row"
    >
      <div className="flex shrink-0 flex-col gap-3 border-border p-3 max-sm:border-b sm:w-52 sm:border-r">
        <DialogTitle className="flex h-8 items-center px-2 text-section">
          {t("title")}
        </DialogTitle>
        <nav aria-label={t("title")} className="overflow-x-auto">
          <ul className="flex gap-1 sm:flex-col">
            {tabs.map((tab, index) => {
              const active = account === (index === 1);
              return (
                <li key={tab}>
                  <button type="button" onClick={() => setAccount(index === 1)}
                    aria-current={active ? "page" : undefined}
                    className={cn(
                      "flex h-8 w-full items-center rounded-8 px-2 text-ui whitespace-nowrap transition-colors duration-150",
                      active
                        ? "bg-accent text-foreground"
                        : "text-muted-foreground hover:bg-accent hover:text-foreground",
                    )}
                  >
                    {tab}
                  </button>
                </li>
              );
            })}
          </ul>
        </nav>
      </div>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-app-canvas">
        <div className="flex h-12 shrink-0 items-center px-4 max-sm:hidden sm:h-14 sm:px-6 sm:pr-12 lg:pl-8">
          <h2 className="truncate text-title text-foreground">{tabs[account ? 1 : 0]}</h2>
        </div>
        <ScrollArea className="min-h-0 flex-1" viewportRef={section} viewportProps={{ tabIndex: -1 }}
          viewportClassName="sm:[&>div>[data-slot=page]]:pt-0">
          <Page>
            <Measure>
              <Section className="gap-8">
                {account ? (
                  <SettingsGroup title={profile?.displayName} className="wrap-anywhere">
                    <p>{profile?.plan ?? "—"}</p>
                  </SettingsGroup>
                ) : (
                  <AppearanceRows scale={scale} onScale={onScale}/>
                )}
                <footer className="flex flex-wrap gap-2">
                  <Button variant="outline" onClick={()=>navigate("/usage")}>{t("usage:title")}</Button>
                  <Button variant="outline" disabled={app.view.busy} onClick={()=>void app.logout()}><LogOut/>{t("logout")}</Button>
                </footer>
              </Section>
            </Measure>
          </Page>
        </ScrollArea>
      </div>
      <IconButton label={t("common:shell.close")} size="sm"
        className="absolute top-7 right-4 -mr-[var(--control-action-offset-sm)] -translate-y-1/2 sm:right-5 lg:right-7"
        onClick={close} icon={<X aria-hidden />}
      />
    </Dialog>
  );
}

function useTheme(){
  const root=document.documentElement;
  const [theme,change]=useState(root.dataset.theme ?? "ember");
  const [preference,update]=useState<ThemePreference>(()=>{
    try {
      const value=localStorage.getItem("flowy-theme");
      if(value==="light" || value==="dark") return value;
    } catch { /* ephemeral */ }
    return "system";
  });
  function setTheme(name:string){
    if(!themes.some(t=>t.id===name)) return;
    root.dataset.theme=name;
    change(name);
    try {localStorage.setItem("flowy-theme-name",name);} catch { /* ephemeral */ }
  }
  function setPreference(value:ThemePreference){
    update(value);
    root.classList.toggle("dark",value==="dark" || (value==="system" && matchMedia("(prefers-color-scheme: dark)").matches));
    try {localStorage.setItem("flowy-theme",value);} catch { /* ephemeral */ }
  }
  return {theme,setTheme,themes,preference,setPreference};
}

function AppearanceRows({scale,onScale}:ScaleProps) {
  const { t, i18n } = useTranslation("settings");
  const { theme, setTheme, themes, preference, setPreference } = useTheme();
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
        <FormRowIcon><Monitor /></FormRowIcon>
        <FormRowHeading><FormRowLabel htmlFor={uid+"-scale"}>{t("scale")}</FormRowLabel></FormRowHeading>
        <FormRowControl>
          <Select value={scale} onValueChange={v=>onScale(v as UiScalePreference)}>
            <SelectTrigger id={uid+"-scale"} aria-label={t("scale")}><SelectValue/></SelectTrigger>
            <SelectContent position="popper" align="end">
              <SelectItem value="auto">{t("appearance.mode.system")}</SelectItem>
              <SelectItem value="medium">{t("normal")}</SelectItem>
              <SelectItem value="large">{t("large")}</SelectItem>
            </SelectContent>
          </Select>
        </FormRowControl>
      </FormRow>
    </FormRows>
  );
}
