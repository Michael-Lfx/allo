export const commands = ["pa_session_get","pa_login_begin","pa_login_finish","pa_logout",
  "pa_input_submit","pa_input_get","pa_messages_get",
  "pa_upload_select","pa_upload_accept","pa_upload_cancel","pa_upload_get","pa_upload_open",
  "pa_library_get","pa_asset_open",
  "pa_capabilities_get","pa_usage_get","pa_snapshot_get"] as const;
export type Command = typeof commands[number];
export type Envelope = { v:1; requestId:string; epoch:string|null; body:Record<string,unknown> };
export type Topic = "pa-changed" | "pa-selected" | "pa-text";
export type Port = {
  send(command: Command, request: Envelope): Promise<unknown>;
  listen(topic: Topic, receive: (payload:unknown) => void): Promise<() => void>;
};
export function request(port: Port, command: Command, epoch: string|null, body: Envelope["body"]) {
  if (!commands.includes(command) || (!epoch && command !== "pa_session_get"))
    throw Error("Unconfirmed IPC request");
  const envelope: Envelope = { v:1, requestId: crypto.randomUUID(), epoch, body };
  return { envelope, result:port.send(command,envelope) };
}
