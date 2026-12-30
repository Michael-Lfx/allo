import { expect, test } from "bun:test";
import { readFileSync, readdirSync } from "node:fs";
import { checkSource } from "./boundaries";
import { checkTokens } from "./tokens";

test("W09 kit guards", () => {
  for (const source of ['className="bg-red-500"', 'style={{color:"#abcd"}}', 'className="text-[rgb(1,2,3)]"'])
    expect(() => checkTokens(source)).toThrow();
  checkTokens('className="bg-primary text-foreground"');
  checkTokens("// Issue #264");
});
test("W09 isolated UI imports", () => {
  for (const dep of ["@radix-ui/react-select","clsx","tailwind-merge","cmdk","sonner","input-otp"]) {
    const source = 'import "' + dep + '"';
    for (const layer of ["assistant-web","desktop-bridge"] as const)
      expect(() => checkSource(layer,"page.ts",source)).toThrow();
    checkSource("design-system","page.ts",source);
  }
});
test("W09 component styles use semantic tokens", () => {
  const dir = "frontend/design-system/src/";
  const files = readdirSync(dir, {recursive:true, encoding:"utf8"}).filter(f => f.endsWith(".tsx"));
  expect(files.map(f => f.replaceAll("\\","/"))).toContain("components/button.tsx");
  for (const file of files) {
    const text = readFileSync(dir + file,"utf8");
    // The pinned dialog reserves a translucent black ring. No PA additions.
    if (file.replaceAll("\\","/") === "components/dialog.tsx") {
      expect(text).toBe(readFileSync("frontend/rome/packages/ui/src/dialog.tsx","utf8"));
      checkTokens(text.replace("ring-black/5", ""));
    } else checkTokens(text);
  }
});

import { shouldSubmitOnEnter } from "../design-system/src/components/keyboard-submit";
import { cn } from "../design-system/src/components/cn";

test("IME and newline gestures never submit", () => {
  expect(shouldSubmitOnEnter({key:"Enter"})).toBe(true);
  for (const event of [{shiftKey:true},{isComposing:true},{nativeEvent:{keyCode:229}}])
    expect(shouldSubmitOnEnter({key:"Enter", ...event})).toBe(false);
});
test("typography and color classes coexist", () => {
  expect(cn("text-foreground", "text-ui")).toBe("text-foreground text-ui");
});
