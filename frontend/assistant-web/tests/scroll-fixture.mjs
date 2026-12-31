import { createElement } from "react";
import { createRoot } from "react-dom/client";
import "../src/i18n";
import { MessageList } from "../src/chat/MessageList";

const listeners = new Set();
const notify = () => listeners.forEach(fn => fn());
const at = minute => new Date(Date.UTC(2026, 2, 1, 10, minute)).toISOString();
let olderLoaded = false;

const chat = {
  taskId: null,
  subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn); },
  async refresh(older = false) {
    if (!older || olderLoaded) return;
    olderLoaded = true;
    const oldBatch = Array.from({ length: 10 }, (_, i) => ({
      messageId: "old-" + i,
      taskId: null,
      turnId: null,
      replyTo: null,
      origin: "main",
      text: "older " + i,
      uploadIds: [],
      assets: [],
      createdAt: at(i),
    }));
    chat.view = {
      ...chat.view,
      next: null,
      loading: false,
      messages: [...oldBatch, ...chat.view.messages],
    };
    notify();
  },
  view: {
    next: "page-2",
    loading: false,
    unavailable: false,
    previews: [],
    messages: Array.from({ length: 20 }, (_, i) => ({
      messageId: String(i),
      taskId: null,
      turnId: null,
      replyTo: null,
      origin: "user",
      text: "message " + i,
      uploadIds: [],
      assets: [],
      createdAt: at(20 + i),
    })),
  },
};
window.stream = (lines, messageId = "preview") => {
  const text = Array.from({ length: lines }, (_, i) => "line " + i).join("\n\n");
  chat.view = { ...chat.view, previews: [{ messageId, text }] };
  notify();
};
window.streamText = (messageId, text) => {
  chat.view = { ...chat.view, previews: [{ messageId, text }] };
  notify();
};
window.finalizePreview = (messageId, text, origin = "main") => {
  chat.view = {
    ...chat.view,
    previews: chat.view.previews.filter(item => item.messageId !== messageId),
    messages: [
      ...chat.view.messages,
      {
        messageId,
        taskId: null,
        turnId: "t-" + messageId,
        replyTo: null,
        origin,
        text,
        uploadIds: [],
        assets: [],
        createdAt: at(50 + chat.view.messages.length),
      },
    ],
  };
  notify();
};
window.appendMessage = (messageId, origin, text, replyTo = null) => {
  chat.view = {
    ...chat.view,
    messages: [
      ...chat.view.messages,
      {
        messageId,
        taskId: null,
        turnId: null,
        replyTo,
        origin,
        text,
        uploadIds: [],
        assets: [],
        createdAt: at(50 + chat.view.messages.length),
      },
    ],
  };
  notify();
};
import { ReplyDraftProvider, useReplyDraftState } from "../src/chat/reply/reply-draft";
function Fixture() {
  const draft = useReplyDraftState({chatId:"main", sessionId:"main", jump() {}, focusComposer() {}});
  return createElement(ReplyDraftProvider, {value:draft}, createElement(MessageList, {chat}));
}
createRoot(document.getElementById("root")).render(createElement(Fixture));
