import { expect, test } from "bun:test";
import { verify, verifyMapping, verifyInventory } from "./provenance";
const row = {
  sha: "7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b", source: "packages/ui/src/button.tsx",
  target: "frontend/design-system/src/components/button.tsx", changes: "local imports",
  tests: "frontend/checks/provenance.test.ts", license: "MIT",
};
test("W09-SHA rejects wrong pin, missing metadata and escaping paths", () => {
  for (const diff of [{sha:"7a2e7456b"}, {license:""}, {source:"packages/../a"}, {tests:""}, {changes:""}])
    expect(() => verify([{...row,...diff}], [row.target])).toThrow();
});
test("W09 inventory matches the scanned tree one-to-one", () => {
  verify([row], [row.target]);
  expect(() => verify([], [row.target])).toThrow();
  expect(() => verify([row], [])).toThrow();
  expect(() => verify([row,row], [row.target])).toThrow();
});

import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import * as provenance from "./provenance";

test("W09 discovers unregistered files even outside known feature folders", () => {
  const root = mkdtempSync(join(tmpdir(), "pa-w09-"));
  try {
    const extra = "frontend/assistant-web/src/new-feature/nested/Extra.tsx";
    for (const path of [row.target, extra, "frontend/assistant-web/src/main.tsx"]) {
      mkdirSync(join(root, path, ".."), {recursive:true});
      writeFileSync(join(root, path), "");
    }
    const files = provenance.scanSources(root);
    expect(files.sort()).toEqual([extra, row.target]);
    expect(() => verify([row], files)).toThrow(extra);
    expect(() => verify([row], [row.target,row.target])).toThrow();
  } finally {
    rmSync(root, {recursive:true, force:true});
  }
});

import mapping from "../../scripts/rome-files.json";
import entries from "../provenance/rome-sources.json";

test("R11 verify mapped source as well as presence",()=>{
  const target="frontend/assistant-web/src/shell/SettingsDialog.tsx";
  const registered=entries.find(e=>e.target===target)!;
  expect(registered.source).toBe("packages/web/src/pages/SettingsDialog.tsx");
  expect(()=>verify([{...registered,source:"packages/web/src/pages/SettingsTabPage.tsx"}],[target])).toThrow();
  expect(()=>verify([{...row,source:"packages/ui/src/nonexistent.tsx"}],[row.target])).toThrow();
});

test("F03 deleting or substituting a required mapping is rejected",()=>{
  const changed=structuredClone(mapping);
  const key=Object.keys(changed.C1)[0] as keyof typeof changed.C1;
  Reflect.deleteProperty(changed.C1,key);
  expect(()=>verifyMapping(changed)).toThrow("F03");
  changed.C1[key]="another.tsx";
  expect(()=>verifyMapping(changed)).toThrow("F03");
  expect(()=>verifyInventory([row],[row.target])).toThrow("unregistered mapping");
});
