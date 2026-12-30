import { createElement } from "react";
import { createRoot } from "react-dom/client";
import { MessageList } from "../src/chat/MessageList";

const listeners = new Set();
const chat = {
  taskId: null,
  subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn); },
  view: {
    previews: [],
    messages: Array.from({ length: 20 }, (_, i) => ({
      messageId: String(i), origin: "user", text: "message " + i, uploadIds: [], assets: [],
    })),
  },
};
window.stream = lines => {
  const text = Array.from({ length: lines }, (_, i) => "line " + i).join("\n\n");
  chat.view = { ...chat.view, previews: [{ messageId: "preview", text }] };
  listeners.forEach(fn => fn());
};
createRoot(document.getElementById("root")).render(createElement(MessageList, { chat }));
