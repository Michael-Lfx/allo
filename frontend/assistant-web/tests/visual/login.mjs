// Start the pinned Rome web server and isolated Flowy Vite dev server on loopback.
// node login.mjs <rome-port> <flowy-port> <candidate-sha> <evidence-root> <attempt>
import {createRequire} from "node:module";
import {mkdirSync} from "node:fs";
import {join} from "node:path";
import {save} from "./compare.mjs";
const {chromium} = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const [romePort, flowyPort, sha, root, attempt] = process.argv.slice(2);
if (!/^[a-f0-9]{40}$/.test(sha) || !/^\d+$/.test(attempt)) throw Error("Expected full SHA and numeric attempt");
const config = {viewport:{width:1280,height:800}, deviceScaleFactor:1, locale:"zh-CN",
  colorScheme:"light", timezoneId:"Asia/Shanghai", serviceWorkers:"block"};
const clock = "2026-12-30T02:00:00Z";
const responses = {
  "/api/bootstrap": {phase:"needs-signin",method:"local"},
  "/api/settings": {},
  "/api/health": {status:"ok"},
};

async function capture(browser, port, isRome) {
  const origin = "http://127.0.0.1:" + Number(port);
  const page = await browser.newPage(config);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) return route.abort();
    if (isRome && Object.hasOwn(responses,url.pathname)) return route.fulfill({json:responses[url.pathname]});
    if (url.pathname.startsWith("/api/")) return route.abort();
    return route.continue();
  });
  await page.routeWebSocket("**/*", socket => socket.close());
  await page.clock.setFixedTime(new Date(clock));
  await page.goto(origin + (isRome ? "/login" : "/tests/preview.html"));
  await page.locator(isRome ? "input[type=password]" : "#email").first().waitFor();
  await page.evaluate(() => document.fonts.ready);
  const snapshot = () => page.evaluate(() => ({
    lang:document.documentElement.lang,
    theme:document.documentElement.dataset.theme,
    fonts:[...document.fonts].filter(font => font.status === "loaded").map(font => font.family),
    fields:[...document.querySelectorAll("input, label, h1, button")].map(node => {
      const {fontFamily,fontSize,lineHeight,padding,borderRadius,color} = getComputedStyle(node);
      return {tag:node.tagName,id:node.id,rect:node.getBoundingClientRect().toJSON(),
        fontFamily,fontSize,lineHeight,padding,borderRadius,color};
    }),
  }));
  await page.waitForTimeout(1200);
  const meta = await snapshot();
  const png = await page.screenshot();
  if (JSON.stringify(meta) !== JSON.stringify(await snapshot())) throw Error("Layout changed");
  if (errors.length) throw Error(errors.join("\n"));
  const url = page.url();
  await page.close();
  return {png, meta:{url,...meta}};
}

const browser = await chromium.launch({headless:true, executablePath:process.env.B1_HEADLESS});
try {
  const rome = await capture(browser, romePort, true);
  const flowy = await capture(browser, flowyPort, false);
  const parent = join(root,sha,"V01","signed-out","ember-light-zh-CN-1280x800-1");
  mkdirSync(parent, {recursive:true});
  const stats = save(join(parent,attempt), rome.png, flowy.png, {
    config,clock,version:browser.version(),responses,fixture:"PA isolated preview L3",
    action:"Navigate directly to signed-out page without interacting",
    rome:{sha:"7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b",...rome.meta},
    flowy:{sha,...flowy.meta}, attribution:"pending",
  });
  for (const {meta} of [rome, flowy]) console.log(meta.url, meta.fields.find(f=>f.tag==="INPUT").rect);
  console.log(stats.different, "/", stats.total, "different pixels");
  if (stats.different) process.exitCode = 1;
} finally {
  await browser.close();
}
