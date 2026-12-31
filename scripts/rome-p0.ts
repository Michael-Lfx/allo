// Run from repo root. Only emit JSON to stdout. Never import or execute Rome code.
import ts from "typescript";
import { readFileSync, existsSync, statSync } from "node:fs";
import { posix as path } from "node:path";
const read = (f: string) => readFileSync(f, "utf8");
const kit = "@flowy/design-system";
const shared = (s: string) => /^(@rome-os\/ui(?:\/.*)?|@\/components\/ui\/.+|@\/lib\/utils|lucide-react|sonner)$/.test(s);
const business = /useChatTaskList|useLiveEvents|chat-api|@rome\/api-types/;
const parse = (text: string, file: string) => ts.createSourceFile(file,text,ts.ScriptTarget.Latest,true);
export function scan(text: string, file: string) {
  const refs: {spec:string, names:string[], review:boolean}[] = [];
  if (file.endsWith(".css")) {
    for (const m of text.replace(/\/\*[\s\S]*?\*\//g,"").matchAll(/(?:@(?:import|source|plugin|reference)\s+(?:not\s+)?|url\(\s*)(?:url\()?["']?([^"')\s;]+)/g))
      if (!m[1].startsWith("inline(")) refs.push({spec:m[1],names:[],review:m[0].startsWith("@source")});
  } else if (/\.[cm]?[jt]sx?$/.test(file)) {
    function visit(n:ts.Node) {
      let arg:ts.Node|undefined, bindings:ts.NamedImportBindings|ts.NamedExportBindings|undefined;
      if (ts.isImportDeclaration(n) || ts.isExportDeclaration(n)) {
        arg=n.moduleSpecifier;
        bindings=ts.isImportDeclaration(n)?n.importClause?.namedBindings:n.exportClause;
      } else if (ts.isCallExpression(n) && (n.expression.kind===ts.SyntaxKind.ImportKeyword || n.expression.getText()==="require")) arg=n.arguments[0];
      else if (ts.isImportTypeNode(n) && ts.isLiteralTypeNode(n.argument)) arg=n.argument.literal;
      else if (ts.isNewExpression(n) && n.expression.getText()==="URL" && n.arguments?.[1]?.getText()==="import.meta.url") arg=n.arguments[0];
      if (arg) {
        const spec=ts.isStringLiteralLike(arg)?arg.text:"<computed>";
        const names=bindings && "elements" in bindings ? bindings.elements.map(e=>(e.propertyName??e.name).text):[];
        refs.push({spec,names,review:business.test(n.getText()) || spec==="<computed>"});
      }
      ts.forEachChild(n,visit);
    }
    visit(parse(text,file));
  }
  return refs;
}

export function relativeRoutes(destination:string, targets:Map<string,string>) {
  const scope=destination.match(/^frontend\/(?:assistant-web|design-system)\/src\//)?.[0];
  function check(file:string) {
    if (!scope || !file.startsWith(scope) || path.normalize(file)!==file || /[|\\\s]/.test(file)) throw Error(file);
  }
  check(destination);
  const routes=new Map<string,string>();
  for (const [spec,target] of targets) {
    check(target);
    if (target===destination) throw Error("self import");
    const rel=path.relative(path.dirname(destination),target).replace(/\.tsx?$/,"");
    routes.set(spec,rel.startsWith("../")?rel:"./"+rel);
  }
  return routes;
}

// Caller supplies reviewed module paths relative to the destination. No filesystem writes.
export function rewrite(text:string, exports: Set<string>, routes: Map<string,string>) {
  const file=parse(text,"input.tsx"), names:string[]=[], locals=new Set<string>();
  const edits:{start:number,end:number,value:string}[]=[];
  for (const [source,target] of routes) {
    if (!/^\.{1,2}\//.test(target) || (routes.has(target) && routes.get(target)!==target))
      throw Error("ambiguous route: "+source);
  }
  const approved=new Set(routes.values());
  function reserve(id:ts.BindingName) {
    if (ts.isIdentifier(id)) locals.add(id.text);
    else for (const b of id.elements) if (ts.isBindingElement(b)) reserve(b.name);
  }
  function check(n:ts.Node) {
    if ((ts.isExportDeclaration(n) && n.moduleSpecifier) || ts.isImportTypeNode(n) ||
        (ts.isCallExpression(n) && (n.expression.kind===ts.SyntaxKind.ImportKeyword || n.expression.getText()==="require")) ||
        (ts.isNewExpression(n) && n.arguments?.[1]?.getText()==="import.meta.url"))
      throw Error("review non-static reference: "+n.getText());
    ts.forEachChild(n,check);
  }
  check(file);
  for (const n of file.statements) {
    if (ts.isVariableStatement(n)) n.declarationList.declarations.forEach(d=>reserve(d.name));
    if ((ts.isClassDeclaration(n) || ts.isFunctionDeclaration(n) || ts.isTypeAliasDeclaration(n) ||
        ts.isEnumDeclaration(n) || ts.isInterfaceDeclaration(n)) && n.name) reserve(n.name);
  }
  for (const n of file.statements) {
    if (!ts.isImportDeclaration(n) || !ts.isStringLiteral(n.moduleSpecifier)) continue;
    if (business.test(n.getText())) throw Error("business import: "+n.moduleSpecifier.text);
    const m=n.moduleSpecifier, spec=m.text;
    const clause=n.importClause, bindings=clause?.namedBindings;
    const ids=bindings && ts.isNamedImports(bindings)?bindings.elements.map(e=>e.name.text):bindings?[bindings.name.text]:[];
    if (clause?.name) ids.push(clause.name.text);
    for (const id of ids) {
      if (locals.has(id)) throw Error(id);
      locals.add(id);
    }
    if (shared(spec) || spec===kit) {
      const c=n.importClause, b=c?.namedBindings;
      if (!c || c.name || !b || !ts.isNamedImports(b) || !b.elements.length || n.attributes || /\/[/*]/.test(n.getText())) throw Error(spec);
      for (const e of b.elements) {
        const source=(e.propertyName??e.name).text;
        if (!exports.has(source)) throw Error(source);
        names.push((c.isTypeOnly?"type ":"")+e.getText());
      }
      edits.push({start:n.getStart(),end:n.end,value:""});
    } else if (routes.has(spec)) edits.push({start:m.getStart(),end:m.end,value:JSON.stringify(routes.get(spec))});
    else if (!approved.has(spec) && !["react","react-dom","react-i18next","react-router-dom","i18next"].includes(spec)) throw Error(spec);
  }
  const first=edits.find(e=>!e.value);
  if (first) first.value='import { '+names.join(", ")+' } from "' + kit + '";';
  for (const e of edits.reverse()) text=text.slice(0,e.start)+e.value+text.slice(e.end);
  return text;
}

export function kitExports() {
  const entry="frontend/design-system/src/index.tsx";
  const program=ts.createProgram([entry],{jsx:ts.JsxEmit.ReactJSX,module:ts.ModuleKind.ESNext,moduleResolution:ts.ModuleResolutionKind.Bundler,skipLibCheck:true,types:[]});
  const checker=program.getTypeChecker(), sym=checker.getSymbolAtLocation(program.getSourceFile(entry)!)!;
  return new Set(checker.getExportsOfModule(sym).map(s=>s.name));
}

if (import.meta.main) {
  const root="frontend/rome/", available=kitExports();
  const queue=read("docs/ROME-REBUILD.tsv").trimEnd().split(/\r?\n/).slice(1).filter(r=>!r.startsWith("REF\t")).map(r=>r.split("\t")[2]);
  const planned=new Set(queue), seen=new Set(queue), refs=[];
  function resolve(file:string,s:string) {
    const base=s.startsWith("@/")?"packages/web/src/"+s.slice(2):s.startsWith(".")?path.join(path.dirname(file),s):"";
    if (!base || base.startsWith("../")) return;
    const stem=base.replace(/\.js$/,"");
    return ["",".ts",".tsx",".js",".jsx",".json",".css","/index.ts","/index.tsx"].map(ext=>ext?stem+ext:base)
      .find(f=>existsSync(root+f)&&statSync(root+f).isFile());
  }
  for (const file of queue) {
    for (const ref of scan(read(root+file),file)) {
      const target=resolve(file,ref.spec);
      if (target && !seen.has(target)) { seen.add(target); queue.push(target); }
      const missing=file.startsWith("packages/web/") && shared(ref.spec)?ref.names.filter(n=>!available.has(n)):[];
      const review=ref.review || !!missing.length || (/^(@\/|\.)/.test(ref.spec) && (!target || !planned.has(target)));
      refs.push({...ref,file,planned:planned.has(file),target,missing,review});
    }
  }
  console.log(JSON.stringify({files:queue,refs},null,2));
}
