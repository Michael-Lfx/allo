import { z } from "zod";

const id = z.string().refine(text => text.trim().length > 0);
const decimal = z.string().regex(/^(0|[1-9][0-9]*)$/);
const revision = z.string().regex(/^[1-9][0-9]*$/);
const source = z.object({ taskId: id, waitId: id, revision, prompt: id });
const brief = z.object({
  period: z.iso.date(),
  messageId: id,
  text: id,
  sources: z.array(source).min(1),
});
const plan = z.object({
  planId: id,
  startDate: z.iso.date(),
  time: z.iso.time({ precision: -1 }),
  timeZone: id,
  graceSeconds: decimal.refine(s => Number(s) <= 86400),
  notify: z.boolean(),
  mode: z.enum(["active", "paused", "cancelled"]),
}).and(z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("once"), text: id }),
  z.object({ kind: z.literal("dailyBrief"), text: z.null() }),
]));
const effect = z.discriminatedUnion("state", [
  z.object({
    state: z.literal("delivered"),
    messageId: id,
    notification: z.enum(["off", "skipped", "unknown", "accepted", "failed"]),
  }),
  z.object({
    state: z.enum(["missed", "noNewSources", "sourcesChanged", "failed"]),
    messageId: z.null(),
    notification: z.null(),
  }),
]);
const schedule = z.object({
  plan, revision,
  nextAt: z.iso.datetime({ offset: true }).nullable(),
  phase: z.enum(["inactive", "next", "due", "missed"]),
  lastPeriod: z.iso.date().nullable(),
  lastEffect: effect.nullable(),
}).refine(s =>
  (s.lastEffect === null) === (s.lastPeriod === null)
  && (s.nextAt !== null) === (s.phase === "next" || s.phase === "due")
  && (s.plan.mode === "active" || s.phase === "inactive")
);

const page = <T extends z.ZodType>(item: T) =>
  z.object({ items: z.array(item), nextCursor: id.nullable() });

const preferences = z.object({ enabled: z.boolean(), revision: decimal });
const run = z.discriminatedUnion("state", [
  z.object({ inputId: z.uuidv7(), state: z.literal("published"), brief }),
  z.object({
    inputId: z.uuidv7(),
    state: z.enum(["pending", "failed", "noNewSources", "sourcesChanged"]),
    brief: z.null(),
  }),
]);
const results = {
  pa_brief_history: page(brief),
  pa_schedules_get: page(schedule),
  pa_schedule_save: schedule,
  pa_brief_settings_get: preferences,
  pa_brief_settings_save: preferences,
  pa_brief_generate: run,
  pa_brief_get: run,
};
export type BriefCommand = keyof typeof results;
export type Request = { v: 1; requestId: string; epoch: string; body: Record<string, unknown> };
export type BriefPort = {
  send(command: BriefCommand, request: Request): Promise<unknown>;
};
export type Plan = z.infer<typeof plan>;
export type Schedule = z.infer<typeof schedule>;
export type Brief = z.infer<typeof brief>;
export type Source = z.infer<typeof source>;
export type BriefResult = z.infer<typeof run>;
export type Settings = z.infer<typeof preferences>;

const envelope = z.object({ v: z.literal(1), requestId: id, epoch: id });
const refusal = z.object({
  code: id, messageKey: id, scope: z.enum(["app", "session"]),
  inputId: id.nullable(), taskId: z.null(), revision: decimal.nullable(),
  intake: z.literal("notApplicable"),
  action: z.enum(["none", "signIn", "lookup", "refresh", "edit"]),
});

export class Rejected extends Error {
  constructor(readonly failure: z.infer<typeof refusal>) {
    super(failure.code);
  }
}

export function decode<K extends BriefCommand>(
  command: K, request: Request, raw: unknown,
): z.output<(typeof results)[K]> {
  const reply = envelope.extend({
    ok: z.boolean(), data: z.unknown().optional(), error: z.unknown().optional(),
  }).parse(raw);
  if (reply.requestId !== request.requestId || reply.epoch !== request.epoch
      || reply.ok === ("error" in reply) || reply.ok !== ("data" in reply)) {
    throw new Error("Unconfirmed application response");
  }
  if (!reply.ok) throw new Rejected(refusal.parse(reply.error));
  const body = request.body;
  const data = results[command].parse(reply.data);
  if (("inputId" in data && data.inputId !== body.inputId)
      || ("plan" in data && data.plan.planId !== plan.parse(body.plan).planId)
      || (command === "pa_schedules_get" && body.planId !== null
        && ("items" in data && (data.nextCursor !== null || data.items.length > 1
          || data.items.some(item => !("plan" in item) || item.plan.planId !== body.planId)))))
    throw new Error("Application response belongs to a different operation");
  return data as z.output<(typeof results)[K]>;
}

export function createBriefApi(port: BriefPort, epoch: string) {
  id.parse(epoch);
  const call = async <K extends BriefCommand>(command: K, body: Request["body"]) => {
    const request: Request = { v: 1, epoch, requestId: crypto.randomUUID(), body };
    // End only the local wait. A timed-out request may already have committed.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const deadline = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error("Unconfirmed application response")), 10_000);
    });
    try {
      return decode(command, request, await Promise.race([port.send(command, request), deadline]));
    } finally {
      clearTimeout(timer);
    }
  };
  return {
    history: (cursor: string | null) => call("pa_brief_history", { cursor }),
    settings: () => call("pa_brief_settings_get", {}),
    configure: (enabled: boolean, expectedRevision: string) =>
      call("pa_brief_settings_save", { enabled, expectedRevision: decimal.parse(expectedRevision) }),
    generate: (inputId: string, expectedRevision: string) =>
      call("pa_brief_generate", { inputId: z.uuidv7().parse(inputId), expectedRevision: decimal.parse(expectedRevision) }),
    lookup: (inputId: string) => call("pa_brief_get", { inputId: z.uuidv7().parse(inputId) }),
    schedules: (planId: string | null, cursor: string | null) =>
      call("pa_schedules_get", { planId, cursor }),
    save: (value: Plan, expectedRevision: string) =>
      call("pa_schedule_save", { plan: plan.parse(value), expectedRevision: decimal.parse(expectedRevision) }),
  };
}
