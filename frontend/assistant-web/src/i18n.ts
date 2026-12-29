import i18n from "i18next";
import Detector from "i18next-browser-languagedetector";
import { initReactI18next } from "react-i18next";
import usage from "./usage-dashboard/en/usage.json";
import zhUsage from "./usage-dashboard/zh-CN/usage.json";
import common from "./rome/en/common.json";
import settings from "./rome/en/settings.json";
import auth from "./rome/en/auth.json";
import zhCommon from "./rome/zh-CN/common.json";
import zhSettings from "./rome/zh-CN/settings.json";
import zhAuth from "./rome/zh-CN/auth.json";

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
    en: { common, settings, auth, usage },
    "zh-CN": { common: zhCommon, settings: zhSettings, auth: zhAuth, usage: zhUsage },
  },
  detection: {
    order: ["preference", "navigator"], caches: [],
    convertDetectedLanguage: value => /^zh(-|$)/i.test(value) ? "zh-CN" : "en",
  },
  supportedLngs: ["en", "zh-CN"], fallbackLng: "en", defaultNS: "common",
  interpolation: { escapeValue: false }, initAsync: false,
});
