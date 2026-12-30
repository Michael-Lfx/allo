import { useTranslation } from "react-i18next";
import { OutputsPanel } from "../files/OutputsPanel";
import { Markdown } from "@flowy/design-system/markdown";
import type { Message } from "../assistant-api/decode";

export function ConciergeGroup({message}:{message:Message}) {
  const {t}=useTranslation();
  return <div className="message" data-chat-card-message={message.messageId} data-origin={message.origin}>
    <small>{t("origin."+message.origin)}</small>
    {message.origin==="user" ? <div className="message-body">{message.text}</div>
      : <Markdown complete controls={false}>{message.text}</Markdown>}
    <OutputsPanel message={message}/>
  </div>;
}
