import "@flowy/design-system/styles.css";
import "../src/workspace.css";
import { createElement } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { ChatComposer } from "../src/chat/ChatComposer";
import { ConciergeQuickBar } from "../src/chat/ConciergeQuickBar";

const root = createRoot(document.getElementById("root"));
const quickRoot = createRoot(document.getElementById("quick-root"));
const fileListeners = new Set();
const queueListeners = new Set();
const events = (window.events = []);

let uploads = [
  { name: "资料.md", uploadId: "u0", state: "accepted", parseState: "pending" },
  { name: "资料.md", uploadId: "u1", state: "accepted", parseState: "pending" },
];
const attempts = new Map();
let tasks = [
  { taskId: "task", title: "Test", received: "2", revision: "2", state: "running" },
  { taskId: "task-b", title: "Second", received: "1", revision: "1", state: "running" },
];
let textState = "available";
let uploadRevoked = false;
let currentTarget = null;
let keyMode = true;

const files = {
  dropTarget: undefined,
  subscribe: (fn) => {
    fileListeners.add(fn);
    return () => fileListeners.delete(fn);
  },
  view: {},
  ready: (target, ids) => {
    const rows = files.pending(target);
    return rows.length === ids.length && rows.every((row) => row.state === "accepted" && !row.cancelling);
  },
  pending: (target) => (target === null ? uploads : []),
  check: (id) => events.push(["check", id]),
  cancel: (id) => events.push(["cancel", id]),
  pick: (...args) => events.push(["pick", ...args]),
};
window.files = files;

const transcript = { view: { messages: [] }, subscribe: () => () => {} };
const app = {
  selectTask: (id) => {
    window.selected = id;
    events.push(["selectTask", id]);
  },
  files,
  drafts: new Map(),
  loadFeatures() {},
  view: { snapshot: { tasks } },
  features: (target) => ({
    text: { state: textState },
    upload: { state: target || uploadRevoked ? "unavailable" : "available" },
  }),
};

const queue = {
  subscribe: (fn) => {
    queueListeners.add(fn);
    return () => queueListeners.delete(fn);
  },
  get: (target) => attempts.get(target),
  answered: () => false,
  submit: (intent) => events.push(["submit", intent]),
  lookup: (target) => events.push(["lookup", target]),
};

function render() {
  app.view = { snapshot: tasks ? { tasks } : undefined };
  // Fixture setters model completed host updates before the next browser action.
  flushSync(() => root.render(
    createElement(ChatComposer, {
      ...(keyMode ? { key: String(currentTarget) } : {}),
      app,
      chat: { ...transcript, taskId: currentTarget, refresh: async () => {} },
      queue,
    }),
  ));
}

window.show = (taskId, reuse = false) => {
  keyMode = !reuse;
  currentTarget = taskId;
  render();
};
window.setTextState = (state) => {
  textState = state;
  render();
};
window.setRevoked = (flag) => {
  uploadRevoked = flag;
  render();
};
window.setUploads = (next) => {
  uploads = next;
  files.view = { ...files.view };
  for (const fn of fileListeners) fn();
  render();
};
window.setSelectionError = (selectionError) => {
  files.view = { ...files.view, selectionError };
  for (const fn of fileListeners) fn();
  render();
};
window.setAttempt = (target, attempt) => {
  if (attempt) attempts.set(target, attempt);
  else attempts.delete(target);
  for (const fn of queueListeners) fn();
  render();
};
window.setTasks = (next) => {
  tasks = next;
  render();
};
window.mountQuickBar = (extra = {}) => {
  app.view = { snapshot: tasks ? { tasks } : undefined };
  quickRoot.render(createElement(ConciergeQuickBar, { app, chat: transcript, ...extra }));
};
window.unmountQuickBar = () => {
  quickRoot.render(null);
};

render();
