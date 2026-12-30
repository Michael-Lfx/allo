// Start the pinned Rome web server and isolated Flowy Vite dev server on loopback.
// node login.mjs <rome-port> <flowy-port> <candidate-sha> <evidence-root> <attempt> [V01|V02|V03|V04|V09|chat-matrix|history|history-matrix]
import {createRequire} from "node:module";
import {mkdirSync, readFileSync} from "node:fs";
import {join} from "node:path";
import {isolatedPort, romeHistory, selections} from "./history-fixture.mjs";
import {save} from "./compare.mjs";
const {chromium} = createRequire(import.meta.url)(process.env.B1_PLAYWRIGHT);
const [romePort, flowyPort, sha, root, attempt] = process.argv.slice(2);
if (!/^[a-f0-9]{40}$/.test(sha) || !/^\d+$/.test(attempt)) throw Error("Expected full SHA and numeric attempt");
const defaults = {viewport:{width:1280,height:800}, deviceScaleFactor:1, locale:"zh-CN",
  colorScheme:"light", timezoneId:"Asia/Shanghai", serviceWorkers:"block"};
const clock = "2026-12-30T02:00:00Z";
// Repaint the complete frame on both sides. Partial damage during submit
// otherwise changes antialiasing at the composited form's rounded edges.
const chromiumArgs = ["--disable-partial-raster","--disable-partial-swap","--disable-gpu"];
const view = process.argv[7] ?? "V01";
const states = {V01:"signed-out",V02:"shell",V03:"empty-chat",V04:"draft",V09:"settings"};
const history = view === "history" || view === "history-matrix";
const matrix = view === "chat-matrix" || view === "history-matrix";
if (history) Object.assign(states,{history:"history",attached:"attachments",failure:"transport-failure"});
if (!matrix && !Object.hasOwn(states,view)) throw Error("Unknown view");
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
  "/api/chat/sessions/demo/messages": history ? {messages:romeHistory,hasMore:false,nextCursor:null} : {messages:[],hasMore:false},
  "/api/health": {status:"ok"},
};

