import { expect, test } from "bun:test";
import { verify } from "./provenance";
const row = {
  sha: "7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b", source: "packages/ui/src/button.tsx",
  target: "frontend/design-system/src/rome/button.tsx", changes: "local imports",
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
