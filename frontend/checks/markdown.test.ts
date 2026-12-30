import { expect, test } from "bun:test";
import { checkSource } from "./boundaries";
import { readFileSync } from "node:fs";

test("Markdown plugins are visual dependencies only",()=>{
  for(const dep of ["streamdown","@streamdown/math","@streamdown/code","@streamdown/cjk","pele/lazy","katex"]) {
    const code='import "'+dep+'"';
    for(const layer of ["assistant-web","desktop-bridge"] as const)
      expect(()=>checkSource(layer,"page.ts",code)).toThrow();
    checkSource("design-system","markdown/markdown.tsx",code);
  }
});
test("only local module workers may provide highlighting",()=>{
  for(const source of ['new Worker("https://example.invalid/a")','new Worker(path)','new SharedWorker("a")'])
    expect(()=>checkSource("design-system","markdown/code-highlighter.ts",source)).toThrow();
  const source='new Worker(new URL("./code-highlighter.worker.ts", import.meta.url), {type:"module"})';
  checkSource("design-system","markdown/code-highlighter.ts",source);
  expect(()=>checkSource("assistant-web","page.ts",source)).toThrow();
});
