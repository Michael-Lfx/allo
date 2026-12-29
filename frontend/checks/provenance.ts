import { existsSync, readdirSync, readFileSync } from "node:fs";
import { packages } from "./boundaries";

const pin = "7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b";
type Entry = Record<"sha"|"source"|"target"|"changes"|"tests"|"license", string>;

export function verify(entries: Entry[], files: string[]) {
  const pending = new Set(files);
  for (const row of entries) {
    if (row.sha !== pin || row.license !== "MIT" || !row.changes.trim() ||
        !/^packages\/(ui|web)\/src\/(?:[\w-]+\/)*[\w-]+(?:\.[\w-]+)+$/.test(row.source) ||
        !/^frontend\/(checks|assistant-web\/tests)\/[\w-]+\.test\.ts$/.test(row.tests) || !existsSync(row.tests) ||
        !pending.delete(row.target)) throw Error("W09 invalid or duplicate source for " + row.target);
  }
  if (pending.size) throw Error("W09 missing " + [...pending].join(", "));
}

if (import.meta.main) {
  const entries: Entry[] = JSON.parse(readFileSync("frontend/provenance/rome-sources.json", "utf8"));
  const files = packages.flatMap(layer => {
    const root = "frontend/" + layer + "/src/rome";
    if (!existsSync(root)) return [];
    return readdirSync(root, {recursive:true, withFileTypes:true}).filter(f => !f.isDirectory())
      .map(f => (f.parentPath + "/" + f.name).replaceAll("\\", "/"));
  });
  verify(entries, files);
  const markdown = [
    "# Rome 迁入明细", "", "上游 " + pin, "",
    "| 来源 | 目标 | 改动 | 测试 | 许可 |", "|---|---|---|---|---|",
    ...entries.map(e => "| " + [e.source,e.target,e.changes,e.tests,e.license].join(" | ") + " |"),
  ].join("\n") + "\n";
  if (process.argv.includes("--print")) process.stdout.write(markdown);
  else if (readFileSync("frontend/provenance/README.md", "utf8").replaceAll("\r\n","\n") !== markdown)
    throw Error("Run bun frontend/checks/provenance.ts --print > frontend/provenance/README.md");
}
