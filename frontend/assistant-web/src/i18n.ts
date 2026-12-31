import onboard from "./locales/en/onboard.json";
import zhOnboard from "./locales/zh-CN/onboard.json";
import activity from "./locales/en/activity.json";
import zhActivity from "./locales/zh-CN/activity.json";
import apps from "./locales/en/apps.json";
import zhApps from "./locales/zh-CN/apps.json";
import routines from "./locales/en/routines.json";
import zhRoutines from "./locales/zh-CN/routines.json";
import i18n from "i18next";
import Detector from "i18next-browser-languagedetector";
import { initReactI18next } from "react-i18next";
import usage from "./usage-dashboard/en/usage.json";
import zhUsage from "./usage-dashboard/zh-CN/usage.json";
import common from "./locales/en/common.json";
import settings from "./locales/en/settings.json";
import auth from "./locales/en/auth.json";
import zhCommon from "./locales/zh-CN/common.json";
import zhSettings from "./locales/zh-CN/settings.json";
import zhAuth from "./locales/zh-CN/auth.json";
import chat from "./locales/en/chat.json";
import zhChat from "./locales/zh-CN/chat.json";
import files from "./locales/en/files.json";
import zhFiles from "./locales/zh-CN/files.json";

const detector = new Detector();
detector.addDetector({
  name: "preference",
  lookup() {
    try {
      const value = localStorage.getItem("flowy-language");
      if (value === "en" || value === "zh-CN") return value;
    } catch { /* Continue with browser preference. */ }
    return undefined;
  },
});

void i18n.use(detector).use(initReactI18next).init({
  resources: {
    en: { apps, onboard, activity, routines, files, chat, common, settings, auth, usage },
    "zh-CN": { apps: zhApps, onboard: zhOnboard, activity: zhActivity, routines: zhRoutines, files: zhFiles, chat: zhChat, common: zhCommon, settings: zhSettings, auth: zhAuth, usage: zhUsage },
  },
  detection: {
    order: ["preference", "navigator"], caches: [],
    convertDetectedLanguage: value => /^zh(-|$)/i.test(value) ? "zh-CN" : "en",
  },
  supportedLngs: ["en", "zh-CN"], fallbackLng: "en", defaultNS: "common",
  interpolation: { escapeValue: false }, initAsync: false,
});

export const SUPPORTED_LANGUAGES = ["zh-CN","en"] as const;
export type SupportedLanguage = typeof SUPPORTED_LANGUAGES[number];
export const LANGUAGE_LABELS = {en:"English","zh-CN":"简体中文"};
export function selectAppLanguage(value:string) {
  if(value!=="en" && value!=="zh-CN") return;
  void i18n.changeLanguage(value);
  try {localStorage.setItem("flowy-language",value);} catch { /* ephemeral */ }
}
