import { createInstance } from "i18next";
import { useEffect, useState } from "react";
import { I18nextProvider } from "react-i18next";
import en from "../locales/en/chat.json";
import zhCN from "../locales/zh-CN/chat.json";
import { isLocalMedia } from "./composer/ImagePreviewContent";
import type { ReplyPicture } from "./reply-pictures";
import { ImagePreviewContent } from "./composer/ImagePreviewContent";

/** What the window shows, as the desktop app's main process puts it in the address. */
interface View {
  pictures: ReplyPicture[];
  index: number;
  /** The desktop app's language: `en`, `zh-Hans`, `zh-Hant` or `ja`. */
  locale: string;
}

const LANGUAGES: Record<string, string> = { "zh-Hans": "zh-CN", "zh-CN": "zh-CN" };

// The dashboard's instance detects its language and carries every page's
// words. This window is told its language and needs the viewer's words alone.
const i18n = createInstance();
void i18n.init({
  fallbackLng: "en",
  defaultNS: "chat",
  interpolation: { escapeValue: false },
  resources: { en: { chat: en }, "zh-CN": { chat: zhCN } },
});

/** The host passes a local selection, never a URL fragment or a desktop bridge. */
export function PictureWindow({view, onClose}: {view: View; onClose: () => void}) {
  const [opened, setOpened] = useState(0);

  useEffect(() => {
    setOpened((count) => count + 1);
  }, [view.index, view.pictures]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
    };
  }, [onClose]);

  useEffect(() => {
    if (!view) return;
    const language = LANGUAGES[view.locale] ?? "en";
    void i18n.changeLanguage(language);
  }, [view]);

  if (!view?.pictures[view.index] || !view.pictures.every(item => isLocalMedia(item.src))) return null;
  return (
    <I18nextProvider i18n={i18n}>
      <ImagePreviewContent
        key={opened}
        standalone
        inReply
        img={null}
        modalState="LOADED"
        isZoomImgLoaded
        buttonUnzoom={<span />}
        onUnzoom={onClose}
        pictures={() => ({ pictures: view.pictures, index: view.index, root: null })}
      />
    </I18nextProvider>
  );
}
