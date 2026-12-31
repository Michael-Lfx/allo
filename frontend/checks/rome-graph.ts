import ts from "typescript";
import {readFileSync,readdirSync} from "node:fs";
import {join,posix} from "node:path";
import mappings from "../../scripts/rome-files.json";

type Edge={target:string;typeOnly:boolean};

function truth(node:ts.Expression):boolean|undefined {
  if(ts.isParenthesizedExpression(node))return truth(node.expression);
  if(node.kind===ts.SyntaxKind.TrueKeyword)return true;
  if(node.kind===ts.SyntaxKind.FalseKeyword||node.kind===ts.SyntaxKind.NullKeyword)return false;
  if(ts.isNumericLiteral(node))return Number(node.text)!==0;
  if(ts.isPrefixUnaryExpression(node)&&node.operator===ts.SyntaxKind.ExclamationToken){
    const v=truth(node.operand);
    if(v!==undefined)return !v;
  }
}
function terminates(node:ts.Statement):boolean {
  if(ts.isReturnStatement(node)||ts.isThrowStatement(node))return true;
  if(ts.isBlock(node))return node.statements.some(terminates);
  if(!ts.isIfStatement(node))return false;
  const condition=truth(node.expression);
  return (condition===false || terminates(node.thenStatement)) &&
    (condition===true || !!node.elseStatement && terminates(node.elseStatement));
}

// A single forwarding JSX tag does not establish a page body, even under an alias.
// Ignore constant-dead branches, nested functions and statements after return.
type Tag=ts.JsxOpeningElement|ts.JsxSelfClosingElement;
function liveJsx(node:ts.Node,accept:(tag:Tag)=>boolean=tag=>ts.isJsxOpeningElement(tag)||/^[a-z]/.test(tag.tagName.getText())):boolean {
  const live=(child:ts.Node)=>liveJsx(child,accept);
  if(ts.isJsxElement(node))return accept(node.openingElement)||node.children.some(live);
  if(ts.isJsxSelfClosingElement(node))return accept(node);
  if(ts.isJsxFragment(node))return node.children.some(live);
  if(ts.isFunctionLike(node))return false;
  if(ts.isBlock(node)){
    for(const child of node.statements){
      if(live(child))return true;
      if(terminates(child))break;
    }
    return false;
  }
  if(ts.isIfStatement(node)||ts.isConditionalExpression(node)){
    const test=truth(ts.isIfStatement(node)?node.expression:node.condition);
    const left=ts.isIfStatement(node)?node.thenStatement:node.whenTrue;
    const right=ts.isIfStatement(node)?node.elseStatement:node.whenFalse;
    return (test!==false&&live(left))||(test!==true&&!!right&&live(right));
  }
  if(ts.isBinaryExpression(node)&&node.operatorToken.kind===ts.SyntaxKind.AmpersandAmpersandToken&&truth(node.left)===false)return false;
  if(ts.isBinaryExpression(node)&&node.operatorToken.kind===ts.SyntaxKind.BarBarToken&&truth(node.left)===true)return false;
  if(ts.isReturnStatement(node))return !!node.expression&&live(node.expression);
  if(ts.isVariableStatement(node)||ts.isExpressionStatement(node))return false;
  return !!ts.forEachChild(node,child=>live(child)||undefined);
}

