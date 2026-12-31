import { readFile } from "node:fs/promises";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, isAbsolute, join, relative, resolve } from "node:path";
import ts from "typescript";

export const packages = ["assistant-web", "desktop-bridge", "design-system"] as const;
export type Layer = (typeof packages)[number];

// Keep both manifests and imports explicit. Unknown aliases and package internals fail closed.
const allowed: Record<Layer, string[]> = {
  "assistant-web": [
    "@flowy/morning-brief", "@flowy/design-system/markdown", "@flowy/design-system/markdown.css",
    "react-router-dom", "@tanstack/react-query",
    "i18next", "react-i18next", "i18next-browser-languagedetector",
    "react", "react-dom", "react-dom/client", "@flowy/design-system",
    "@flowy/design-system/styles.css", "@flowy/desktop-bridge",
  ],
  "design-system": [
    "streamdown", "@streamdown/code", "@streamdown/cjk", "@streamdown/math",
    "katex", "pele", "pele/lazy",
    "react",
    "react-dom",
    "@radix-ui/react-avatar",
    "@radix-ui/react-checkbox",
    "@radix-ui/react-context-menu",
    "@radix-ui/react-dialog",
    "@radix-ui/react-dropdown-menu",
    "@radix-ui/react-hover-card",
    "@radix-ui/react-icons",
    "@radix-ui/react-popover",
    "@radix-ui/react-radio-group",
    "@radix-ui/react-scroll-area",
    "@radix-ui/react-select",
    "@radix-ui/react-slot",
    "@radix-ui/react-switch",
    "@radix-ui/react-tabs",
    "@radix-ui/react-toolbar",
    "@radix-ui/react-tooltip",
    "class-variance-authority",
    "clsx",
    "cmdk",
    "input-otp",
    "react-day-picker",
    "lucide-react",
    "sonner",
    "sonner/dist/styles.css",
    "tailwind-merge"
  ],
  "desktop-bridge": ["@tauri-apps/api", "@tauri-apps/api/core", "@tauri-apps/api/event"],
};

export const testOnly = /(?:^|\/)(?:__tests__|tests?|__fixtures__|fixtures?|mocks?|dev|contract-v1\.examples)(?:[./]|$)|\.(?:test|spec|stories|verify)\./i;

function checkImport(layer: Layer, file: string, spec: string) {
  if (spec==="recharts" && layer==="assistant-web" &&
      (file==="package.json" || file.replaceAll("\\","/")==="usage-dashboard/Charts.tsx")) return;
  if (spec==="parse5" && layer==="assistant-web" &&
      (file==="package.json" || file.replaceAll("\\","/")==="reader/static.ts")) return;
  if (spec.startsWith("@tauri-apps/") && layer !== "desktop-bridge") {
    throw new Error(`B1-FE-01: ${file} imports ${spec} outside desktop-bridge`);
  }
  if ((spec === "zod" || spec === "uuid") && layer === "assistant-web" &&
      (file === "package.json" || file.replaceAll("\\", "/").startsWith("assistant-api/"))) return;
  if (allowed[layer].includes(spec)) return;
  if (/^\.{1,2}\//.test(spec) && !/[\\%?#]/.test(spec)) {
    const root = resolve("frontend", layer, "src");
    const target = relative(root, resolve(root, dirname(file), spec)).replaceAll("\\", "/");
    if (!isAbsolute(target) && !/^(?:\.\.|node_modules)(?:\/|$)/.test(target) && !testOnly.test(target)) return;
  }
  throw new Error(`B1-FE-02: ${layer}/${file} cannot import ${spec}`);
}

// Check capability access, not words in messages, translations or type declarations.
const restricted = new Set([
  "__TAURI__", "__TAURI_INTERNALS__", "fetch", "XMLHttpRequest", "WebSocket",
  "EventSource", "sendBeacon", "indexedDB", "sessionStorage", "SharedWorker",
]);

function checkCapability(node: ts.Node, file: string) {
  const member = ts.isPropertyAccessExpression(node) || ts.isElementAccessExpression(node);
  const name = ts.isIdentifier(node) ? node.text
    : ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression)
      ? node.argumentExpression.text : "";
  const fail = (detail: string) => {
    throw new Error(`B1-FE-03: ${file} cannot access ${detail}`);
  };
  if (restricted.has(name)) fail(name);
  if (name === "localStorage") {
    const ref = ts.isPropertyAccessExpression(node.parent) && node.parent.name === node ? node.parent : node;
    const method = ref.parent;
    if (ts.isPropertyAccessExpression(method) && /^(getItem|setItem|removeItem)$/.test(method.name.text)
        && ts.isCallExpression(method.parent)) {
      const key = method.parent.arguments[0];
      if (key && ts.isStringLiteralLike(key) && /^flowy-(theme(-name)?|language|ui-scale|sidebar-(names|collapsed|width))$/.test(key.text)) return;
    }
    fail("non-preference storage");
  }
  if (!member) return;
  const prop = ts.isPropertyAccessExpression(node) ? node.name.text : name;
  if (prop === "credentials" || prop === "cookie") fail(prop);
  if (prop === "env" || prop === "glob") {
    if (prop === "env" && ts.isMetaProperty(node.expression) &&
        ts.isPropertyAccessExpression(node.parent) && /^(DEV|PROD|MODE|BASE_URL)$/.test(node.parent.name.text)) return;
    fail(prop);
  }
}

