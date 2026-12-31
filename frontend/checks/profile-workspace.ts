import {checkWorkspace,packages} from "./boundaries";
import ts from "typescript";
import {readdirSync,readFileSync} from "node:fs";
import {join} from "node:path";
const root=process.argv[2] ?? process.cwd();
const timed=async(op:()=>unknown)=>{const start=performance.now();await op();return (performance.now()-start).toFixed(2)};
// First invocation in this process, without flushing the OS cache.
const cold=await timed(()=>checkWorkspace(root));
const warm=await timed(()=>checkWorkspace(root));
const sources=new Map<string,string>();
const io=await timed(()=>{for(const layer of packages){
 const dir=join(root,"frontend",layer,"src");
 for(const entry of readdirSync(dir,{recursive:true,withFileTypes:true})){
   if(!entry.isFile()||!/\.[cm]?[jt]sx?$/.test(entry.name))continue;
   const file=join(entry.parentPath,entry.name);
   sources.set(file,readFileSync(file,"utf8"));
 }
}});
const parse=await timed(()=>{for(const [file,source] of sources) ts.createSourceFile(file,source,ts.ScriptTarget.Latest,true)});
console.log({root,files:sources.size,cold,warm,io,parse});

if(Number(cold)>5000)throw Error("B1 over 5000 ms");
