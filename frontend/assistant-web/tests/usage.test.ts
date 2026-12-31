import {expect,test} from "bun:test";
import {checkSource} from "../../checks/boundaries";
test("Recharts stays in usage UI",()=>{
  for (const layer of ["desktop-bridge","design-system","assistant-web"] as const)
    expect(()=>checkSource(layer,"page.ts",'import "recharts"')).toThrow();
  expect(()=>checkSource("assistant-web","usage-dashboard/ProjectDashboard.tsx",'import "recharts"')).toThrow();
  checkSource("assistant-web","usage-dashboard/Charts.tsx",'import {Bar} from "recharts"');
});

import {figures,percent,localDay,series,shares} from "../src/usage-dashboard/metrics";
test("UC03 U4 prompt includes cached tokens, cache rate is weighted",()=>{
  expect(figures("400","50","140")).toEqual({input:"260",output:"50",cached:"140",tokens:"450",hit:"35%"});
  expect(figures("0","0","0").hit).toBeNull();
  expect(figures("7","1","8").hit).toBeNull();
  expect(figures("7","1",null).input).toBeNull();
  expect(figures("-1","1","0").tokens).toBeNull();
  expect(figures("9007199254740993","10",null).tokens).toBe("9007199254741003");
});
test("UC05/09 missing days are gaps, today follows the server zone, monthly is not daily",()=>{
  expect(localDay("2026-03-01T00:10:00Z","America/Los_Angeles")).toBe("2026-02-28");
  expect(localDay("2026-03-01T00:10:00Z",null)).toBeNull();
  expect(localDay("2026-03-01T00:10:00Z","invalid")).toBeNull();
  const data=series(["2026-02-26","2026-02-27","2026-02-28"],{"2026-02-26":"9007199254740993","2026-02-27":"0"},"2026-02-28");
  expect(data.map(p=>p.exact)).toEqual(["9007199254740993","0",null]);
  expect(data.filter(p=>p.today)).toHaveLength(0);
  expect(series(["2026-02"],{"2026-02":"1"},"2026-02-28")[0].today).toBe(false);
});
test("UC07 show only complete personal credit shares",()=>{
  expect(shares(["6","14"],true)).toEqual(["30%","70%"]);
  expect(shares(["6","14"],false)).toBeNull();
  expect(shares(["6"],true)).toBeNull();
  expect(shares(["0","0"],true)).toBeNull();
  expect(percent(1n,3n)).toBe("33.33%");
});

import samples from "../../../docs/contract-v1.examples.json";
import {decode} from "../src/assistant-api/decode";

test("UC05A rejects a continuous days14 series missing its final day",()=>{
  const {command,response}=structuredClone(samples.usageTrendCases.find(c=>c.caseId==="UC05A")!);
  expect(decode(command,response).ok).toBe(true);
  response.data.trend.days.pop();
  expect(()=>decode(command,response)).toThrow();
});

test("UC08C rejects a share on partial task spending",()=>{
  const {command,response}=structuredClone(samples.usageTaskCases.find(c=>c.caseId==="UC08C")!);
  expect(decode(command,response).ok).toBe(true);
  response.data.taskUsage.items[0].sharePercent="30";
  expect(()=>decode(command,response)).toThrow();
});

test("R06 F04 no direct, indirect or cross-layer chart primitives",()=>{
  const outlet="usage-dashboard/Charts.tsx";
  for (const source of [
    'export {Area as Draw} from "recharts"',
    'import {Area as A} from "recharts"; export {A as Chart}',
    'import * as Charts from "recharts"; export default Charts',
    'import {Line} from "recharts"; export const Wrapped=Line',
    'export * from "recharts"'
  ]) expect(()=>checkSource("assistant-web",outlet,source)).toThrow();
  expect(()=>checkSource("assistant-web","usage-dashboard/ProjectDashboard.tsx",'export {Area} from "recharts"')).toThrow();
  expect(()=>checkSource("assistant-web","sessions/view.tsx",'import {Line} from "../usage-dashboard/Charts"')).toThrow();
  expect(()=>checkSource("design-system","charts.tsx",'export * from "../../assistant-web/src/usage-dashboard/Charts"')).toThrow();
});
