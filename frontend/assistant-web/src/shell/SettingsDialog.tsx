import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import { Button, Dialog, DialogTitle, DialogDescription, LogOut, type UiScalePreference } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";

export function SettingsDialog({app,scale,onScale}:{app:SessionController; scale:UiScalePreference;
  onScale:(value:UiScalePreference)=>void}) {
  const {t,i18n} = useTranslation("settings");
  const navigate = useNavigate();
  const close = () => navigate("/",{replace:true});
  const root = document.documentElement;
  const [theme,setTheme] = useState(root.dataset.theme ?? "ember");
  const [dark,setDark] = useState(root.classList.contains("dark"));
  const profile = app.view.session?.profile;
  return <Dialog open onClose={close} ariaLabel={t("title")} className="preferences-dialog">
    <DialogTitle>{t("title")}</DialogTitle>
    <DialogDescription>{profile?.displayName} · {profile?.plan ?? "—"}</DialogDescription>
    <label>{t("appearance.theme.title")}
      <select value={theme} onChange={({target:{value}})=>{
        setTheme(value); root.dataset.theme=value;
        try { localStorage.setItem("flowy-theme-name",value); } catch { /* ephemeral */ }
      }}><option value="ember">Ember</option><option value="slate">Slate</option></select>
    </label>
    <label>{t("appearance.mode.title")}
      <select value={dark?"dark":"light"} onChange={({target:{value}})=>{
        setDark(value==="dark"); root.classList.toggle("dark",value==="dark");
        try { localStorage.setItem("flowy-theme",value); } catch { /* ephemeral */ }
      }}>
        <option value="light">{t("appearance.mode.light")}</option>
        <option value="dark">{t("appearance.mode.dark")}</option>
      </select>
    </label>
    <label>{t("appearance.language.title")}
      <select value={i18n.resolvedLanguage} onChange={({target:{value}})=>{
        void i18n.changeLanguage(value);
        try { localStorage.setItem("flowy-language",value); } catch { /* ephemeral */ }
      }}><option value="zh-CN">简体中文</option><option value="en">English</option></select>
    </label>
    <label>{t("scale")}
      <select value={scale} onChange={e=>onScale(e.target.value as UiScalePreference)}>
        <option value="auto">{t("appearance.mode.system")}</option>
        <option value="medium">{t("normal")}</option>
        <option value="large">{t("large")}</option>
      </select>
    </label>
    <Button variant="outline" onClick={()=>navigate("/usage")}>{t("usage:title")}</Button>
    <p>{t("shortcut")}</p>
    <footer>
      <Button variant="outline" onClick={()=>void app.logout()}><LogOut/>{t("logout")}</Button>
      <Button onClick={close}>{t("common:shell.close")}</Button>
    </footer>
  </Dialog>;
}
