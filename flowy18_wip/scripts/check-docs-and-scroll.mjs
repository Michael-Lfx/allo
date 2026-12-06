#!/usr/bin/env bun
/**
 * Flowy 1.8 static doc, ScrollArea anti-regression, and a11y key contracts.
 * Companion to check-ui-contracts.mjs; safe to run with Bun or Node.
 */
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import {
  codeOnly,
  collectCrateProductionSources,
  resolveTestOnlyPaths,
  stripTestCode,
} from "./lib/rust-scan.mjs";

export { stripTestCode };

const defaultRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");

// Shrink-only allowlist of legacy raw scroll viewports outside flowy-ui/src/components/scroll.rs.
// flowy-library/src/markdown/ has migrated to ScrollArea (0); only legacy
// popover_with_placement in flowy-ui/src/components/overlays/popover.rs remains (1).
const rawScrollAllowlist = new Map([
  ["flowy-ui/src/components/overlays/popover.rs", 1],
]);

// Shrink-only baseline of historical docs/plans links predating this check.
// All live docs (AGENTS.md, DESIGN.md, docs/architecture/**, new plans) require 0.
const legacyDocLinkAllowlist = new Map([
  ["docs/plans/conversation-artifact-library.zh.md", 3],
]);

// Core living architecture/design/convention docs whose inline backtick `crates/.../*.rs`
// references must resolve to real files (catches stale paths after module splits).
const livingDocBacktickPathDocs = new Set([
  "AGENTS.md",
  "DESIGN.md",
  "docs/conventions.md",
  "docs/gpui-pre-and-kit.md",
  "docs/architecture/README.md",
  "docs/architecture/router-work-and-tool-extension.md",
]);

