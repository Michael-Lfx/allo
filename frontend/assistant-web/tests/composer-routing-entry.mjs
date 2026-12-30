import "@flowy/design-system/styles.css";
import { createElement } from "react";
import { createRoot } from "react-dom/client";
import { ChatComposer } from "../src/chat/ChatComposer";

const root = createRoot(document.getElementById("root"));
const subscribe = () => () => {};
const events = window.events = [];
const uploads = ["seed.md", "new.json"].map((name, index) => ({
  name, uploadId: "u" + index, state: "accepted", parseState: "pending",
}));
const files = {
  subscribe, view: {}, ready: () => true,
  pending: target => target === null ? uploads : [],
  check: id => events.push(["check", id]),
  cancel: id => events.push(["cancel", id]),
  pick: (...args) => events.push(["pick", ...args]),
};
const app = {
  selectTask: id => window.selected = id,
  files, drafts: new Map(), loadFeatures() {},
  view: { snapshot: { tasks: [{ taskId: "task", title:"Test", received:"2", revision:"2", state:"running" }] } },
  features: target => ({ text: {state:"available"}, upload:{state:target || window.revoked ? "unavailable" : "available"} }),
};
const queue = {
  subscribe, get() {}, answered: () => false, submit: intent => events.push(["submit", intent]),
};
window.show = taskId => root.render(createElement(ChatComposer, { key: String(taskId), app, chat:{taskId}, queue }));
window.show(null);
