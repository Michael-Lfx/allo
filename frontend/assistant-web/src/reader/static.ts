import {parseFragment, type DefaultTreeAdapterMap} from "parse5";

const policy = '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; style-src \'unsafe-inline\'; img-src data:; font-src data:;">';
const passive=new Set("h1 h2 h3 h4 h5 h6 p pre code b strong i em section blockquote ul ol li table thead tbody tr th td br hr".split(" "));
const omit=new Set("style script iframe template object embed svg math noscript title".split(" "));
export function staticHtml(text:string) {
  let remaining=20000;
  function visit(node:DefaultTreeAdapterMap["node"],depth:number):string {
    if (--remaining<0 || depth>64) throw Error("Preview limit");
    if ("value" in node) return node.value.replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;");
    const tag="tagName" in node?node.tagName:"";
    if (omit.has(tag)) return "";
    if (tag==="br" || tag==="hr") return "<"+tag+">";
    const body="childNodes" in node?node.childNodes.map(n=>visit(n,depth+1)).join(""):"";
    return passive.has(tag)?"<"+tag+">"+body+"</"+tag+">":body;
  }
  if ((text.match(/</g)?.length??0)>20000) throw Error("Preview limit");
  return policy+visit(parseFragment(text),0);
}

export function table(text:string,separator:","|"\t") {
  const rows:string[][]=[];
  let row:string[]=[],field="",quoted=false,closed=false,count=0;
  function endField() {
    if (++count>20000) throw Error("Preview limit");
    row.push(field);
    field="";
    closed=false;
  }
  for(let i=0;i<text.length;i++) {
    const c=text[i];
    if (quoted) {
      if (c!=='"') field+=c;
      else if (text[i+1]==='"') {field+=c;i++;}
      else {quoted=false;closed=true;}
    } else if (c===separator) endField();
    else if (c==="\r" || c==="\n") {
      endField();
      rows.push(row);
      row=[];
      if (c==="\r" && text[i+1]==="\n") i++;
    } else if (closed) throw Error("Invalid field");
    else if (!field && c==='"') quoted=true;
    else field+=c;
  }
  if (quoted) throw Error("Unterminated field");
  if (field || closed || row.length) {endField();rows.push(row);}
  return rows;
}

export function format(name:string,type:string) {
  const ext=name.toLowerCase().split(".").pop();
  const mime=type.split(";")[0].toLowerCase();
  if (mime.startsWith("image/") || /^(png|jpg|jpeg|gif|webp|bmp|svg|avif)$/.test(ext??"")) return "image";
  if (mime==="text/html" || ext==="htm" || ext==="html") return "html";
  if (mime==="text/markdown" || ext==="md" || ext==="markdown") return "md";
  if (mime==="text/csv" || ext==="csv") return "csv";
  if (mime==="text/tab-separated-values" || ext==="tsv") return "tsv";
  return mime.startsWith("text/") || /^(txt|log|json|xml|yaml|yml)$/.test(ext??"")?"text":"unsupported";
}
