import {copyFileSync,readFileSync,writeFileSync} from "node:fs";
import {verifyCopy} from "../frontend/checks/i18n";

type Tree = {[key:string]:Tree|string};
const read=(path:string):Tree=>JSON.parse(readFileSync(path,"utf8"));
const namespaces=["activity","routines","files","onboard","apps","auth","common","chat","settings"];
const pending=[];
for(const ns of namespaces){
  const pair=["en","zh-CN"].map(locale=>{
    const path="locales/"+locale+"/"+ns+".json";
    const source="frontend/rome/packages/web/src/i18n/"+path;
    const target="frontend/assistant-web/src/"+path;
    const upstream=read(source);
    const current=read(target);
    let changed=0;
    function clean(tree:Tree){
      for(const [key,value] of Object.entries(tree)){
        if(typeof value!=="string"){clean(value);continue;}
        const next=value.replace(/https?:\/\/[^\s"“”]+/gi,locale==="en"?"address":"地址")
          .replace(/\brome\b/gi,"Flowy")
          .replace(/\b(?:opencode|google|gemini|openai|anthropic)\b/gi,locale==="en"?"provider":"服务商");
        if(next!==value)changed++;
        tree[key]=next;
      }
    }
    clean(upstream);
    function merge(original:Tree,extras:Tree){
      for(const [key,value] of Object.entries(extras)){
        const known=original[key];
        if(known===undefined)original[key]=value;
        else if(typeof known==="object" && typeof value==="object")merge(known,value);
        else if(typeof known!==typeof value){
          if(original!==upstream)throw Error("Nested conflict "+path+" "+key);
          current.pa??={};
          (current.pa as Tree)[key]=value;
          original.pa=current.pa;
        }
      }
    }
    merge(upstream,current);
    console.log(path,changed,"sanitized");
    pending.push({source,target,upstream});
    return upstream;
  });
  verifyCopy(pair[0],pair[1]);
}
for(const {source,target,upstream} of pending){
  copyFileSync(source,target);
  writeFileSync(target,JSON.stringify(upstream,null,2)+"\n");
}
