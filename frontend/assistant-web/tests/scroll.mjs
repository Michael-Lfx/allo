import { build } from "vite";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const { chromium } = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT || "playwright-core");

const result = await build({
  configFile: false, worker: { format: "es" }, logLevel: "error", esbuild: { jsx: "automatic" },
  define: { "process.env.NODE_ENV": '"production"' },
  build: {
    write: false, minify: false,
    lib: { entry: "frontend/assistant-web/tests/scroll-fixture.mjs", formats: ["iife"], name: "ScrollFixture" },
    rollupOptions: { output: { inlineDynamicImports: true } },
  },
});
const browser = await chromium.launch({ executablePath: process.env.B1_HEADLESS });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  page.on("pageerror", error => console.error(error));
  await page.route("**/*", route => route.abort());
  await page.setContent(`<!doctype html><style>
    .message-list {height: 400px; overflow: auto} .message {height: 80px}
    </style><div id="root"></div>`);
  await page.addScriptTag({content: result[0].output[0].code});
  const log = page.getByRole("log");
  const distance = () => log.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop);
  const settle = () => page.evaluate(() => new Promise(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => resolve())))));
  await log.waitFor();
  await settle();
  assert.equal(await distance(), 0, "opens on newest message");
  await log.hover();
  await page.mouse.wheel(0, -400);
  await page.waitForFunction(() => document.querySelector(".message-list").scrollTop < 1100);
  await settle();
  const position = await log.evaluate(el => el.scrollTop);
  await page.evaluate(() => window.stream(25));
  await log.getByText("line 24", { exact: true }).waitFor();
  await settle();
  assert.equal(await log.evaluate(el => el.scrollTop), position, "stream preserves history position");
  await page.mouse.wheel(0, 5000);
  await page.waitForFunction(() => {
    const el = document.querySelector(".message-list");
    return el.scrollTop + el.clientHeight === el.scrollHeight;
  });
  await settle();
  await page.evaluate(() => window.stream(30));
  await log.getByText("line 29", { exact: true }).waitFor();
  await settle();
  assert.equal(await distance(), 0, "scrolling back to the end resumes following");
  await log.evaluate(el => el.style.height = "200px");
  await settle();
  assert.equal(await distance(), 0, "a shrinking viewport keeps the latest line visible");
  console.log("V03 scroll passed");
} finally {
  await browser.close();

}
