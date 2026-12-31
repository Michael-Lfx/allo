import {expect,test} from "bun:test";
import {romeGraph} from "./rome-graph";

const route='<Route path="/x" element={<Page/>}/>';
function sample(page:string,body=route){
  const graph=romeGraph(new Map([
    ["shell.tsx",`import {Page} from "./Page"; export function FlowyShellLayout(){return <Routes>${body}</Routes>}`],
    ["Page.tsx",page],
    ["Bridge.tsx","export default function Bridge(){return <aside/>}"],
  ]));
  return ()=>graph.checkRoute("shell.tsx","/x","Page.tsx");
}
const real="export function Page(){return <main/>}";
test("F01 reject re-export, direct proxy and unused original",()=>{
  expect(sample(real)).not.toThrow();
  expect(sample('import Simple from "./Bridge"; export function Page(){return <Simple/>}')).toThrow();
  expect(sample('export {default as Page} from "./Bridge"; function Original(){return <main/>}')).toThrow();
  expect(sample('import Bridge from "./Bridge"; export function Page(){return <Bridge/>}')).toThrow();
});
test("F02 reject dead page or route",()=>{
  for(const body of ["if(true)return null;return <main/>","if(1){return null}return <main/>","return false && <main/>","if(false)return <main/>;return null","return null;return <main/>","return <>{false && <main/>}</>"])
    expect(sample("export function Page(){"+body+"}")).toThrow();
  expect(sample(real,"{false && "+route+"}")).toThrow();
});
test("separate type edges and follow aliased default re-export",()=>{
  const graph=romeGraph(new Map([
    ["a.ts",'import type {T} from "./types";import {type U} from "./other";import {X as Page} from "./b"'],
    ["b.ts",'export {default as X} from "./c"'],
    ["c.tsx","export default function C(){return <main/>}"],
    ["types.ts",""],["other.ts",""],
  ]));
  expect(graph.binding("a.ts","Page")).toBe("c.tsx");
  expect([...graph.reachable("a.ts").keys()]).toEqual(["a.ts","b.ts","c.tsx"]);
  expect(graph.reachable("a.ts",false).size).toBe(5);
});

import {readFileSync} from "node:fs";
import {auditRome} from "./rome-graph";

test("R11/R12 consumer ledger records every mapping including blocked files",()=>{
  const rows=auditRome();
  const lines=readFileSync("docs/ROME-CONSUMERS.md","utf8").split(/\r?\n/).filter(line=>line.includes(" → "));
  expect(lines.length).toBe(rows.length);
  for(const [i,row] of rows.entries()){
    const [,batch,target,flags,parents,status]=lines[i].split("|").map(s=>s.trim());
    expect(batch.split(" ")[0]).toBe(row.batch);
    expect(target).toBe("`"+row.target+"`");
    expect(flags.split(" → ")[1]).toBe(Number(row.workspace).toString()+Number(row.value));
    expect(parents.split("、").sort()).toEqual(row.value ? [...row.incoming].sort() : ["—"]);
    if(!row.value||batch.includes("★"))expect(status).toMatch(/^[A-F] /);
    if(status.startsWith("C "))expect(status).toMatch(/BG-\d{3}|BG-DOC/);
  }
});