async function capture(browser, port, isRome, config, themeName) {
  const origin = "http://127.0.0.1:" + Number(port);
  const page = await browser.newPage(config);
  await page.addInitScript(({key,value}) => localStorage.setItem(key,value),
    {key: isRome ? "rome-theme-name" : "flowy-theme-name", value: themeName});
  const errors = [];
  const trace = [];
  if (history && !isRome) await page.exposeFunction("visualPort",isolatedPort(trace));
  if (history) page.setDefaultTimeout(20000);
  const blocked = new Set();
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => {
    const url = new URL(route.request().url());
    if (isRome && url.origin === "https://fonts.googleapis.com" && url.pathname === "/css2")
      return route.fulfill({contentType:"text/css",body:fontCss});
    if (url.origin !== origin) return route.abort();
    if (history && isRome && url.pathname === "/api/chat/sessions/demo/turns" && route.request().method() === "POST") {
      trace.push(url.pathname);
      return route.abort();
    }
    if (isRome && Object.hasOwn(responses,url.pathname)) return route.fulfill({json:responses[url.pathname]});
    if (url.pathname.startsWith("/api/")) { blocked.add(url.pathname); return route.abort(); }
    return route.continue();
  });
  await page.routeWebSocket("**/*", socket => socket.close());
  await page.clock.setFixedTime(new Date(clock));
  await page.goto(origin + (isRome ? (signedIn ? "/" : "/login") : history ? "/tests/visual/history.html" : "/tests/preview.html"));
  if (!signedIn) await page.locator(isRome ? "input[type=password]" : "#email").first().waitFor();
  if (signedIn) {
    if (!isRome) {
      await page.fill("#email","local@example.test");
      await page.click("button[type=submit]");
      await page.fill("#otp","000000");
      await page.click("button[type=submit]");
    }
    if (!history && !matrix && view !== "V03" && view !== "V04") {
      const ready = isRome ? page.getByText("主对话",{exact:true}) : page.locator("[data-profile-trigger]");
      await ready.first().waitFor({timeout:12000});
    }
    if (history) {
      await page.getByText("保留原始文件",{exact:true}).first().waitFor();
      await page.locator("pre").filter({hasText:"const n = 3;"}).first().waitFor();
      // Rome paints a plain <pre> before the lazy Shiki worker returns.
      // Wait for the fixture's actual token, without styling the candidate.
      if (isRome) await page.locator('pre.language-js code span[style*="--shiki-dark:"]')
        .filter({hasText:/^const$/}).waitFor();
    } else if (matrix || view === "V03" || view === "V04") {
      await page.getByRole("heading", {name:config.locale === "en" ? "What should we get done?" : "今天要做点什么?",exact:true}).waitFor({timeout:12000});
      const field = page.locator("textarea:visible");
      await field.waitFor({timeout:12000});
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
    dark:document.documentElement.classList.contains("dark"),
    lang:document.documentElement.lang,
    theme:document.documentElement.dataset.theme,
    fonts:[...document.fonts].filter(font => font.status === "loaded").map(font => font.family),
    fields:[...document.querySelectorAll("input, label, h1, button, textarea, [data-chat-composer-box], [data-chat-bubble], pre")].map(node => {
      const {fontFamily,fontSize,lineHeight,padding,borderRadius,color} = getComputedStyle(node);
      return {tag:node.tagName,id:node.id,rect:node.getBoundingClientRect().toJSON(),
        fontFamily,fontSize,lineHeight,padding,borderRadius,color};
    }),
  }));
  const result = {};
  for (const state of history ? ["history","attached","failure"] : matrix ? ["V03","V04"] : [view]) {
    if (state === "attached") {
      const field = page.locator("textarea:visible");
      await field.fill(draft);
      if (isRome) {
        await page.locator('input[type="file"][multiple]').first().setInputFiles(selections.map(({name},i) =>
          ({name,mimeType:"text/markdown",buffer:Buffer.from("offline "+i)})));
      } else await page.locator("[data-attach]").click();
      await page.getByText(selections[0].name,{exact:true}).nth(1).waitFor();
      await field.evaluate(node => node.blur());
    }
    if (state === "failure") {
      const field = page.locator("textarea:visible");
      await field.press("Enter");
      const status = isRome ? page.getByText(/发送消息失败|Failed to send message/) :
        page.getByRole("button",{name:/查询原请求|Check original request/});
      await status.waitFor();
      await field.evaluate(node => node.blur());
    }
    if (state === "V03" || state === "V04") {
      const field = page.locator("textarea:visible");
      const text = state === "V04" ? draft : "";
      if (text) await field.fill(text);
      if (await field.inputValue() !== text) throw Error("Unexpected draft");
      await field.evaluate(node => node.blur());
    }
    await page.waitForTimeout(1200);
    await page.evaluate(() => document.fonts.ready);
    if (history) {
      if (!isRome && state !== "history") {
        const statuses = page.locator(".pending-files [aria-live]");
        if (await statuses.count() !== selections.length || await statuses.evaluateAll(nodes =>
          nodes.some(node => [node, ...node.querySelectorAll("span")].some(el =>
            el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight))))
          throw Error("Clipped attachment status");
      }
      if (!isRome && state === "failure") {
        const banner = page.locator('[data-submission-status="unknown"]');
        if (Math.round((await banner.boundingBox()).height) !== 38)
          throw Error("Unexpected wrapped status in the interrupted send fixture");
      }
      const submit = isRome ? "/api/chat/sessions/demo/turns" : "pa_input_submit";
      if (trace.filter(call => call === submit).length !== (state === "failure" ? 1 : 0))
        throw Error("Unexpected submission count");
      if (await page.locator("textarea:visible").inputValue() !== (state === "history" ? "" : draft))
        throw Error("Unexpected draft for "+state);
      if (state !== "history" && await page.getByText(selections[0].name,{exact:true}).count() !== selections.length)
        throw Error("Unexpected attachment count");
    }
    const meta = await snapshot();
    if (!meta.fonts.includes("Funnel Sans") || meta.lang !== config.locale ||
        meta.theme !== themeName || meta.dark !== (config.colorScheme === "dark")) {
      throw Error("Render conditions differ " + JSON.stringify([origin,meta.lang,meta.theme,meta.dark,meta.fonts]));
    }
    const png = await page.screenshot();
    if (JSON.stringify(meta) !== JSON.stringify(await snapshot())) throw Error("Layout changed");
    if (errors.length) throw Error(errors.join("\n"));
    result[state] = {png,meta:{trace:[...trace],url:page.url(),blocked:[...blocked],...meta}};
  }
  await page.close();
  return result;
}

