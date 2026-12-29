import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Button } from "../../design-system/src/rome/index";

test("W09 render the public kit and load all optional controls offline", async () => {
  const html = renderToStaticMarkup(createElement(Button, { disabled: true }, "Flowy"));
  expect(html).toContain('data-slot="button"');
  expect(html).toContain("disabled");
  for (const file of readdirSync("frontend/design-system/src/rome")) {
    if (file.endsWith(".tsx")) expect(Object.keys(await import("../../design-system/src/rome/" + file)).length).toBeGreaterThan(0);
  }
});
import { readdirSync } from "node:fs";
