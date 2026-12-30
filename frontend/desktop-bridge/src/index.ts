import { isTauri, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { commands, type Port } from "./protocol";
export { briefCommands, request, type Port, type Command, type Envelope } from "./protocol";

export const desktop: Port = {
  async send(command, request) {
    if (!commands.includes(command) || (!request.epoch && command !== "pa_session_get"))
      throw Error("Unknown command or missing epoch");
    return invoke(command, {request});
  },
  async listen(topic, receive) {
    if (!["pa-changed","pa-selected","pa-text"].includes(topic)) throw Error("Unknown topic");
    return listen(topic, event => receive(event.payload));
  },
};

// A presentation hint only. Session and authorization come from the host.
export function isDesktopEnvironment(): boolean {
  return isTauri();
}