export function checkSource(layer: Layer, file: string, source: string) {
  const ast = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const chartOutlet = file.replaceAll("\\","/")==="usage-dashboard/Charts.tsx";
  const charts = new Set(["UsageBars","ActivityTrend"]);
  if (chartOutlet) for (const statement of ast.statements) {
    if (ts.isExportDeclaration(statement) || ts.isExportAssignment(statement) ||
        (ts.canHaveModifiers(statement) && ts.getModifiers(statement)?.some(m=>m.kind===ts.SyntaxKind.ExportKeyword) &&
        !(ts.isFunctionDeclaration(statement) && statement.name && charts.has(statement.name.text))))
      throw Error("B1: chart outlet only exports presentation components");
  }
  function inspect(spec: ts.Node | undefined) {
    if (!spec || !ts.isStringLiteralLike(spec)) {
      throw new Error(`B1-FE-02: ${file} needs a literal module path`);
    }
    checkImport(layer, file, spec.text);
    if (spec.text==="recharts" && !ts.isImportDeclaration(spec.parent))
      throw Error("B1: chart primitives cannot be re-exported");
    if (/(^|\/)usage-dashboard\/Charts(?:\.tsx?)?$/.test(spec.text)) {
      const clause=ts.isImportDeclaration(spec.parent) ? spec.parent.importClause : undefined;
      const names=clause?.namedBindings;
      if (clause?.name || !names || !ts.isNamedImports(names) ||
          names.elements.some(e=>!charts.has((e.propertyName??e.name).text)))
        throw Error("B1: import only controlled charts");
    }
  }
  const offline=/-offline\.tsx?$/.test(file);
  function visit(node: ts.Node) {
    if (offline && (ts.isFunctionDeclaration(node)||ts.isFunctionExpression(node)||
        ts.isMethodDeclaration(node)||ts.isArrowFunction(node)) && node.body) {
      const owner=node.name??(ts.isPropertyAssignment(node.parent)||ts.isVariableDeclaration(node.parent)
        ? node.parent.name:undefined);
      const name=owner?.getText(ast)??"";
      const asyncFn=node.modifiers?.some(m=>m.kind===ts.SyntaxKind.AsyncKeyword);
      const body=ts.isBlock(node.body)?node.body.statements:undefined;
      let value:ts.Node|undefined=body ? body.length===1 && ts.isReturnStatement(body[0])?
        body[0].expression:undefined : node.body;
      while(value && ts.isParenthesizedExpression(value))value=value.expression;
      const empty=body?.length===0 || (value && ts.isIdentifier(value) && value.text==="undefined") ||
        (body?.length===1 && ts.isReturnStatement(body[0]) && !value);
      const resolved=value && ts.isCallExpression(value) && value.expression.getText(ast)==="Promise.resolve";
      const ok=value && ts.isObjectLiteralExpression(value) && value.properties.some(p=>
        ts.isPropertyAssignment(p)&&p.name.getText(ast)==="ok"&&p.initializer.kind===ts.SyntaxKind.TrueKeyword);
      if ((asyncFn && (empty || ok)) || resolved) throw Error("F05 offline success "+file+" "+name);
    }
    if (ts.isIdentifier(node) && node.text==="Worker" && !ts.isTypeReferenceNode(node.parent)
        && !ts.isTypeOfExpression(node.parent)) {
      const ctor = node.parent;
      const args = ts.isNewExpression(ctor) ? ctor.arguments : undefined;
      const url = args?.[0];
      const options = args?.[1];
      if (layer!=="design-system" || file.replaceAll("\\","/")!=="markdown/code-highlighter.ts" ||
          !url || !ts.isNewExpression(url) || url.expression.getText(ast)!=="URL" ||
          url.arguments?.length!==2 || !ts.isStringLiteral(url.arguments[0]) ||
          url.arguments[0].text!=="./code-highlighter.worker.ts" ||
          url.arguments[1].getText(ast)!=="import.meta.url" || !options ||
          !ts.isObjectLiteralExpression(options) ||
          !options.properties.some(p=>ts.isPropertyAssignment(p) && p.name.getText(ast)==="type" &&
            ts.isStringLiteral(p.initializer) && p.initializer.text==="module")) {
        throw Error("B1-FE-03: unexpected worker in " + file);
      }
    }
    checkCapability(node, file);
    if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) {
      if (node.moduleSpecifier) inspect(node.moduleSpecifier);
    } else if (ts.isExternalModuleReference(node)) {
      inspect(node.expression);
    } else if (ts.isImportTypeNode(node) && ts.isLiteralTypeNode(node.argument)) {
      inspect(node.argument.literal);
    } else if (ts.isCallExpression(node)) {
      const call = node.expression;
      if (call.kind === ts.SyntaxKind.ImportKeyword || (ts.isIdentifier(call) && call.text === "require")) {
        inspect(node.arguments[0]);
      }
    }
    ts.forEachChild(node, visit);
  }
  visit(ast);
}

export async function checkWorkspace(root: string) {
  for (const layer of packages) {
    const dir = resolve(root, "frontend", layer, "src");
    const manifest = JSON.parse(readFileSync(join(dir, "../package.json"), "utf8"));
    for (const key of ["dependencies", "peerDependencies", "optionalDependencies", "devDependencies"]) {
      for (const dep of Object.keys(manifest[key] ?? {})) checkImport(layer, "package.json", dep);
    }
    const files:string[]=[];
    for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
      const file = join(entry.parentPath, entry.name);
      if (entry.isSymbolicLink()) throw new Error(`B1-FE-02: linked source: ${file}`);
      if (!entry.isFile() || !/\.[cm]?[jt]sx?$/.test(entry.name)) continue;
      files.push(file);
    }
    // Bound simultaneous opens, then validate in directory order for stable diagnostics.
    for (let i=0;i<files.length;i+=16) {
      const batch=files.slice(i,i+16);
      const sources=await Promise.all(batch.map(file=>readFile(file,"utf8")));
      batch.forEach((file,index)=>checkSource(layer,relative(dir,file),sources[index]));
    }
  }
}
