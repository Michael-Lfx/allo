import {createElement} from "react";
import {createRoot} from "react-dom/client";
import "@flowy/design-system/styles.css";
import "../../src/i18n";
import {SessionController} from "../../src/assistant-api/session";
import {Workspace} from "../../src/Workspace";

if (!import.meta.env.DEV || !window.visualPort) throw Error("Isolated visual test only");
const port = {listen: async () => () => {}, send: window.visualPort};
createRoot(document.getElementById("root")).render(createElement(Workspace, {app:new SessionController(port)}));
