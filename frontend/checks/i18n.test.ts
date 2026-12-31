import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { verifyCopy } from "./i18n";
import { checkSource } from "./boundaries";

test("PV04 missing keys, renamed placeholders and upstream prompts", () => {
  for (const zh of [{}, {title:"你好 {{user}}"}, {title:"登录 Rome {{name}}"}, {title:"Google {{name}}"}])
    expect(() => verifyCopy({title:"Hi {{name}}"}, zh)).toThrow();
  verifyCopy({title:"Hi {{name}}"}, {title:"你好 {{name}}"});
});
test("PV04 i18next in the web application only", () => {
  for (const dep of ["i18next","react-i18next","i18next-browser-languagedetector"]) {
    const code = 'import "' + dep + '"';
    for (const layer of ["desktop-bridge","design-system"] as const)
      expect(() => checkSource(layer,"page.ts",code)).toThrow();
    checkSource("assistant-web","i18n.ts",code);
  }
});

for (const ns of ["common","settings","auth","usage","chat","files","routines","apps","activity","onboard"]) test("PV04 " + ns, () => {
  const load = (locale: string) => JSON.parse(readFileSync(
    "frontend/assistant-web/src/" + (ns === "usage" ? "usage-dashboard/" : "locales/") + locale + "/" + ns + ".json", "utf8"));
  verifyCopy(load("en"),load("zh-CN"));
});
