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
  expect(sample('export {default as Page} from "./Bridge"; function Original(){return <main/>}')).toThrow();
  expect(sample('import Bridge from "./Bridge"; export function Page(){return <Bridge/>}')).toThrow();
});
test("F02 reject dead page or route",()=>{
  for(const body of ["return false && <main/>","if(false)return <main/>;return null","return null;return <main/>","return <>{false && <main/>}</>"])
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
