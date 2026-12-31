import { ProfileNames } from "../../components/profile-names";
import {Link} from "react-router-dom";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Button, FormRow, FormRowControl, FormRowHeading, FormRowLabel, FormRows } from "@flowy/design-system";
import type { SessionController } from "../../assistant-api/session";
import { SettingsGroup, SettingsGroupFooter } from "../../components/settings-group";
import { ConnectionsSection } from "../../connections/ConnectionsSection";

const shortcuts = [
  ["openSettings","Ctrl / ⌘ + ,"], ["searchChats","Ctrl / ⌘ + K"],
  ["newTopic","Ctrl / ⌘ + Shift + O"], ["dismiss","Esc"],
] as const;

function UnavailableRows({items}:{items:string[]}) {
  const {t}=useTranslation("settings");
  return <FormRows>{items.map(item=>
    <FormRow key={item}>
      <FormRowHeading><FormRowLabel>{t(item)}</FormRowLabel></FormRowHeading>
      <FormRowControl><Button size="sm" variant="outline" disabled>{t("unavailable")}</Button></FormRowControl>
    </FormRow>
  )}</FormRows>;
}

export function SettingsTabPage({app,path,children}:{app:SessionController;path:string;children:ReactNode}) {
  const {t}=useTranslation("settings");
  const profile=app.view.session?.profile;
  const features=app.view.capabilities?.features;
  switch(path) {
    case "/settings/connections": return <ConnectionsSection/>;
    case "/settings/account": return <><SettingsGroup title={profile?.displayName} className="wrap-anywhere">
      <p>{profile?.plan ?? "—"}</p>
      {app.phase==="p1" && <Link className="py-2 underline" to="/sessions">{t("activity:title")}</Link>}
    </SettingsGroup><ProfileNames displayName={profile?.displayName}/></>;
    case "/settings/models": return <div data-settings-panel="models" className="grid gap-6">
      <Link className="underline" to="/assistants">{t("directory.title")}</Link>
      <SettingsGroup title={t("model")}>
        <UnavailableRows items={["modelChoice","reasoning"]}/>
      </SettingsGroup>
      <SettingsGroup title={t("permissions")}>
        <FormRows>{(["text","upload","parseText","vision","search","fetch"] as const).map(key=>
          <FormRow key={key} data-capability={key}>
            <FormRowHeading><FormRowLabel>{t("features."+key)}</FormRowLabel></FormRowHeading>
            <FormRowControl>{t("states."+(features?.[key].state??"unknown"))}</FormRowControl>
          </FormRow>
        )}</FormRows>
        <SettingsGroupFooter>{t("scope")}</SettingsGroupFooter>
      </SettingsGroup>
      <SettingsGroup title={t("automation")}><UnavailableRows items={["computerUse"]}/></SettingsGroup>
    </div>;
    case "/settings/advanced": return <div data-settings-panel="advanced">
      <SettingsGroup title={t("pa.system")}>
        <UnavailableRows items={["diagnose","updates"]}/>
        <SettingsGroupFooter>{t("noReport")}</SettingsGroupFooter>
      </SettingsGroup>
    </div>;
    case "/settings/shortcuts": return <div data-settings-panel="shortcuts" className="grid gap-6">
      <SettingsGroup title={t("keys")}>
        <dl className="divide-y divide-border">{shortcuts.map(([name,keys])=>
          <div key={name} className="flex flex-wrap items-center justify-between gap-2 py-3">
            <dt>{t(name)}</dt><dd><kbd className="rounded-6 border border-border px-2 py-1 font-mono text-aux">{keys}</kbd></dd>
          </div>
        )}</dl>
      </SettingsGroup>
      <SettingsGroup title={t("about")}><p>Flowy PA</p><Link className="py-2 underline" to="/onboard">{t("onboard:title")}</Link></SettingsGroup>
    </div>;
    default: return <>
      <SettingsGroup title={t("appearance.title")}>{children}</SettingsGroup>
      {app.phase==="p1" && <div data-voice>
        <SettingsGroup title={t("pa.voice")}>
          <UnavailableRows items={["dictation","terms","conversation","recaps"]}/>
          <SettingsGroupFooter>{t("noAudio")}</SettingsGroupFooter>
        </SettingsGroup>
      </div>}
    </>;
  }
}