const BACKTICK_RUST_PATH_RE =
  /`((?:flowy18_wip\/)?(?:crates\/)?flowy-[a-z0-9-]+\/(?:src|tests|examples)\/[A-Za-z0-9_./-]+\.rs)(?:#[^`]+|:[0-9:-]+|::[A-Za-z0-9_:]+)?`/g;

export function inspectScrollUsage(path, source) {
  if (path === "flowy-ui/src/components/scroll.rs") return [];
  const production = stripTestCode(source);
  const code = codeOnly(production);
  const issues = [];
  const add = (offset, message) =>
    issues.push(`${path}:${production.slice(0, offset).split("\n").length}: ${message}`);

  const rawMatches = [...code.matchAll(/\.(overflow_y_scroll|overflow_x_scroll|overflow_scroll)\s*\(/g)];
  const allowed = rawScrollAllowlist.get(path) ?? 0;
  if (rawMatches.length > allowed) {
    const first = rawMatches[allowed] ?? rawMatches[0];
    add(
      first.index,
      `raw .${first[1]}() exceeds ScrollArea baseline (${rawMatches.length} > ${allowed}); use flowy_ui::{scroll_area, scroll_list_host}`,
    );
  }
  for (const match of code.matchAll(/\.scrollbar_width\s*\(/g)) {
    add(match.index, "do not set .scrollbar_width() outside flowy-ui/src/components/scroll.rs");
  }
  return issues;
}

export function inspectMarkdownContent(
  relPath,
  rawBytesOrText,
  baseDir,
  pathExists = existsSync,
  repoRoot = defaultRoot,
) {
  const rawBuffer = typeof rawBytesOrText === "string" ? Buffer.from(rawBytesOrText, "utf8") : rawBytesOrText;
  const issues = [];
  if (rawBuffer[0] === 0xef && rawBuffer[1] === 0xbb && rawBuffer[2] === 0xbf) {
    issues.push(`${relPath}:1: UTF-8 BOM is forbidden in markdown docs`);
  }
  if (rawBuffer.includes(0x0d)) {
    issues.push(`${relPath}: CRLF (\\r) line endings are forbidden in markdown docs`);
  }

  const text = rawBuffer.toString("utf8").replace(/^\uFEFF/, "");
  const lines = text.split(/\r?\n/);
  let openFence = null;
  const linkIssues = [];

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const fenceMatch = line.match(/^\s*(`{3,}|~{3,})(.*)$/);
    if (fenceMatch) {
      const marker = fenceMatch[1];
      if (!openFence) {
        openFence = { char: marker[0], len: marker.length, line: i + 1 };
      } else if (marker[0] === openFence.char && marker.length >= openFence.len && !fenceMatch[2].trim()) {
        openFence = null;
      }
      continue;
    }
    if (openFence) continue;

    const stripped = line.replace(/`[^`]*`/g, "");
    const brokenLinkResolved = new Set();
    for (const match of stripped.matchAll(/!?\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g)) {
      const target = match[1];
      if (/^(?:https?:|mailto:|#|<https?:)/.test(target)) continue;
      if (/^(?:file:|\/|[a-zA-Z]:[\\/])/.test(target)) {
        linkIssues.push(`${relPath}:${i + 1}: machine-local or root-absolute link is forbidden: ${target}`);
        continue;
      }
      const clean = target.split("#", 1)[0].split("?", 1)[0];
      if (!clean) continue;
      let decoded = clean;
      try { decoded = decodeURIComponent(clean); } catch { /* keep literal */ }
      const resolvedLink = resolve(baseDir, decoded);
      if (!pathExists(resolvedLink)) {
        brokenLinkResolved.add(resolvedLink);
        linkIssues.push(`${relPath}:${i + 1}: broken relative markdown link: ${target}`);
      }
    }

    if (livingDocBacktickPathDocs.has(relPath)) {
      for (const match of line.matchAll(BACKTICK_RUST_PATH_RE)) {
        const rawTarget = match[1];
        const strippedPrefix = rawTarget.startsWith("flowy18_wip/")
          ? rawTarget.slice("flowy18_wip/".length)
          : rawTarget;
        if (strippedPrefix.split("/").includes("..")) {
          issues.push(`${relPath}:${i + 1}: parent traversal '..' is forbidden in backtick Rust path: \`${rawTarget}\``);
          continue;
        }
        const normTarget = strippedPrefix.startsWith("crates/") ? strippedPrefix : `crates/${strippedPrefix}`;
        const resolvedTarget = resolve(repoRoot, normTarget);
        if (!pathExists(resolvedTarget) && !brokenLinkResolved.has(resolvedTarget)) {
          issues.push(`${relPath}:${i + 1}: broken backtick Rust path in living doc: \`${rawTarget}\``);
        }
      }
    }
  }

  if (openFence) {
    issues.push(`${relPath}:${openFence.line}: unclosed fenced code block`);
  }
  const allowedLinks = legacyDocLinkAllowlist.get(relPath) ?? 0;
  if (linkIssues.length > allowedLinks) {
    issues.push(...linkIssues.slice(allowedLinks));
  }
  return issues;
}

export function inspectLocaleNaming(relPath, messages) {
  const issues = [];
  if (messages === null || Array.isArray(messages) || typeof messages !== "object") {
    return [`${relPath}: locale dictionary must be an object`];
  }
  for (const key of Object.keys(messages)) {
    if (key.startsWith("a11y.") && !/^a11y\.[a-z0-9_]+$/.test(key)) {
      issues.push(`${relPath}: a11y key '${key}' must use lowercase snake_case after 'a11y.'`);
    }
  }
  return issues;
}

function collectFiles(directory, extension) {
  if (!existsSync(directory)) return [];
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    if (entry.name === "node_modules" || entry.name === "target" || entry.name === "build.noindex") return [];
    const full = join(directory, entry.name);
    return entry.isDirectory() ? collectFiles(full, extension) : entry.name.endsWith(extension) ? [full] : [];
  });
}

