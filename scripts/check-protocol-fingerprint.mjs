#!/usr/bin/env node
/**
 * 协议指纹守护脚本。
 *
 * 指纹（`nomifun-app-server` 中的 `PROTOCOL_VERSION`）在握手阶段做**严格相等**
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
 * 2026-12-09：本仓**只守自己**。TS SDK 与文档站点是各自独立的仓库，不再被
 * 检出、不再被读取——跨仓比对会在兄弟仓缺席时给出"绿"的假象，而且把三个仓
 * 的提交节奏绑在一起。SDK 侧的落地点由 `agent-store-sdk` 自己的守护脚本负责。
 *
 *   bun run check:fingerprint
 */
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/**
 * 指纹当前的形态：`fp-<n>`，一个单纯的计数器。
 *
 * 它曾经是日期戳（`2026-09-21`），而这也正是它被替换的原因——`2026-…` 这类取值
 * 容易被误读为发布日期，且这些戳记并非改动当天（连续改动每次推进一天，于是比
 * 日历超前）。计数器保留了日期唯一有用的性质——全序——却不会再被误读。
 */
const FP_SHAPE = String.raw`fp-\d+`;
const FP_VALUE = `(${FP_SHAPE})`;

/** 本仓所有取值都以此处为准。 */
const AUTHORITY = {
  file: "crates/backend/nomifun-app-server/src/lib.rs",
  patterns: [new RegExp(String.raw`pub const PROTOCOL_VERSION:\s*&str\s*=\s*"${FP_VALUE}"`, "g")],
};

/**
 * 指纹被*断言*（而非仅在文中提及）的每一处。
 * 新增一个落地点意味着在此处新增一项 —— 这就是约定。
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

/** 每个被模式命中取值，附带从 1 开始的行号。 */
function findValues(text, pattern) {
  const found = [];
  for (const match of text.matchAll(pattern)) {
    const line = text.slice(0, match.index).split("\n").length;
    found.push({ value: match[1], line });
  }
  return found;
}

function read(entry) {
  const absolute = path.join(ROOT, entry.file);
  return existsSync(absolute) ? readFileSync(absolute, "utf-8") : null;
}

const problems = [];
const checked = [];

function checkGroup(entries) {
  let examined = 0;
  for (const entry of entries) {
    const text = read(entry);
    if (text === null) {
      problems.push(`missing file: ${entry.file}`);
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

/** 恰好一条声明才算可靠——多于或少于都说明守护脚本已经陈旧。 */
function authorityValue(entry) {
  const text = read(entry);
  if (text === null) {
    console.error(`✗ authority file missing: ${entry.file}`);
    process.exit(1);
  }
  const found = findValues(text, entry.patterns[0]);
  if (found.length !== 1) {
    console.error(`✗ expected exactly one PROTOCOL_VERSION in ${entry.file}, found ${found.length}`);
    process.exit(1);
  }
  return found[0].value;
}

const expected = authorityValue(AUTHORITY);
const inRepo = checkGroup([...MIRRORS, AUTHORITY]);

for (const { file, line, value } of checked) {
  if (value !== expected) {
    problems.push(`${file}:${line} says "${value}" but the fingerprint is "${expected}"`);
  }
}

if (problems.length > 0) {
  console.error(`✗ protocol fingerprint mismatch (expected "${expected}"):`);
  for (const problem of problems) console.error(`  - ${problem}`);
  console.error(
    "\nEvery landing point must carry the same value (docs/agent-store §protocol-fingerprint). " +
      "If this was a deliberate bump, update the landing point — not this guard.",
  );
  process.exit(1);
}

console.log(
  `✓ protocol fingerprint "${expected}" is consistent across ${checked.length} landing point(s) ` +
    `in ${inRepo} file(s).`,
);
