// Start the pinned Rome web server and isolated Flowy Vite dev server on loopback.
// node login.mjs <rome-port> <flowy-port> <candidate-sha> <evidence-root> <attempt> [V01|V02|V03|V04|V09]
import {createRequire} from "node:module";
import {mkdirSync, readFileSync} from "node:fs";
import {join} from "node:path";
import {save} from "./compare.mjs";
const {chromium} = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const [romePort, flowyPort, sha, root, attempt] = process.argv.slice(2);
if (!/^[a-f0-9]{40}$/.test(sha) || !/^\d+$/.test(attempt)) throw Error("Expected full SHA and numeric attempt");
const config = {viewport:{width:1280,height:800}, deviceScaleFactor:1, locale:"zh-CN",
  colorScheme:"light", timezoneId:"Asia/Shanghai", serviceWorkers:"block"};
const clock = "2026-12-30T02:00:00Z";
const view = process.argv[7] ?? "V01";
const state = {V01:"signed-out",V02:"shell",V03:"empty-chat",V04:"draft",V09:"settings"}[view];
if (!["V01","V02","V03","V04","V09"].includes(view)) throw Error("Unknown view");
const signedIn = view !== "V01";
// Replace only the blocked Google Fonts service response, using the same
// vendored WOFF2 files as the isolated candidate. Never edit upstream DOM.
const design = "frontend/design-system/src";
const fontCss = readFileSync(join(design,"styles.css"),"utf8").split(/\r?\n/)
  .filter(line => line.startsWith("@font-face"))
  .map(line => line.replace(/url\("(.+?\.woff2)"\)/, (_, path) =>
    "url(data:font/woff2;base64," + readFileSync(join(design,path)).toString("base64") + ")"))
  .join("\n");
const responses = {
  "/api/bootstrap": signedIn ? {phase:"ready"} : {phase:"needs-signin",method:"local"},
  "/api/settings": {},
  "/api/auth/me": {kind:"guardian",userId:"local",displayName:"示例用户",avatarUrl:null,email:"local@example.test"},
  "/api/chat/sessions": [],
  "/api/apps": [],
  "/api/concierge/session": {id:"demo",unread:0},
  "/api/concierge/chats": {chats:[]},
  "/api/chat/sessions/demo/messages": {messages:[],hasMore:false},
  "/api/health": {status:"ok"},
};

async function capture(browser, port, isRome) {
  const origin = "http://127.0.0.1:" + Number(port);
  const page = await browser.newPage(config);
  const errors = [];
  const blocked = new Set();
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => {
    const url = new URL(route.request().url());
    if (isRome && url.origin === "https://fonts.googleapis.com" && url.pathname === "/css2")
      return route.fulfill({contentType:"text/css",body:fontCss});
    if (url.origin !== origin) return route.abort();
    if (isRome && Object.hasOwn(responses,url.pathname)) return route.fulfill({json:responses[url.pathname]});
    if (url.pathname.startsWith("/api/")) { blocked.add(url.pathname); return route.abort(); }
    return route.continue();
  });
  await page.routeWebSocket("**/*", socket => socket.close());
  await page.clock.setFixedTime(new Date(clock));
  await page.goto(origin + (isRome ? (signedIn ? "/" : "/login") : "/tests/preview.html"));
  if (!signedIn) await page.locator(isRome ? "input[type=password]" : "#email").first().waitFor();
  if (signedIn) {
    if (!isRome) {
      await page.fill("#email","local@example.test");
      await page.click("button[type=submit]");
      await page.fill("#otp","000000");
      await page.click("button[type=submit]");
    }
    const ready = isRome ? page.getByText("主对话",{exact:true}) : page.locator("[data-profile-trigger]");
    await ready.first().waitFor({timeout:12000});
    if (view === "V03" || view === "V04") {
      await page.getByRole("heading", {name:"今天要做点什么?",exact:true}).waitFor({timeout:12000});
      const field = page.locator("textarea:visible");
      await field.waitFor({timeout:12000});
      if (view === "V04") {
        await field.fill("保留原始文件");
        if (await field.inputValue() !== "保留原始文件") throw Error("Draft missing");
      }
      await field.evaluate(node => node.blur());
    }
    if (view === "V09") {
      if (isRome) await page.goto(origin + "/settings");
      else await page.keyboard.press("Control+,");
      // The settings dialog appears before its general panel loads.
      const theme = isRome ? page.locator('[role="dialog"]').getByText("Ember",{exact:true})
        : page.locator('[role="combobox"][id$="-theme"]');
      await theme.first().waitFor({timeout:12000});
    }
  }
  await page.evaluate(() => document.fonts.ready);
  const snapshot = () => page.evaluate(() => ({
    lang:document.documentElement.lang,
    theme:document.documentElement.dataset.theme,
    fonts:[...document.fonts].filter(font => font.status === "loaded").map(font => font.family),
    fields:[...document.querySelectorAll("input, label, h1, button, textarea, [data-chat-composer-box]")].map(node => {
      const {fontFamily,fontSize,lineHeight,padding,borderRadius,color} = getComputedStyle(node);
      return {tag:node.tagName,id:node.id,rect:node.getBoundingClientRect().toJSON(),
        fontFamily,fontSize,lineHeight,padding,borderRadius,color};
    }),
  }));
  await page.waitForTimeout(1200);
  const meta = await snapshot();
  if (!meta.fonts.includes("Funnel Sans")) throw Error("Funnel Sans not loaded: " + origin);
  const png = await page.screenshot();
  if (JSON.stringify(meta) !== JSON.stringify(await snapshot())) throw Error("Layout changed");
  if (errors.length) throw Error(errors.join("\n"));
  const url = page.url();
  await page.close();
  return {png, meta:{url,blocked:[...blocked],...meta}};
}

const browser = await chromium.launch({headless:true, executablePath:process.env.B1_HEADLESS});
try {
  const rome = await capture(browser, romePort, true);
  const flowy = await capture(browser, flowyPort, false);
  const parent = join(root,sha,view,state,"ember-light-zh-CN-1280x800-1");
  mkdirSync(parent, {recursive:true});
  const stats = save(join(parent,attempt), rome.png, flowy.png, {
    config,clock,version:browser.version(),responses,fixture:signedIn ? "PA isolated preview A1" : "PA isolated preview L3",fontSource:"Shared local WOFF2 service fixture",
    action:view === "V04" ? "Type 保留原始文件 in main composer and blur" : view === "V09" ? "Rome /settings; PA Ctrl+, after isolated login" : signedIn ? state : "Navigate directly to signed-out page without interacting",
    rome:{sha:"7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b",...rome.meta},
    flowy:{sha,...flowy.meta}, attribution:"pending",
  });
  for (const {meta} of [rome, flowy]) console.log(meta.url, meta.fonts);
  console.log(stats.different, "/", stats.total, "different pixels");
  if (stats.different) process.exitCode = 1;
} finally {
  await browser.close();
}
