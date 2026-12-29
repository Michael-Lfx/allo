import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { createBriefApi, decode, Rejected, type BriefPort, type Request } from "./morning-brief-api";

const examples = JSON.parse(
  readFileSync(new URL("../../../docs/contract-v1.examples.json", import.meta.url), "utf8")
).applicationCases;
const wire = process.env.FLOWY_APP_WIRE;
test.skipIf(!wire)("the running Rust host returns data accepted by the application decoder", () => {
  const rows = readFileSync(wire!, "utf8").split(/\r?\n/)
    .filter(line => line.startsWith("app_command "))
    .map(line => JSON.parse(line.slice("app_command ".length)));
  expect(rows.length).toBe(examples.length);
  for (const { caseId, command, response } of rows) {
    const example = sample(caseId);
    expect(command).toBe(example.command);
    const request = { ...example.request, epoch: rows[0].response.epoch };
    expect(decode(command, request, response)).toEqual(example.response.data);
  }
  expect(new Set(rows.map(row => row.caseId)).size).toBe(rows.length);
});
function sample(id: string) {
  return structuredClone(examples.find((e: { caseId: string }) => e.caseId === id));
}

for (const { command, request, response, caseId } of examples) {
  test(caseId + " reads the agreed wire type and rejects stale replies", () => {
    expect(decode(command, request, response)).toEqual(response.data);
    expect(() => decode(command, request, { ...response, epoch: "other" })).toThrow();
    expect(() => decode(command, request, { ...response, requestId: "stale" })).toThrow();
    expect(() => decode(command, request, { ...response, v: 2 })).toThrow();
    expect(() => decode(command, request, { ...response, error: {} })).toThrow();
  });
}

test("a correct envelope cannot substitute another operation or plan", () => {
  const other = "01956bb6-d013-7cfe-b814-290aa208d59a";
  for (const name of ["MB02", "MB02Q", "REM01", "REM01Q"]) {
    const { command, request, response } = sample(name);
    if (name.startsWith("MB")) response.data.inputId = other;
    else (response.data.items?.[0] ?? response.data).plan.planId = other;
    expect(() => decode(command, request, response)).toThrow();
  }
});

test("conflicting settings may have an initial revision of zero", () => {
  const { command, request } = sample("MBS2");
  request.body.expectedRevision = "1";
  const response = {
    v: 1, requestId: request.requestId, epoch: request.epoch, ok: false,
    error: { code: "STALE_REVISION", scope: "app", messageKey: "pa.error.stale_revision",
      inputId: null, taskId: null, revision: "0", intake: "notApplicable", action: "lookup" },
  };
  expect(() => decode(command, request, response)).toThrow(Rejected);
});

test("unknown status, malformed time and lossy schedule versions fail closed", () => {
  const { command, request, response } = sample("REM01");
  for (const patch of [{ phase: "seen" }, { revision: 1 }, { nextAt: "today" }, { plan: {} }]) {
    expect(() => decode(command, request, { ...response, data: { ...response.data, ...patch } })).toThrow();
  }
});

const usage = JSON.parse(
  readFileSync(new URL("../../../docs/contract-v1.examples.json", import.meta.url), "utf8")
).briefUsageCases;

const usageWire = process.env.FLOWY_BRIEF_USAGE_WIRE;
test.skipIf(!usageWire)("published briefs retain distinct personal amounts on the Rust wire", () => {
  const rows = readFileSync(usageWire!, "utf8").split(/\r?\n/)
    .filter(line => line.startsWith("brief_usage_wire "))
    .map(line => JSON.parse(line.slice("brief_usage_wire ".length)));
  const items = rows.map(({ request, response }) => decode("pa_usage_get", request, response));
  expect(items.map(row => row.spent.value)).toEqual([null, null, "4", "11"]);
  expect(items.map(row => row.calls.value)).toEqual([null, null, "1", "1"]);
  expect(items[0].messageId).toBe(items[2].messageId);
  expect(items[1].messageId).toBe(items[3].messageId);
  expect(items[0].messageId).not.toBe(items[1].messageId);
  for (const item of items) expect(Object.keys(item).sort()).toEqual(["calls", "messageId", "spent"]);
});

test("brief costs bind to the publication and period and never use account totals", async () => {
  for (const { request, response } of usage) {
    let requests = 0;
    const api = createBriefApi({
      async send(command, actual) {
        requests++;
        expect(command).toBe("pa_usage_get");
        expect(actual.body).toEqual(request.body);
        return { ...response, requestId: actual.requestId };
      },
    }, request.epoch);
    const result = await api.usage(request.body.briefMessageId, request.body.period);
    expect(result).toEqual(response.data.brief);
    expect(requests).toBe(1);
  }
});

test("brief usage rejects stale, ambiguous and unverified amounts", () => {
  const { command, request, response } = usage[0];
  const { data } = response;
  expect(() => decode(command, request, { ...response, epoch: "other" })).toThrow();
  expect(() => decode(command, request, { ...response, requestId: "other" })).toThrow();
  for (const patch of [
    { period: "all" }, { scope: "team" }, { brief: undefined },
    { brief: { ...data.brief, messageId: "another" } },
    { brief: { ...data.brief, calls: { state: "complete", value: 1 } } },
    { brief: { ...data.brief, spent: { state: "unknown", value: "0" } } },
    { brief: { ...data.brief, spent: { state: "complete", value: null } } },
    { brief: { ...data.brief, calls: { state: "unknown", value: null } } },
  ]) {
    expect(() => decode(command, request, { ...response, data: { ...data, ...patch } })).toThrow();
  }
  const huge = { state: "partial", value: "9007199254740993" };
  const brief = { ...data.brief, spent: huge };
  expect(decode(command, request, { ...response, data: { ...data, brief } })).toEqual(brief);
});

test("two empty history reads never schedule work and issue distinct requests", async () => {
  const sent: Request[] = [];
  const port: BriefPort = {
    async send(command, request) {
      expect(command).toBe("pa_brief_history");
      expect(request.body).toEqual({ cursor: null });
      sent.push(request);
      const { response } = sample("MB01");
      return { ...response, requestId: request.requestId };
    },
  };
  const api = createBriefApi(port, "app-window");
  for (let i = 0; i < 2; i++) {
    expect(await api.history(null)).toEqual({ items: [], nextCursor: null });
  }
  expect(sent).toHaveLength(2);
  expect(sent[0].requestId).not.toBe(sent[1].requestId);
});

test("a lost plan write is not repeated by the application API", async () => {
  let calls = 0;
  const { request } = sample("REM01");
  const api = createBriefApi({
    async send(command, actual) {
      calls++;
      expect(command).toBe("pa_schedule_save");
      expect(actual.body).toEqual(request.body);
      throw new Error("lost");
    },
  }, "app-window");
  await expect(api.save(request.body.plan, "0")).rejects.toThrow();
  expect(calls).toBe(1);
});

test("a stalled write releases the caller before the transport recovers, without retrying", async () => {
  let calls = 0;
  let release: ReturnType<typeof setTimeout> | undefined;
  const api = createBriefApi({
    send() {
      calls++;
      return new Promise((_, reject) => {
        release = setTimeout(() => reject(new Error("late")), 13_000);
      });
    },
  }, "app-window");
  try {
    await expect(api.generate("018f353d-3777-7ae9-a62e-55a04bd5e400", "0")).rejects.toThrow("Unconfirmed");
    expect(calls).toBe(1);
  } finally {
    clearTimeout(release);
  }
}, 15_000);
