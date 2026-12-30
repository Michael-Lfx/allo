import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { checkSource } from "./boundaries";
import { decode } from "../assistant-web/src/assistant-api/decode";

const examples = JSON.parse(readFileSync("docs/contract-v1.examples.json", "utf8"));
const cases = examples.cases;
function sample(id: string) {
  return structuredClone(cases.find((item: {caseId:string}) => item.caseId === id));
}

for (const id of ["L4", "H2"]) test("PV01-" + id + " rejects disguised errors", () => {
  const {command, response} = sample(id);
  expect(response.ok).toBe(false);
  expect(response.error.code).toBe(id === "L4" ? "INVALID_INPUT" : "STALE_WAIT");
  const error = response.error;
  const {v, requestId, epoch} = response;
  expect(() => decode(command, {v, requestId, epoch, ok: true, data: error})).toThrow();
  expect(decode(command, response)).toEqual({v, requestId, epoch, ok: false, error});
});

test("B1 Zod belongs to assistant-api", () => {
  const source = 'import { z } from "zod"';
  for (const layer of ["desktop-bridge","design-system","assistant-web"] as const)
    expect(() => checkSource(layer, "page.ts", source)).toThrow();
  checkSource("assistant-web", "assistant-api/decode.ts", source);
});

import * as api from "../assistant-web/src/assistant-api/decode";
function read(id: string, change?: (r: any) => void) {
  const {command, response} = sample(id);
  change?.(response);
  return decode(command, response);
}
for (const id of ["A1","A2","L1","L2","L3","M1","E1","U1"]) {
  test("PV01 wire " + id, () => {
    expect(read(id, r => r.extra = 1)).toEqual(sample(id).response);
    for (const field of ["v","requestId","epoch","ok"])
      expect(() => read(id, r => delete r[field])).toThrow();
    expect(() => read(id, r => r.v = 2)).toThrow();
    expect(() => read(id, r => r.ok ? r.error = null : r.data = null)).toThrow();
    const key = id === "E1" ? "error" : "data";
    for (const field of Object.keys(sample(id).response[key]))
      expect(() => read(id, r => delete r[key][field])).toThrow();
  });
}
test("PV01 enum changes fail closed without disabling unrelated capabilities", () => {
  expect(read("A1", r => r.data.state = "future")).toMatchObject({data:{state:"unverified",profile:null}});
  expect(read("M1", r => r.data.features.vision.state = "future")).toMatchObject({
    data:{features:{vision:{state:"unknown"},text:{state:"available"}}}});
  expect(read("E1", r => r.error.action = "future")).toMatchObject({error:{action:"none"}});
  expect(() => read("A1", r => r.data.profile = null)).toThrow();
  expect(() => read("M1", r => r.data.features.text.state = false)).toThrow();
  expect(() => read("E1", r => r.error.inputId = "oops")).toThrow();
});
test("U1 exact decimals, partial and unknown", () => {
  const wire = sample("U1").response.data;
  expect(api.totalTokens(wire)).toBe("9007199254741000");
  wire.outputTokens.value = "0";
  expect(api.totalTokens(wire)).toBe("9007199254740993");
  wire.outputTokens.state = "partial";
  expect(api.totalTokens(wire)).toBeNull();
  for (const value of [0, null, "-1", "1.1", "1e4"])
    expect(() => read("U1", r => r.data.balance.value = value)).toThrow();
  expect(() => read("U1", r => r.data.spent.value = "0")).toThrow();
  expect(() => read("U1", r => r.data.asOf = "2026-01-01")).toThrow();
});
test("PV02 only latest matching request in current epoch may affect the view", () => {
  for (const id of ["E1","A1","L2","U1","M1"]) {
    const {response,request,command} = sample(id);
    const accept = (epoch: string|null, latest = request.requestId) =>
      api.currentReply(command, response, request, epoch, latest);
    expect(accept("e2")).toBeNull();
    expect(accept(request.epoch, "new")).toBeNull();
    expect(accept(request.epoch)).toEqual(response);
    response.requestId = "wrong";
    expect(accept(request.epoch)).toBeNull();
    response.requestId = request.requestId;
    response.epoch = "other";
    expect(accept(request.epoch)).toBeNull();
  }
});

for (const {caseId, request, response} of [...examples.usageTrendCases, ...examples.usageTaskCases]) {
  test("U2 preserves only matching usage detail " + caseId, () => {
    const accept = (body = request.body, raw = response) =>
      api.currentReply("pa_usage_get", raw, {...request, body}, request.epoch, request.requestId);
    expect(accept()).toEqual(response);
    const {period, detail} = request.body;
    expect(accept({period})).toBeNull();
    expect(accept({period, detail: detail === "trend" ? "tasks" : "trend"})).toBeNull();
    expect(accept({period, detail, briefMessageId:"other"})).toBeNull();
    expect(accept({...request.body, period:"wrong"})).toBeNull();
    expect(accept(request.body, {...response, epoch:"old"})).toBeNull();
    expect(accept(request.body, {...response, requestId:"other"})).toBeNull();
    const data = structuredClone(response.data);
    delete data[detail === "trend" ? "trend" : "taskUsage"];
    expect(accept(request.body, {...response, data})).toBeNull();
  });
}
