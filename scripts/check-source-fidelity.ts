import {auditRome} from "../frontend/checks/rome-graph";
import {verifyMapping} from "../frontend/checks/provenance";
import ts from "typescript";
import { readFileSync, existsSync, lstatSync } from "node:fs";
import { resolve } from "node:path";
import files from "./rome-files.json";
import { verifyCopy } from "../frontend/checks/i18n";

const upstream="frontend/rome/packages/web/src/";
const local="frontend/assistant-web/src/";
const read=(path:string)=>readFileSync(path,"utf8");
const failures:string[]=[];
const through=process.argv[2]??"C8";
if(!/^C[0-8]$/.test(through)) throw Error("Expected C0 through C8");
const plan=read("docs/ROME-1TO1-SOURCE-CLONE-PLAN.md");
const icons=read("frontend/design-system/src/index.tsx");
const iconLists=[...plan.matchAll(/符号\*\*：`([^`]+)`/g)];
const declarations = ts.createSourceFile("index.tsx", icons, ts.ScriptTarget.Latest).statements;
for (const [index, module] of ["lucide-react", "@radix-ui/react-icons"].entries()) {
  const names = iconLists[index]?.[1].split(", ") ?? [];
  if (new Set(names).size !== [107, 11][index]) throw Error("Incomplete icon list for " + module);
  const exported = new Set<string>();
  for (const statement of declarations) {
    if (!ts.isExportDeclaration(statement) || !statement.moduleSpecifier ||
        !ts.isStringLiteral(statement.moduleSpecifier) || statement.moduleSpecifier.text !== module ||
        !statement.exportClause || !ts.isNamedExports(statement.exportClause)) continue;
    for (const item of statement.exportClause.elements) {
      const prefix = statement.isTypeOnly || item.isTypeOnly ? "type " : "";
      exported.add(prefix + (item.propertyName ? item.propertyName.text + " as " : "") + item.name.text);
    }
  }
  for (const name of names) {
    if (!exported.has(name === "Sheet" ? "Sheet as SheetIcon" : name)) failures.push("Missing icon " + name);
  }
}
for (const [index, expected] of [19, 60, 34, 8, 57, 38, 19, 11].entries()) {
  const batch = ("C" + (index + 1)) as keyof typeof files;
  if (Object.keys(files[batch] ?? {}).length !== expected) throw Error("Incomplete mapping " + batch);
}
function flatten(value:unknown,path="",out=new Map<string,string>()) {
  if(typeof value==="string")out.set(path,value);
  else for(const [key,child] of Object.entries(value as object))flatten(child,path+"/"+key,out);
  return out;
}
for(const ns of ["activity","routines","files","onboard","apps","auth","common","chat","settings"]) {
  const pair=["en","zh-CN"].map(locale=>{
    const path="locales/"+locale+"/"+ns+".json";
    const before=flatten(JSON.parse(read(upstream+"i18n/"+path)));
    const resource=JSON.parse(read(local+path));
    const after=flatten(resource);
    const missing=[...before.keys()].filter(k=>!after.has(k));
    if(missing.length)failures.push(path+" missing "+missing.length+" keys");
    console.log(path,before.size-missing.length,"/",before.size);
    return resource;
  });
  verifyCopy(pair[0],pair[1]);
}

function effective(text:string){
  return text.split(/\r?\n/).map(line=>line.trim()).filter(line=>line && !/^(?:\/\/|\/\*|\*|\{\/\*)/.test(line));
}
const targets=new Set<string>();
const sources=new Set<string>();
const identities=new Set<string>();
for(const [batch,entries] of Object.entries(files)){
  if(batch>through)continue;
  for(const [source,target] of Object.entries(entries)){
    const path=local+target;
    const key=resolve(path).toLowerCase();
    if(targets.has(key)||sources.has(source))throw Error("Duplicate mapping "+source+" → "+target);
    targets.add(key);
    sources.add(source);
    const original=effective(read(upstream+source));
    if(!existsSync(path)||!lstatSync(path).isFile()){
      failures.push("Missing "+target);
      continue;
    }
    const stat = lstatSync(path, { bigint: true });
    const identity = stat.dev + "/" + stat.ino;
    if (identities.has(identity) || stat.nlink > 1n) throw Error("Shared file " + target);
    identities.add(identity);
    const candidate=effective(read(path));
    const counts=new Map<string,number>();
    for(const line of original)counts.set(line,(counts.get(line)??0)+1);
    let hits=0;
    for(const line of candidate){
      const left=counts.get(line)??0;
      if(left>0){hits++;counts.set(line,left-1);}
    }
    const hit=hits/Math.max(1,candidate.length);
    const retained=candidate.length/Math.max(1,original.length);
    const report=[batch,target,candidate.length+"/"+original.length,"match="+(100*hit).toFixed(1)+"%","length="+(100*retained).toFixed(1)+"%"].join(" ");
    console.log(report);
    if(hit<0.65||retained<0.45)failures.push(report);
  }
}
console.log("Through",through,targets.size,"mappings,",failures.length,"failures");
if(failures.length){console.error(failures.join("\n"));process.exitCode=1;}

verifyMapping(files);
if(through==="C8"){
  const rows=auditRome();
  console.log("Static relative graph",Object.fromEntries((["workspace","value","main"] as const).map(k=>[k,rows.filter(r=>r[k]).length])));
  for(const row of rows)if(!row.value)console.log("Outside workspace value graph",row.batch,row.target);
}