export function runChecks(root = defaultRoot) {
  const issues = [];
  const cratesRoot = join(root, "crates");
  for (const crate of ["flowy-ui", "flowy-library", "flowy-composer", "flowy-board", "flowy-app", "flowy-studio"]) {
    for (const { relPath, source } of collectCrateProductionSources(cratesRoot, crate)) {
      issues.push(...inspectScrollUsage(relPath, source));
    }
  }

  const mdFiles = [
    ...["AGENTS.md", "README.md", "DESIGN.md", "PRODUCT.md"]
      .map((name) => join(root, name))
      .filter((p) => existsSync(p)),
    ...collectFiles(join(root, "docs"), ".md"),
  ];
  for (const file of mdFiles) {
    const rel = relative(root, file).replaceAll("\\", "/");
    issues.push(...inspectMarkdownContent(rel, readFileSync(file), dirname(file), existsSync, root));
  }

  const localeDir = join(root, "crates", "flowy-i18n", "locales");
  if (existsSync(localeDir)) {
    for (const name of readdirSync(localeDir).filter((n) => n.endsWith(".json")).sort()) {
      const rel = `flowy-i18n/locales/${name}`;
      try {
        issues.push(...inspectLocaleNaming(rel, JSON.parse(readFileSync(join(localeDir, name), "utf8"))));
      } catch (err) {
        issues.push(`${rel}: invalid JSON (${err.message})`);
      }
    }
  }
  return issues;
}

