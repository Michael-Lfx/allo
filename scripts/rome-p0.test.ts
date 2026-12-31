import { expect, test } from "bun:test";
import { scan, rewrite, relativeRoutes, kitExports } from "./rome-p0";
const names = new Set(["Button", "Check", "cn"]);
const convert = (s: string) => rewrite(s, names, new Map([["@/chat/a","../chat/a"]]));
test("preserve type, alias, comments and relative targets, stable second pass", () => {
  const input = '// stay\nimport {Button as B} from "@/components/ui/button";\nimport type {Check} from "lucide-react";\nimport {cn} from "@/lib/utils";\nimport {a} from "@/chat/a";';
  const out = convert(input);
  expect(out).toContain("// stay");
  expect(out).toContain("Button as B, type Check, cn");
  expect(out).toContain('"../chat/a"');
  expect(convert(out)).toBe(out);
});
test("reject missing exports, unknown paths, business hooks, computed imports and duplicate bindings", () => {
  for (const s of ['import {Gone} from "sonner"', 'import x from "@/x"', 'import {useLiveEvents} from "./a"', 'import(x)', 'import {Check} from "lucide-react"; import {cn as Check} from "@/lib/utils"'])
    expect(() => convert(s)).toThrow();
});
test("scan reexports, lazy modules, type references and stylesheet", () => {
  expect(scan('export * from "./x"; import("./y"); type T=import("./t").T', "a.ts").map(x=>x.spec)).toEqual(["./x","./y","./t"]);
  expect(scan('@import "./a.css"; @source "../src";', "a.css").map(x=>x.spec)).toEqual(["./a.css","../src"]);
});
test("unmapped relative paths, lazy aliases, duplicate default and named bindings stop conversion", () => {
  for (const input of ['import {a} from "./unknown"', 'import("@/x")', 'import Check from "react"; import {Check} from "lucide-react"', 'export * from "@/x"'])
    expect(() => convert(input)).toThrow();
});
test("Tailwind inline is not a package", () => {
  expect(scan('@source inline("rounded"); @source not "../mock";', "a.css").map(x=>x.spec)).toEqual(["../mock"]);
});

test("derive routes from reviewed PA destinations only", () => {
  const file="frontend/assistant-web/src/tasks/QuickTaskList.tsx";
  const targets=new Map([["@/glyph","frontend/assistant-web/src/tasks/TaskGlyph.tsx"],["@/a","frontend/assistant-web/src/chat/a.ts"]]);
  expect([...relativeRoutes(file,targets).values()]).toEqual(["./TaskGlyph","../chat/a"]);
  for (const bad of ["待确认","frontend/rome/a.ts","frontend/assistant-web/src/../../rome/x.ts","frontend/assistant-web/src/a.ts | b.ts"])
    expect(() => relativeRoutes(file,new Map([["@/a",bad]]))).toThrow();
});
test("P0 refuses non-static references even beside static imports, opaque packages and route chains", () => {
  for (const source of [
    'import {a} from "@/chat/a"; import("@/chat/a")',
    'import {x} from "@tanstack/react-query"',
    'import {x} from "unknown-dep"',
    'import {x} from "./unsafe"; const x = 2',
    'import {Check} from "lucide-react"; const Check = 1',
    'import("lucide-react")', 'export * from "sonner"'
  ]) expect(() => convert(source)).toThrow();
  expect(() => rewrite('import {a} from "./a"', names, new Map([["./a","./b"],["./b","./c"]]))).toThrow();
});
test("P0 sees the real worker URL and ignores ordinary navigation URLs", () => {
  expect(scan('new Worker(new URL("./worker.js", import.meta.url)); new URL(href, location.href)',"a.ts").map(r=>r.spec)).toEqual(["./worker.js"]);
});
test("P2 quick-list source converts against the installed public kit without touching product files", async () => {
  const available=kitExports();
  const root="frontend/rome/packages/web/src/components/concierge/";
  const read=(name:string)=>Bun.file(root+name).text();
  const source=await read("quick-bar/QuickListParts.tsx");
  const out=rewrite(source, available, new Map());
  expect(out).toContain('import { ArrowRight, Skeleton } from "@flowy/design-system"');
  expect(out.slice(out.indexOf("/**"))).toBe(source.slice(source.indexOf("/**")));
  expect(rewrite(out, available, new Map())).toBe(out);
  for (const name of ["TaskGlyph.tsx","TaskList.tsx","quick-bar/QuickTaskList.tsx","quick-bar/ConciergeQuickBar.tsx","quick-bar/quick-tasks.ts"]) {
    const raw=await read(name);
    expect(()=>rewrite(raw,available,new Map())).toThrow();
  }
});

test("every direct local dependency and package hit has a reviewed ledger entry", async () => {
  const table=async (path:string) => (await Bun.file(path).text()).trimEnd().split(/\r?\n/).slice(1).map(line=>line.split("\t"));
  const rows=await table("docs/ROME-REBUILD.tsv");
  const packages=await table("docs/ROME-PACKAGES.tsv");
  expect(packages.length).toBeGreaterThan(0);
  const result=Bun.spawnSync([process.execPath,"scripts/rome-p0.ts"],{maxBuffer:8*1024*1024});
  expect(result.exitCode).toBe(0);
  const {refs,files}: {refs:{planned:boolean,target?:string,spec:string}[],files:string[]}=JSON.parse(result.stdout.toString());
  const roots=new Set(rows.filter(r=>r[0]!=="REF").map(r=>r[2]));
  const review=rows.filter(r=>r[0]==="REF").map(r=>r[2]);
  const seen=new Set(refs.flatMap(r=>r.planned && r.target && !roots.has(r.target)?[r.target]:[]));
  expect([...seen].sort()).toEqual(review.sort());
  expect(roots.size+review.length).toBe(rows.length);
  expect(rows.every(r=>files.includes(r[2]) && /^[1-4]$/.test(r[13]) && r[15] && r[16])).toBe(true);
  const changes=packages.filter(([name,,,,,,,,decision,,direct,total])=>{
    const hits=refs.filter(r=>r.spec===name || r.spec.startsWith(name+"/"));
    return !decision || decision==="暂缓" || hits.length!==Number(total) || hits.filter(r=>r.planned).length!==Number(direct);
  });
  expect(changes.map(r=>r[0])).toEqual([]);
},30000);
