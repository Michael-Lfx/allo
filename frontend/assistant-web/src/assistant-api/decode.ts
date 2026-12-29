import { z } from "zod";

const id = z.string().min(1);
const decimal = z.string().regex(/^[0-9]+$/);
const header = z.object({ v: z.literal(1), requestId: id, epoch: id.nullable() });
const session = z.object({
  epoch: id, state: id,
  profile: z.object({ displayName: z.string(), plan: z.string().nullable() }).nullable(),
}).transform(({ epoch, state, profile }, ctx) => {
  if (state === "signedIn" && profile) return { epoch, state, profile } as const;
  if (!["signedIn", "signedOut", "checking", "reauthRequired", "unverified"].includes(state))
    return { epoch, state: "unverified", profile: null } as const;
  if (state === "signedIn" || profile) {
    ctx.addIssue({ code: "custom", message: "Unexpected profile for session state" });
    return z.NEVER;
  }
  return { epoch, state, profile: null };
});

const feature = z.object({
  state: id.transform(s => s === "available" || s === "denied" ? s : "unknown"),
  reasonKey: id.nullable(),
});
const capabilities = z.object({
  taskId: id.nullable(),
  features: z.object({ text: feature, upload: feature, parseText: feature,
    vision: feature, search: feature, "fetch": feature }),
});
const failure = z.object({
  code: id, messageKey: id, scope: z.enum(["session", "input", "task", "asset", "usage"]),
  inputId: z.uuidv7().lowercase().nullable(), taskId: id.nullable(), revision: decimal.nullable(),
  intake: id.transform(s => ["notApplicable", "notAccepted", "accepted"].includes(s) ? s : "unknown"),
  action: id.transform(s => ["signIn", "lookup", "refresh", "edit"].includes(s) ? s : "none"),
});

const metric = z.object({ state: id, value: decimal.nullable() }).transform(({state, value}, ctx) => {
  if (state === "complete" || state === "partial") {
    if (value !== null) return { state, value } as const;
  } else if (state !== "unknown" || value === null) {
    return { state: "unknown", value: null } as const;
  }
  ctx.addIssue({code: "custom", message: "Inconsistent usage metric"});
  return z.NEVER;
});
const usage = z.object({
  scope: z.literal("personal"), period: z.literal("month"),
  timeZone: id.nullable(), asOf: z.iso.datetime({offset: true}).nullable(),
  balance: metric, spent: metric, inputTokens: metric, outputTokens: metric, cachedTokens: metric,
});

export function totalTokens({inputTokens, outputTokens}: z.output<typeof usage>) {
  if (inputTokens.state !== "complete" || outputTokens.state !== "complete") return null;
  return String(BigInt(inputTokens.value) + BigInt(outputTokens.value));
}

const asset = z.object({
  parentId:id, assetId:id, taskId:id, revision:decimal, name:id, mediaType:id,
  sha256:z.string().regex(/^[a-f0-9]{64}$/),
});
const task = z.object({
  taskId:id, sourceId:id, title:z.string(), revision:decimal, received:decimal,
  state:id.transform(s => ["queued","running","waiting","paused","stopped","failed","finished"].includes(s) ? s : "unknown"),
  progress:z.string().nullable(),
  waiting:z.object({waitId:id,kind:z.enum(["information","approval"]),prompt:z.string()}).nullable(),
  latest:asset.nullable(),
});
const workspace = z.object({seq:decimal,mainChatId:id,tasks:z.array(task),nextCursor:id.nullable()});
export const notification = z.object({
  v:z.literal(1),epoch:id,seq:decimal,kind:id,taskId:id.nullable(),turnId:id.nullable(),
});
export const success = {
  pa_session_get: session, pa_login_begin: z.object({challengeId: id}),
  pa_login_finish: session, pa_logout: session, pa_capabilities_get: capabilities,
  pa_usage_get: usage, pa_snapshot_get: workspace,
};

// H2 exercises only the rejection envelope. Receipt is outside the P0 decoder.
export function decode(command: string, response: unknown) {
  const wire = header.extend({ok: z.boolean()}).passthrough().parse(response);
  const base = header.parse(wire);
  if (!wire.ok && !("data" in wire) && (command === "pa_input_submit" || Object.hasOwn(success, command))) {
    return { ...base, ok: false as const, error: failure.parse(wire.error) };
  }
  if (wire.ok && !("error" in wire) && Object.hasOwn(success, command) && !failure.safeParse(wire.data).success) {
    const schema = success[command as keyof typeof success];
    return { ...base, ok: true as const, data: schema.parse(wire.data) };
  }
  throw new Error("Unexpected IPC response for " + command);
}

// The caller tracks the latest request by object, serializing identity operations.
export function currentReply(command: string, raw: unknown, request: {
  epoch: string | null, requestId: string, body: {taskId?: string | null}
}, activeEpoch: string | null, latestRequestId: string) {
  if (request.epoch !== activeEpoch || request.requestId !== latestRequestId) return null;
  const echo = header.parse(raw);
  if (echo.requestId !== request.requestId || echo.epoch !== activeEpoch) return null;
  const reply = decode(command, raw);
  if (reply.ok && "features" in reply.data && reply.data.taskId !== (request.body.taskId ?? null)) return null;
  return reply;
}