const draft = "保留原始文件";
function record(browser,config,theme,view,rome,flowy) {
  const state = states[view];
  const env = [theme,config.colorScheme,config.locale,config.viewport.width+"x800",1].join("-");
  const group = history ? (view === "history" ? "V03" : "V04") : view;
  const parent = join(root,sha,group,state,env);
  mkdirSync(parent, {recursive:true});
  const stats = save(join(parent,attempt), rome.png, flowy.png, {
    config,clock,draft:group === "V04" ? draft : null,version:browser.version(),responses,fixture:history ? {bridge:"A1 H1 M1 U1 F1 F2",selections} : signedIn ? "PA isolated preview A1" : "PA isolated preview L3",fontSource:"Shared local WOFF2 service fixture",
    action:history ? ({
      history:"Read the same main chat history from both local services",
      attached:"Type draft and select both same-name Markdown documents",
      failure:"Press Enter with both attachments and abort the send at the transport boundary",
    })[view] : view === "V04" ? "Type the recorded draft in main composer and blur" : view === "V09" ? "Rome /settings; PA Ctrl+, after isolated login" : signedIn ? state : "Navigate directly to signed-out page without interacting",
    chromiumArgs,
    rome:{sha:"7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b",...rome.meta},
    flowy:{sha,...flowy.meta}, attribution:"pending",
  });
  console.log(view,env,stats.different,"/",stats.total);
  if (stats.different && !process.exitCode) process.exitCode = 1;
}

// To retry just one matrix cell with a new attempt number, specify e.g.
// B1_VISUAL_CELL=ember-light-zh-CN-1280x800-1. Never silently skip a typo.
const cell = process.env.B1_VISUAL_CELL;
if (cell && (!matrix || !/^(ember|slate)-(light|dark)-(en|zh-CN)-(360|767|768|1280)x800-1$/.test(cell)))
  throw Error("Invalid matrix cell");
const browser = await chromium.launch({headless:true, args:chromiumArgs, executablePath:process.env.B1_HEADLESS});
try {
  for (const theme of matrix ? ["ember","slate"] : ["ember"])
  for (const colorScheme of matrix ? ["light","dark"] : ["light"])
  for (const locale of matrix ? ["en","zh-CN"] : ["zh-CN"])
  for (const width of matrix ? [360,767,768,1280] : [1280]) {
    if (cell && cell !== [theme,colorScheme,locale,width+"x800",1].join("-")) continue;
    const config = {...defaults,locale,colorScheme,viewport:{width,height:800}};
    try {
      const [rome,flowy] = await Promise.all([
        capture(browser,romePort,true,config,theme), capture(browser,flowyPort,false,config,theme),
      ]);
      for (const key of Object.keys(rome)) record(browser,config,theme,key,rome[key],flowy[key]);
    } catch (error) {
      console.error(theme,colorScheme,locale,width,error.message);
      process.exitCode = 2;
      if (!matrix) break;
    } finally {
      await Promise.all(browser.contexts().map(context => context.close()));
    }
  }
} finally {
  await browser.close();
}
