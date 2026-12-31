import { join, relative, resolve } from "node:path";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import mapping from "../../scripts/rome-files.json";
import {createHash} from "node:crypto";
import { packages } from "./boundaries";

const pin = "7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b";
type Entry = Record<"sha"|"source"|"target"|"changes"|"tests"|"license", string>;

const sources = new Map<string,string>(Object.values(mapping).flatMap(batch=>Object.entries(batch).map(
  ([source,target])=>["frontend/assistant-web/src/"+target,"packages/web/src/"+source] as const)));

export function verifyMapping(value:unknown=mapping) {
  // Independent fingerprint of the ordered 246 pairs at ede58e432, including source paths.
  const digest=createHash("sha256").update(JSON.stringify(value)).digest("hex");
  if (digest!=="d48ff56ede58846a21d331ad8d6f9653bca36bf85456a08e33d86187e13f50ca")
    throw Error("F03 required Rome mapping changed");
}
export function verifyInventory(entries:Entry[],files:string[]){
  verifyMapping();
  verify(entries,files);
  const registered=new Set(entries.map(e=>e.target));
  for(const target of sources.keys()) if(!registered.has(target))throw Error("W09 unregistered mapping "+target);
}

export function verify(entries: Entry[], files: string[]) {
  const pending = new Set(files);
  if (pending.size !== files.length) throw Error("W09 duplicate scanned file");
  for (const row of entries) {
    if (sources.has(row.target) && sources.get(row.target)!==row.source)
      throw Error("W09 wrong upstream "+row.target);
    if (!existsSync(join("frontend/rome",row.source)) || row.sha !== pin || row.license !== "MIT" || !row.changes.trim() ||
        !/^packages\/(ui|web|web-content|rome-node-ui)\/src\/(?:[\w-]+\/)*[\w-]+(?:\.[\w-]+)+$/.test(row.source) ||
        !/^frontend\/(checks|assistant-web\/tests)\/[\w-]+\.test\.ts$/.test(row.tests) || !existsSync(row.tests) ||
        !pending.delete(row.target)) throw Error("W09 invalid or duplicate source for " + row.target);
  }
  if (pending.size) throw Error("W09 missing " + [...pending].join(", "));
}

// Explicit Flowy originals and separately verified font assets. New files require review.
const localFiles = new Set([
  "frontend/assistant-web/src/Workspace.tsx",
  "frontend/assistant-web/src/assistant-api/decode.ts",
  "frontend/assistant-web/src/assistant-api/files.ts",
  "frontend/assistant-web/src/assistant-api/inputs.ts",
  "frontend/assistant-web/src/assistant-api/session.ts",
  "frontend/assistant-web/src/assistant-api/task.ts",
  "frontend/assistant-web/src/assistant-api/transcript.ts",
  "frontend/assistant-web/src/backend-stubs/client.tsx",
  "frontend/assistant-web/src/backend-stubs/index.ts",
  "frontend/assistant-web/src/backend-stubs/registry.ts",
  "frontend/assistant-web/src/backend-stubs/types.ts",
  "frontend/assistant-web/src/i18n.ts",
  "frontend/assistant-web/src/main.tsx",
  "frontend/assistant-web/src/mount.tsx",
  "frontend/assistant-web/src/reader/static.ts",
  "frontend/assistant-web/src/shell.css",
  "frontend/assistant-web/src/theme-boot.js",
  "frontend/assistant-web/src/usage-dashboard/en/usage.json",
  "frontend/assistant-web/src/usage-dashboard/metrics.ts",
  "frontend/assistant-web/src/usage-dashboard/model.ts",
  "frontend/assistant-web/src/usage-dashboard/zh-CN/usage.json",
  "frontend/assistant-web/src/workspace.css",
  "frontend/design-system/src/fonts/funnel-sans-latin-300-normal.woff2",
  "frontend/design-system/src/fonts/funnel-sans-latin-400-normal.woff2",
  "frontend/design-system/src/fonts/funnel-sans-latin-500-normal.woff2",
  "frontend/design-system/src/fonts/funnel-sans-latin-600-normal.woff2",
  "frontend/design-system/src/fonts/funnel-sans-latin-700-normal.woff2",
  "frontend/design-system/src/fonts/petrona-latin-400-normal.woff2",
  "frontend/design-system/src/fonts/petrona-latin-500-normal.woff2",
  "frontend/design-system/src/fonts/petrona-latin-600-normal.woff2",
  "frontend/design-system/src/fonts/petrona-latin-700-normal.woff2",
  "frontend/design-system/src/fonts/petrona-latin-400-italic.woff2",
  "frontend/design-system/src/fonts/petrona-latin-500-italic.woff2",
  "frontend/design-system/src/fonts/ibm-plex-mono-latin-400-normal.woff2",
  "frontend/design-system/src/fonts/ibm-plex-mono-latin-500-normal.woff2",
  "frontend/design-system/src/fonts/ibm-plex-mono-latin-600-normal.woff2",
  "frontend/design-system/src/index.tsx",
  "frontend/design-system/src/styles.css",
  "frontend/desktop-bridge/src/index.ts",
  "frontend/desktop-bridge/src/protocol.ts",
]);

export function scanSources(root = process.cwd()) {
  return packages.flatMap(layer => {
    const src = resolve(root, "frontend", layer, "src");
    if (!existsSync(src)) return [];
    return readdirSync(src, {recursive:true, withFileTypes:true})
      .filter(f => !f.isDirectory())
      .map(f => relative(root, join(f.parentPath, f.name)).replaceAll("\\", "/"))
      .filter(path => !localFiles.has(path));
  });
}

if (import.meta.main) {
  const entries: Entry[] = JSON.parse(readFileSync("frontend/provenance/rome-sources.json", "utf8"));
  verifyInventory(entries, scanSources());
  const markdown = [
    "# Rome 迁入明细", "", "上游 " + pin, "",
    "| 来源 | 目标 | 改动 | 测试 | 许可 |", "|---|---|---|---|---|",
    ...entries.map(e => "| " + [e.source,e.target,e.changes,e.tests,e.license].join(" | ") + " |"),
  ].join("\n") + "\n";
  if (process.argv.includes("--print")) process.stdout.write(markdown);
  else if (readFileSync("frontend/provenance/README.md", "utf8").replaceAll("\r\n","\n") !== markdown)
    throw Error("Run bun frontend/checks/provenance.ts --print > frontend/provenance/README.md");
}