export function romeGraph(sources:Map<string,string>){
  const ast=new Map<string,ts.SourceFile>();
  const edges=new Map<string,Edge[]>();
  const lookup=(file:string,spec:string)=>{
    if(!spec.startsWith("."))return;
    const stem=posix.join(posix.dirname(file),spec);
    return ["",".ts",".tsx",".js","/index.ts","/index.tsx"].map(ext=>stem+ext).find(n=>sources.has(n));
  };
  for(const [file,source] of sources){
    const tree=ts.createSourceFile(file,source,ts.ScriptTarget.Latest,true);
    ast.set(file,tree);
    const links:Edge[]=[];
    edges.set(file,links);
    function add(spec:ts.Node|undefined,typeOnly:boolean){
      if(!spec||!ts.isStringLiteralLike(spec))return;
      const target=lookup(file,spec.text);
      if(target)links.push({target,typeOnly});
    }
    const walk=(n:ts.Node)=>{
      if(ts.isImportDeclaration(n)){
        const c=n.importClause,b=c?.namedBindings;
        add(n.moduleSpecifier,!!c?.isTypeOnly||(!c?.name&&!!b&&ts.isNamedImports(b)&&!!b.elements.length&&b.elements.every(e=>e.isTypeOnly)));
      }else if(ts.isExportDeclaration(n)){
        const b=n.exportClause;
        add(n.moduleSpecifier,n.isTypeOnly||!!b&&ts.isNamedExports(b)&&b.elements.every(e=>e.isTypeOnly));
      }else if(ts.isCallExpression(n)&&n.expression.kind===ts.SyntaxKind.ImportKeyword)add(n.arguments[0],false);
      ts.forEachChild(n,walk);
    };
    walk(tree);
  }
  function reachable(entry:string,valuesOnly=true){
    const seen=new Map<string,string>([[entry,"entry"]]);
    for(const file of seen.keys())for(const edge of edges.get(file)??[]){
      if(valuesOnly&&edge.typeOnly)continue;
      if(!seen.has(edge.target))seen.set(edge.target,file);
    }
    return seen;
  }
  function binding(file:string,name:string,seen=new Set<string>()):string|undefined{
    const key=file+"#"+name;
    if(seen.has(key))return;
    seen.add(key);
    const tree=ast.get(file);
    if(!tree)return;
    for(const n of tree.statements){
      if(ts.isImportDeclaration(n)&&ts.isStringLiteral(n.moduleSpecifier)&&!n.importClause?.isTypeOnly){
        const c=n.importClause,b=c?.namedBindings;
        const target=lookup(file,n.moduleSpecifier.text);
        if(!target)continue;
        if(c?.name?.text===name)return binding(target,"default",seen);
        if(b&&ts.isNamedImports(b))for(const e of b.elements)
          if(!e.isTypeOnly&&e.name.text===name)return binding(target,e.propertyName?.text??name,seen);
      }
      if(ts.isExportDeclaration(n)&&!n.isTypeOnly){
        const target=n.moduleSpecifier&&ts.isStringLiteral(n.moduleSpecifier)?lookup(file,n.moduleSpecifier.text):file;
        if(!target)continue;
        if(!n.exportClause&&name!=="default"){
          const found=binding(target,name,seen);
          if(found)return found;
        }
        if(n.exportClause&&ts.isNamedExports(n.exportClause))for(const e of n.exportClause.elements)
          if(!e.isTypeOnly&&e.name.text===name)return binding(target,e.propertyName?.text??name,seen);
      }
      if(ts.isExportAssignment(n)&&name==="default"&&ts.isIdentifier(n.expression))return binding(file,n.expression.text,seen);
      if(ts.isFunctionDeclaration(n)&&n.body&&(n.name?.text===name||
        name==="default"&&n.modifiers?.some(m=>m.kind===ts.SyntaxKind.DefaultKeyword)))
        return liveJsx(n.body)?file:undefined;
      if(ts.isVariableStatement(n))for(const d of n.declarationList.declarations)
        if(ts.isIdentifier(d.name)&&d.name.text===name&&d.initializer&&ts.isArrowFunction(d.initializer))
          return liveJsx(d.initializer.body)?file:undefined;
    }
  }
  function renders(file:string,component:string,accept:(tag:Tag)=>boolean){
    return ast.get(file)?.statements.some(n=>ts.isFunctionDeclaration(n)&&n.name?.text===component&&
      n.body&&liveJsx(n.body,accept));
  }
  function checkRoute(shell:string,route:string,expected:string,component="FlowyShellLayout"){
    const found=renders(shell,component,n=>{
      if(n.tagName.getText()!=="Route")return false;
      const attrs=n.attributes.properties.filter(ts.isJsxAttribute);
      const path=attrs.find(a=>a.name.getText()==="path")?.initializer;
      const element=attrs.find(a=>a.name.getText()==="element")?.initializer;
      if(!path||!ts.isStringLiteral(path)||path.text!==route||!element||!ts.isJsxExpression(element))return false;
      const tag=element.expression;
      return !!tag&&ts.isJsxSelfClosingElement(tag)&&binding(shell,tag.tagName.getText())===expected;
    });
    if(!found)throw Error("F01/F02 invalid route "+route+" -> "+expected);
  }
  return {renders,reachable,binding,checkRoute,edges};
}

export function auditRome(root="frontend/assistant-web/src",enforce=true){
  const sources=new Map<string,string>();
  for(const name of readdirSync(root,{recursive:true,encoding:"utf8"})){
    if(/\.[jt]sx?$/.test(name))sources.set(name.replaceAll("\\","/"),readFileSync(join(root,name),"utf8"));
  }
  const graph=romeGraph(sources);
  const all=graph.reachable("Workspace.tsx",false),values=graph.reachable("Workspace.tsx"),main=graph.reachable("main.tsx");
  const shell="shell/FlowyShellLayout.tsx";
  if(enforce){
    for(const [route,target] of Object.entries({
      "/apps":"apps/AppsIndexPage.tsx","/app-details/:appId":"apps/AppDetailPage.tsx",
      "/sessions/*":"sessions/SessionsPage.tsx","/assistants":"assistants/AssistantsPage.tsx",
      "/onboard":"onboard/OnboardPage.tsx",
    }))graph.checkRoute(shell,route,target);
    for(const [file,name,target] of [
      [shell,"SettingsDialog","shell/SettingsDialog.tsx"],
      ["shell/SettingsDialog.tsx","SettingsTabPage","shell/settings/SettingsTabPage.tsx"],
      ["shell/settings/SettingsTabPage.tsx","ConnectionsSection","connections/ConnectionsSection.tsx"],
    ])if(!values.has(file)||graph.binding(file,name)!==target||
      !graph.renders(file,posix.basename(file,".tsx"),tag=>tag.tagName.getText()===name))throw Error("F01/F02 "+name);
  }
  const rows=Object.entries(mappings).flatMap(([batch,entries])=>Object.values(entries).map(target=>({
    batch,target,workspace:all.has(target),value:values.has(target),main:main.has(target),
    consumer:values.get(target)??"",incoming:[...graph.edges].filter(([file,e])=>values.has(file)&&e.some(v=>!v.typeOnly&&v.target===target)).map(([k])=>k),
  })));
  return rows;
}
if(import.meta.main)console.log(JSON.stringify(auditRome(process.argv[2],!process.argv[2])));
