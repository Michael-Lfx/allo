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
const trend = z.object({
  from: z.iso.date().nullable(),
  days: z.array(z.object({ day:z.iso.date(), spent:metric, totalTokens:metric })).max(31),
}).refine(({from, days}) => {
  if (from === null) return days.length === 0;
  return days.length > 0 && days.every(({day}, index) =>
    Date.parse(day) === Date.parse(from) + index * 86_400_000);
});
const amounts = z.object({ calls:metric, spent:metric });
const taskUsage = z.object({
  items: z.array(amounts.extend({
    taskId:id, sharePercent:z.string().regex(/^(?:100|[1-9]?[0-9])$/).nullable(),
  }).refine(item => item.sharePercent === null || item.spent.state === "complete")).max(16),
  unassigned: amounts,
}).refine(({items}) => new Set(items.map(item => item.taskId)).size === items.length)
  .transform(group => {
    const {items, unassigned} = group;
    const attributable = [unassigned.calls, unassigned.spent].every(
      metric => metric.state === "complete" && metric.value === "0"
    ) && items.every(item => item.calls.state === "complete" && item.spent.state === "complete")
      && items.filter(item => item.spent.value && /[1-9]/.test(item.spent.value)).length >= 2;
    return attributable ? group : {...group, items: items.map(item => ({...item, sharePercent:null}))};
  });
const usage = z.object({
  trend: trend.optional(), taskUsage: taskUsage.optional(),
  scope: z.literal("personal"), period: z.enum(["month","days14","all"]),
  timeZone: id.nullable(), asOf: z.iso.datetime({offset: true}).nullable(),
  balance: metric, spent: metric, inputTokens: metric, outputTokens: metric, cachedTokens: metric,
}).refine(({period, trend}) =>
  period !== "days14" || trend?.from == null || trend.days.length === 14);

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
  waiting:z.object({waitId:id,kind:id.transform(s=>s==="information" || s==="approval" ? s : "unknown"),prompt:z.string()}).nullable(),
  latest:asset.nullable(),
}).refine(t=>!t.latest || (t.latest.taskId===t.taskId && BigInt(t.latest.revision)<=BigInt(t.revision)))
  .transform(t=>t.latest && t.latest.revision!==t.revision?{...t,latest:null}:t);
const workspace = z.object({seq:decimal,mainChatId:id,tasks:z.array(task),nextCursor:id.nullable()});
export const notification = z.object({
  v:z.literal(1),epoch:id,seq:decimal,kind:id,taskId:id.nullable(),turnId:id.nullable(),
});
const receipt = z.object({
  inputId:z.uuidv7().lowercase(), intake:z.enum(["accepted","notAccepted","unknown"]),
  messageId:id.nullable(),turnId:id.nullable(),
  disposition:z.enum(["queued","started","steering"]).nullable(),
  links:z.array(z.object({taskId:id,revision:decimal,received:decimal})),
}).refine(r=>r.intake!=="accepted" || r.messageId!==null);
const message = z.object({
  messageId:id,taskId:id.nullable(),turnId:id.nullable(),replyTo:id.nullable(),
  origin:z.enum(["user","main","work","forward","report","notice"]),
  text:z.string(),uploadIds:z.array(z.uuidv7().lowercase()),assets:z.array(asset),
  createdAt:z.iso.datetime({offset:true}),
}).transform(message => {
  // Main, forwards and reports may cite assets published by another task.
  if (message.origin !== "work") return message;
  return {...message, assets:message.assets.filter(ref => ref.taskId === message.taskId)};
});
export type Message = z.output<typeof message>;
export type Receipt = z.output<typeof receipt>;
const upload=z.object({uploadId:z.uuidv7().lowercase(),name:id,
  state:id.transform(s=>s==="receiving"||s==="accepted"||s==="cancelled"||s==="failed"?s:"unknown"),
  parseState:z.enum(["pending","parsed","unsupported","failed"])});
const selection=z.object({selectionId:id,name:id});
export const selected=z.object({
  v:z.literal(1),epoch:id,selections:z.array(selection),dropId:id.optional(),
  position:z.object({x:z.number().finite(),y:z.number().finite()}).optional(),
});
const libraryItem=z.discriminatedUnion("kind",[
  // The producer retains a failed/failed placeholder when a linked copy is
  // unavailable. Keep the source link. pa_upload_open still requires accepted.
  z.object({kind:z.literal("upload"),messageId:id,ref:upload.refine(u=>
    u.state==="accepted" || (u.state==="failed" && u.parseState==="failed"))}),
  z.object({kind:z.literal("output"),messageId:id,ref:asset}),
]);
const previewText=z.string().refine(text=>text.length<=2097152 && new TextEncoder().encode(text).length<=2097152);
export type LibraryItem=z.output<typeof libraryItem>;
export type Upload=z.output<typeof upload>;
export type Asset=z.output<typeof asset>;
export const success = {
  pa_upload_select:z.object({selections:z.array(selection)}),
  pa_upload_accept:upload,pa_upload_cancel:upload,pa_upload_get:upload,
  pa_upload_open:z.object({ref:upload.refine(u=>u.state==="accepted"),text:previewText}),
  pa_asset_open:z.object({ref:asset,text:previewText}),
  pa_library_get:z.object({items:z.array(libraryItem),nextCursor:id.nullable()}),
  pa_input_get:receipt, pa_input_submit:receipt,
  pa_messages_get:z.object({items:z.array(message),nextCursor:id.nullable()}),
  pa_session_get: session, pa_login_begin: z.object({challengeId: id}),
  pa_login_finish: session, pa_logout: session, pa_capabilities_get: capabilities,
  pa_usage_get: usage, pa_snapshot_get: workspace,
};

export function decode(command: string, response: unknown) {
  const wire = header.extend({ok: z.boolean()}).passthrough().parse(response);
  const base = header.parse(wire);
  if (!wire.ok && !("data" in wire) && Object.hasOwn(success, command)) {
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
  epoch: string | null, requestId: string, body: {taskId?: string | null;period?:unknown;detail?:unknown;briefMessageId?:unknown}
}, activeEpoch: string | null, latestRequestId: string) {
  if (request.epoch !== activeEpoch || request.requestId !== latestRequestId) return null;
  const echo = header.parse(raw);
  if (echo.requestId !== request.requestId || echo.epoch !== activeEpoch) return null;
  const reply = decode(command, raw);
  if (reply.ok && "period" in reply.data) {
    const {period, detail} = request.body;
    if (reply.data.period !== period) return null;
    if (detail !== undefined && (Object.keys(request.body).length !== 2 ||
        (detail !== "trend" && detail !== "tasks"))) return null;
    if ((detail === "trend") !== (reply.data.trend !== undefined) ||
        (detail === "tasks") !== (reply.data.taskUsage !== undefined)) return null;
  }
  if (reply.ok && "features" in reply.data && reply.data.taskId !== (request.body.taskId ?? null)) return null;
  return reply;
}