export function selfTest() {
  let count = 0;
  const check = (fn) => { fn(); count++; };

  check(() => assert.deepEqual(inspectScrollUsage("flowy-ui/src/components/scroll.rs", "fn wrap() { div().overflow_y_scroll().scrollbar_width(px(10.0)); }"), []));
  check(() => assert.equal(inspectScrollUsage("flowy-app/src/app/shell/dock.rs", "fn list() { div().overflow_y_scroll(); }").length, 1));
  check(() => assert.equal(inspectScrollUsage("flowy-app/src/app/shell/dock.rs", "fn list() { div().scrollbar_width(px(6.0)); }").length, 1));
  check(() => assert.deepEqual(inspectScrollUsage("flowy-app/src/app/shell/dock.rs", "#[cfg(test)]\nmod tests {\n fn t() { div().overflow_y_scroll(); }\n}"), []));
  check(() => assert.deepEqual(inspectScrollUsage("flowy-ui/src/components/overlays/popover.rs", "fn a() { div().overflow_y_scroll(); }"), []));
  check(() => assert.equal(inspectScrollUsage("flowy-ui/src/components/overlays/popover.rs", "fn a() { div().overflow_y_scroll(); div().overflow_y_scroll(); }").length, 1));
  check(() => assert.equal(inspectScrollUsage("flowy-library/src/markdown/blocks.rs", "fn a() { div().overflow_x_scroll(); }").length, 1));

  // Verify out-of-line #[cfg(test)] mod files are skipped via shared rust-scan.mjs
  const testOnly = resolveTestOnlyPaths("demo", [
    { relPath: "demo/src/lib.rs", source: "mod prod;\n#[cfg(test)]\nmod scroll_tests;" },
    { relPath: "demo/src/prod.rs", source: "fn ok() {}" },
    { relPath: "demo/src/scroll_tests.rs", source: "fn t() { div().overflow_y_scroll(); }" },
  ]);
  check(() => assert.equal(testOnly.has("demo/src/scroll_tests.rs") && !testOnly.has("demo/src/prod.rs"), true));

  const memExists = (p) => p.endsWith("ok.md");
  check(() => assert.deepEqual(inspectMarkdownContent("docs/a.md", Buffer.from("# Title\n[link](./ok.md)\n", "utf8"), "/repo/docs", memExists), []));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from([0xef, 0xbb, 0xbf, 0x23]), "/repo/docs", memExists).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("line1\r\nline2\n", "utf8"), "/repo/docs", memExists).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("```rs\nfn a() {}\n", "utf8"), "/repo/docs", memExists).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("[bad](./missing.md)\n", "utf8"), "/repo/docs", memExists).length, 1));
  check(() => assert.equal(inspectMarkdownContent("docs/a.md", Buffer.from("[abs](D:/foo/bar.md)\n", "utf8"), "/repo/docs", memExists).length, 1));
  check(() => assert.deepEqual(inspectMarkdownContent("docs/a.md", Buffer.from("```\n[skip](./missing.md)\n```\n`[inline](./missing.md)`\n", "utf8"), "/repo/docs", memExists), []));

  const memRepoExists = (p) => p.replaceAll("\\", "/").endsWith("crates/flowy-ui/src/ok.rs");
  check(() => assert.deepEqual(
    inspectMarkdownContent(
      "DESIGN.md",
      Buffer.from("See `crates/flowy-ui/src/ok.rs`, `flowy-ui/src/ok.rs:42`, and `flowy-ui/src/ok.rs::widget`.\n```\n`crates/flowy-ui/src/missing.rs`\n```\n", "utf8"),
      "/repo",
      memRepoExists,
      "/repo",
    ),
    [],
  ));
  check(() => assert.equal(
    inspectMarkdownContent(
      "DESIGN.md",
      Buffer.from("Stale ref `crates/flowy-ui/src/deleted.rs`.\n", "utf8"),
      "/repo",
      memRepoExists,
      "/repo",
    ).length,
    1,
  ));
  check(() => assert.equal(
    inspectMarkdownContent(
      "DESIGN.md",
      Buffer.from("Numeric crate `crates/flowy-i18n/src/deleted.rs`.\n", "utf8"),
      "/repo",
      memRepoExists,
      "/repo",
    ).length,
    1,
  ));
  check(() => assert.equal(
    inspectMarkdownContent(
      "DESIGN.md",
      Buffer.from("Traversal `crates/flowy-ui/src/../../flowy-ui/src/ok.rs`.\n", "utf8"),
      "/repo",
      memRepoExists,
      "/repo",
    ).length,
    1,
  ));
  check(() => assert.equal(
    inspectMarkdownContent(
      "DESIGN.md",
      Buffer.from("Stale label [`crates/flowy-ui/src/deleted.rs`](crates/flowy-ui/src/ok.rs).\n", "utf8"),
      "/repo",
      memRepoExists,
      "/repo",
    ).length,
    1,
  ));
  check(() => assert.equal(
    inspectMarkdownContent(
      "DESIGN.md",
      Buffer.from("Broken link+label [`crates/flowy-ui/src/deleted.rs`](crates/flowy-ui/src/deleted.rs).\n", "utf8"),
      "/repo",
      memRepoExists,
      "/repo",
    ).length,
    1,
  ));
  for (const [docRel, docDir] of [
    ["AGENTS.md", "/repo"],
    ["docs/conventions.md", "/repo/docs"],
    ["docs/gpui-pre-and-kit.md", "/repo/docs"],
  ]) {
    check(() => assert.equal(
      inspectMarkdownContent(
        docRel,
        Buffer.from("Stale ref `crates/flowy-ui/src/deleted.rs`.\n", "utf8"),
        docDir,
        memRepoExists,
        "/repo",
      ).length,
      1,
    ));
  }
  check(() => assert.deepEqual(
    inspectMarkdownContent(
      "docs/plans/historical.md",
      Buffer.from("Historical mention `crates/flowy-ui/src/deleted.rs`.\n", "utf8"),
      "/repo/docs/plans",
      memRepoExists,
      "/repo",
    ),
    [],
  ));

  check(() => assert.deepEqual(inspectLocaleNaming("zh-CN.json", { "a11y.scroll_dock": "导航滚动区" }), []));
  check(() => assert.equal(inspectLocaleNaming("zh-CN.json", { "a11y.scrollDock": "bad" }).length, 1));
  console.log(`Flowy 1.8 docs & scroll scanner: ${count} fixture assertions passed`);
}

const invokedPath = process.argv[1] ? resolve(process.argv[1]) : "";
if (import.meta.main || invokedPath === fileURLToPath(import.meta.url)) {
  if (process.argv.includes("--self-test")) {
    selfTest();
  } else {
    const issues = runChecks();
    if (issues.length) {
      console.error(issues.join("\n"));
      process.exitCode = 1;
    } else {
      console.log("Flowy 1.8 docs, ScrollArea, and a11y contracts passed");
    }
  }
}
