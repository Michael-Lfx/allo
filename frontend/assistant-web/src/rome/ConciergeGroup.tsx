import { useTranslation } from "react-i18next";
import type { Message } from "../assistant-api/decode";

export function ConciergeGroup({message}:{message:Message}) {
  const {t}=useTranslation();
  return <div className="message" data-chat-card-message={message.messageId} data-origin={message.origin}>
    <small>{t("origin."+message.origin)}</small>
    <div className="message-body">{message.text}</div>
  </div>;
}
