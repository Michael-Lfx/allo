import {useState, useEffect, useId} from "react";
import {useTranslation} from "react-i18next";
import {useNavigate} from "react-router-dom";
import {SUPPORTED_LANGUAGES, LANGUAGE_LABELS, selectAppLanguage, type SupportedLanguage} from "../i18n";
import {SettingsGroup} from "../components/settings-group";
import type {SessionController} from "../assistant-api/session";
import {Page, Measure, Section, FormRows, FormRow, FormRowIcon, FormRowHeading, FormRowLabel, FormRowControl,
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
  useEffect(()=>{
    const handle=(event:KeyboardEvent)=>{
      if(event.key==="Escape" && !event.defaultPrevented && !document.querySelector('[role="listbox"]')) navigate("/",{replace:true});
    };
    window.addEventListener("keydown",handle);
    return ()=>window.removeEventListener("keydown",handle);
  },[navigate]);
  return (
    <Page>
    <Measure>
      <Section className="gap-8">
          <SettingsGroup title={t("title")}>
            <p>{profile?.displayName} · {profile?.plan ?? "—"}</p>
          </SettingsGroup>
        <SettingsGroup title={t("appearance.title")}>
          <AppearanceRows scale={scale} onScale={onScale}/>
        </SettingsGroup>
          <footer className="flex flex-wrap gap-2">
            <Button variant="outline" onClick={()=>navigate("/usage")}>{t("usage:title")}</Button>
            <Button variant="outline" disabled={app.view.busy} onClick={()=>void app.logout()}><LogOut/>{t("logout")}</Button>
            <Button onClick={close}>{t("common:shell.close")}</Button>
          </footer>
      </Section>
    </Measure>
    </Page>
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
