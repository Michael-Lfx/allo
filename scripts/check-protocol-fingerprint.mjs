#!/usr/bin/env node
/**
 * 协议指纹守护脚本 —— 对应 `web/AGENTS.md` 第 5 节。
 *
 * 指纹（`nomifun-app-server` 中的 `PROTOCOL_VERSION`、
 * `protocol.ts` 中的 `APP_SERVER_PROTOCOL_VERSION`）在握手阶段做**严格相等**
 * 比较，因此某个落地点停留在旧值上并非无关紧要的偏差：那份 fixture、mock 或
 * SDK 构建将根本无法连接。第 5 节第 1 步要求在每次变更后全仓库 grep 旧值，
 * 而这正是那种一旦负责改动的人离手就会腐烂的步骤。
 *
 * 本脚本围绕两条原则构建：
 *
 * 1. **锚定在标识符上，而非日期上。** 直接扫描 `"20xx-xx-xx"` 会与本仓库中
 *    无关的取值冲突：MCP 协议版本（`2025-11-25`）、`published_at` 的 fixture
 *    （`store-sort.test.ts`），以及 `spawn-compat.test.ts` 中刻意不兼容的
 *    `2000-01-01`。匹配 `PROTOCOL_VERSION` / `protocol_version` 才能让结论
 *    无歧义。
 * 2. **落地点停止匹配即失败，而非放行。** 若某个模式失效（文件被移动、行被
 *    重写），守护脚本会静默地什么都不检查并报告成功——这正是比没有守护更糟的
 *    唯一情形。每个模式都必须命中，否则本脚本以非零状态退出。
 *
 * 文档站点位于独立仓库，通常不随本仓库一起检出；它缺失时其落地点会被跳过并
 * 打印提示，而不使构建失败。显式设置 `AGENT_STORE_SITE_DIR` 即可对其做检查。
 *
 *   bun run check:fingerprint
 */
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SITE = process.env.AGENT_STORE_SITE_DIR ?? path.resolve(ROOT, "..", "agent-store-site");

/**
 * 指纹当前的形态：`fp-<n>`，一个单纯的计数器。
 *
 * 它曾经是日期戳（`2026-09-21`），而这也正是它被替换的原因——`2026-…` 这类取值
 * 容易被误读为发布日期，且这些戳记并非改动当天（连续改动每次推进一天，于是比
 * 日历超前）。计数器保留了日期唯一有用的性质——全序——却不会再被误读。
 */
const FP_SHAPE = String.raw`fp-\d+`;
const FP_VALUE = `(${FP_SHAPE})`;

/**
 * 2026-12-08：指纹的**权威随 TS 包迁到 `agent-store-sdk`**。
 *
 * 理由是指纹描述的对象变了：它约束的是「SDK 与宿主能否握手」，而 SDK 现在
 * 有自己的发布节奏与发版窗口，宿主（本仓）用哪个指纹要跟着 SDK 走。
 * 所以权威值在 `<agent-store-sdk>/packages/protocol/src/protocol.ts`，
 * 本仓的 `lib.rs` 变成**镜像**：必须与它相等，但不再定义它。
 *
 * 对方仓缺失时退回到读本仓 `lib.rs`：这样单独检出本仓仍能做内部自洽检查，
 * 且清楚打印「跨仓那一半没查」。
 */
const SDK_REPO = process.env.AGENT_STORE_SDK_DIR ?? path.resolve(ROOT, "..", "agent-store-sdk");

const SDK_AUTHORITY = {
  file: "packages/protocol/src/protocol.ts",
  patterns: [new RegExp(String.raw`APP_SERVER_PROTOCOL_VERSION\s*=\s*"${FP_VALUE}"`, "g")],
};

/** 本仓镜像：宿主自己声明的值，必须等于 SDK 的权威值。 */
const HOST_MIRROR = {
  file: "crates/backend/nomifun-app-server/src/lib.rs",
  patterns: [new RegExp(String.raw`pub const PROTOCOL_VERSION:\s*&str\s*=\s*"${FP_VALUE}"`, "g")],
};

/**
 * 指纹被*断言*（而非仅在文中提及）的每一处。
 * 新增一个落地点意味着在此处新增一项 —— 这就是约定。
 *
 * 2026-12-08：TS 包迁出本仓（`agent-store-sdk`）。`protocol.ts` /
 * `http-transport.ts` / `runtime-node` 的落地点随之搬走，由那个仓自己的
 * `check-protocol-fingerprint.mjs` 守护 —— 它会反向读取本文件里的权威值。
 * **这里不再重复列出它们**：跨仓盯同一个字符串会在某一边漏掉时给出"绿"的假象。
 *
 * `web/scripts/mock-server.ts` / `smoke.ts` 仍在本仓，但它们 import 的是
 * `@flowy-agent-store/*`（npm 版本），常量已不在本仓源码里，故也不再是落地点。
 */
const MIRRORS = [
  {
    // Missed for two shapes (it sat on `2026-09-14` while the fingerprint had
    // already become `fp-1`), because nothing pointed the guard at it. Added
    // when `fp-2` landed, per the convention above.
    file: "scripts/probe-agent-store-runtime.mjs",
    patterns: [new RegExp(String.raw`const PROTOCOL_VERSION\s*=\s*process\.argv\[3\]\s*\|\|\s*"${FP_VALUE}"`, "g")],
  },
];

/** 文档站点仓库中的落地点（独立的检出目录，存在时才检查）。 */
const SITE_MIRRORS = ["content/docs/zh-CN/typescript-sdk.md", "content/docs/en-US/typescript-sdk.md"].map(
  (file) => ({
    file,
    site: true,
    // 表格行的形态为：`APP_SERVER_PROTOCOL_VERSION` | … `"2026-09-21"` …
    // 这里用构造函数（而非正则字面量）创建，以保证 `FP_SHAPE` 是形态的唯一
    // 定义：在字面量内部 `${…}` 不会被插值，而是被原样匹配。
    patterns: [new RegExp('`APP_SERVER_PROTOCOL_VERSION`[^\\n]*?`"(' + FP_SHAPE + ')"`', "g")],
  }),
);

/** 每个被模式命中取值，附带从 1 开始的行号。 */
function findValues(text, pattern) {
  const found = [];
  for (const match of text.matchAll(pattern)) {
    const line = text.slice(0, match.index).split("\n").length;
    found.push({ value: match[1], line });
  }
  return found;
}

function read(root, entry) {
  const absolute = path.join(root, entry.file);
  return existsSync(absolute) ? readFileSync(absolute, "utf-8") : null;
}

const problems = [];
const checked = [];

function checkGroup(root, entries) {
  let examined = 0;
  for (const entry of entries) {
    const text = read(root, entry);
    if (text === null) {
      if (!entry.site) problems.push(`missing file: ${entry.file}`);
      continue;
    }
    examined += 1;
    entry.patterns.forEach((pattern, index) => {
      const found = findValues(text, pattern);
      if (found.length === 0) {
        // 模式已失效：否则守护脚本会在什么都不检查的情况下放行。
        problems.push(
          `${entry.file}: pattern #${index + 1} matched nothing — the guard is stale ` +
            `(file moved or rewritten?); fix the pattern, do not delete the check`,
        );
        return;
      }
      for (const { value, line } of found) {
        checked.push({ file: entry.file, line, value });
      }
    });
  }
  return examined;
}

const sdkPresent = existsSync(SDK_REPO);

/** Exactly one declaration in one file — anything else means the guard is stale. */
function authorityValue(root, entry, label) {
  const text = read(root, entry);
  if (text === null) {
    console.error(`✗ authority file missing: ${label}/${entry.file}`);
    process.exit(1);
  }
  const found = findValues(text, entry.patterns[0]);
  if (found.length !== 1) {
    console.error(
      `✗ expected exactly one PROTOCOL_VERSION in ${label}/${entry.file}, found ${found.length}`,
    );
    process.exit(1);
  }
  return found[0].value;
}

// The SDK defines the fingerprint; this repo only has to agree with it.
const expected = sdkPresent
  ? authorityValue(SDK_REPO, SDK_AUTHORITY, "agent-store-sdk")
  : authorityValue(ROOT, HOST_MIRROR, "this repo");

const inRepo = checkGroup(ROOT, [...MIRRORS, HOST_MIRROR]);
const sitePresent = existsSync(SITE);
const inSite = sitePresent ? checkGroup(SITE, SITE_MIRRORS) : 0;

for (const { file, line, value } of checked) {
  if (value !== expected) {
    problems.push(`${file}:${line} says "${value}" but the fingerprint is "${expected}"`);
  }
}

if (problems.length > 0) {
  console.error(`✗ protocol fingerprint mismatch (expected "${expected}"):`);
  for (const problem of problems) console.error(`  - ${problem}`);
  console.error(
    "\nEvery landing point must carry the same value (web/AGENTS.md §5). " +
      "If this was a deliberate bump, update the landing point — not this guard.",
  );
  process.exit(1);
}

console.log(
  `✓ protocol fingerprint "${expected}" is consistent across ${checked.length} landing point(s) ` +
    `in ${inRepo} file(s) here` +
    (sdkPresent ? ", and matches agent-store-sdk." : ".") +
    (sitePresent ? ` The docs site's ${inSite} file(s) agree.` : ""),
);
if (!sdkPresent) {
  console.log(
    `  · agent-store-sdk not found at ${SDK_REPO}; the authority was read from this repo's ` +
      `lib.rs instead, so the cross-repo half was NOT checked ` +
      `(set AGENT_STORE_SDK_DIR to check it).`,
  );
}
if (!sitePresent) {
  console.log(
    `  · docs site not found at ${SITE}; its landing points were NOT checked ` +
      `(set AGENT_STORE_SITE_DIR to check them).`,
  );
}

