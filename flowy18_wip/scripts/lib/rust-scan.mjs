/**
 * Shared Rust source scanning utilities for Flowy 1.8 static contract scripts.
 * Safe to import from Bun or Node.
 */
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join, posix, relative } from "node:path";

/** Preserve offsets while hiding Rust comments and literal contents. */
export function codeOnly(source) {
  const out = source.split("");
  const blank = (a, b) => {
    for (let j = a; j < b; j++) if (out[j] !== "\n") out[j] = " ";
  };
  for (let i = 0; i < source.length;) {
    if (source.startsWith("//", i)) {
      const end = source.indexOf("\n", i);
      const next = end < 0 ? source.length : end;
      blank(i, next);
      i = next;
    } else if (source.startsWith("/*", i)) {
      const start = i;
      let depth = 1;
      i += 2;
      while (i < source.length && depth) {
        if (source.startsWith("/*", i)) {
          depth++;
          i += 2;
        } else if (source.startsWith("*/", i)) {
          depth--;
          i += 2;
        } else i++;
      }
      blank(start, i);
    } else {
      const raw = source.slice(i).match(/^(?:br|r)(#*)"/);
      if (raw) {
        const endMark = `"${raw[1]}`;
        const end = source.indexOf(endMark, i + raw[0].length);
        const next = end < 0 ? source.length : end + endMark.length;
        blank(i, next);
        i = next;
      } else if (source[i] === '"') {
        const start = i++;
        while (i < source.length) {
          if (source[i] === "\\") i += 2;
          else if (source[i++] === '"') break;
        }
        blank(start, i);
      } else if (source[i] === "'" && /^'(?:[^'\\]|\\(?:.|u\{[^}]+\}))'/.test(source.slice(i))) {
        const literal = source.slice(i).match(/^'(?:[^'\\]|\\(?:.|u\{[^}]+\}))'/)[0];
        blank(i, i + literal.length);
        i += literal.length;
      } else i++;
    }
  }
  return out.join("");
}

/** Find matching closing delimiter starting at `start` (`(`, `[`, or `{`). */
export function closing(code, start) {
  const pair = { "(": ")", "[": "]", "{": "}" };
  const stack = [];
  for (let i = start; i < code.length; i++) {
    if (pair[code[i]]) stack.push(pair[code[i]]);
    else if (code[i] === stack.at(-1)) {
      stack.pop();
      if (!stack.length) return i;
    }
  }
  return code.length - 1;
}

/** Compute the exclusive end offset of an item/field/block following `#[cfg(test)]`. */
export function testItemEnd(masked, attrStart) {
  let cursor = attrStart;
  while (cursor < masked.length) {
    while (cursor < masked.length && /\s/.test(masked[cursor])) cursor++;
    if (masked[cursor] === "#") {
      const rest = masked.slice(cursor + 1).match(/^\s*\[/);
      if (rest) {
        cursor = closing(masked, cursor + 1 + rest[0].length - 1) + 1;
        continue;
      }
    }
    break;
  }
  const rest = masked.slice(cursor);
  const vis = "(?:pub(?:\\s*\\([^)]*\\))?\\s+)?";
  const qual = "(?:(?:default|unsafe|async|const)\\s+)*";
  const isBraceItem =
    masked[cursor] === "{" ||
    new RegExp(`^${vis}${qual}(?:mod|fn|impl|trait|struct|enum|union)\\b`).test(rest) ||
    /^macro_rules\s*!/.test(rest);
  let depth = 0;
  for (let i = cursor; i < masked.length; i++) {
    const ch = masked[i];
    if (isBraceItem) {
      if (ch === "(" || ch === "[") depth++;
      else if ((ch === ")" || ch === "]") && depth > 0) depth--;
      else if (depth === 0) {
        if (ch === ";") return i + 1;
        if (ch === "{") return closing(masked, i) + 1;
      }
    } else {
      if (ch === "(" || ch === "[" || ch === "{") depth++;
      else if (ch === ")" || ch === "]") {
        if (depth > 0) depth--;
      } else if (ch === "}") {
        if (depth > 0) depth--;
        else return i;
      } else if (depth === 0 && (ch === ";" || ch === ",")) {
        return i + 1;
      }
    }
  }
  return masked.length;
}

function splitTopLevelCfgArgs(inner) {
  const args = [];
  let depth = 0;
  let inStr = false;
  let start = 0;
  for (let i = 0; i < inner.length; i++) {
    const ch = inner[i];
    if (inStr) {
      if (ch === "\\") { i++; continue; }
      if (ch === '"') inStr = false;
      continue;
    }
    if (ch === '"') { inStr = true; continue; }
    if (ch === "(") depth++;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    else if (ch === "," && depth === 0) {
      const part = inner.slice(start, i).trim();
      if (part) args.push(part);
      start = i + 1;
    }
  }
  const tail = inner.slice(start).trim();
  if (tail) args.push(tail);
  return args;
}

function extractBalancedCallInner(expr, fnName) {
  const m = expr.match(new RegExp(`^${fnName}\\s*\\(`));
  if (!m) return null;
  const openIdx = m[0].length - 1;
  const closeIdx = closing(expr, openIdx);
  if (closeIdx !== expr.length - 1) return null;
  return expr.slice(openIdx + 1, closeIdx);
}

/** Extracts the inner expression of a single `#[cfg(...)]` attribute, or null. */
export function extractCfgExprFromAttr(attrRaw) {
  const trimmed = attrRaw.trim();
  const m = trimmed.match(/^#\s*\[\s*cfg\s*\(/);
  if (!m || !trimmed.endsWith("]")) return null;
  const openIdx = m[0].length - 1;
  const closeIdx = closing(trimmed, openIdx);
  if (closeIdx >= trimmed.length - 1) return null;
  if (trimmed.slice(closeIdx + 1, -1).trim() !== "") return null;
  return trimmed.slice(openIdx + 1, closeIdx);
}

/** True iff `expr` is strictly test-only (`test` or `all(..., test, ...)` with arbitrary nesting). */
export function isTestOnlyCfgExpr(expr) {
  const trimmed = expr.trim();
  if (trimmed === "test") return true;
  const allInner = extractBalancedCallInner(trimmed, "all");
  if (allInner === null) return false;
  return splitTopLevelCfgArgs(allInner).some((arg) => isTestOnlyCfgExpr(arg));
}

/** True iff `expr` is strictly Windows-only (`windows`, `target_os = "windows"`, or `all(...)` containing one). */
export function isWindowsOnlyCfgExpr(expr) {
  const trimmed = expr.trim();
  if (trimmed === "windows" || /^target_os\s*=\s*"windows"$/.test(trimmed)) return true;
  const allInner = extractBalancedCallInner(trimmed, "all");
  if (allInner === null) return false;
  return splitTopLevelCfgArgs(allInner).some((arg) => isWindowsOnlyCfgExpr(arg));
}

export function isTestOnlyCfgAttr(attrRaw) {
  const expr = extractCfgExprFromAttr(attrRaw);
  return expr !== null && isTestOnlyCfgExpr(expr);
}

export function isWindowsOnlyCfgAttr(attrRaw) {
  const expr = extractCfgExprFromAttr(attrRaw);
  return expr !== null && isWindowsOnlyCfgExpr(expr);
}

/** Finds all balanced `#[...]` attribute ranges matching `predicate(rawAttrText)`. */
export function findMatchingCfgAttrRanges(masked, rawSource, predicate) {
  const ranges = [];
  for (const m of masked.matchAll(/#\s*\[/g)) {
    const bracketStart = m.index + m[0].length - 1;
    const bracketEnd = closing(masked, bracketStart);
    const attrRaw = rawSource.slice(m.index, bracketEnd + 1);
    if (predicate(attrRaw)) {
      ranges.push({ start: m.index, end: bracketEnd + 1 });
    }
  }
  return ranges;
}

/** Blank only test-only `#[cfg(test)]` / `#[cfg(all(..., test, ...))]` items/fields/blocks while preserving newlines and offsets. */
export function stripTestCode(source) {
  const masked = codeOnly(source);
  const out = source.split("");
  let coveredUntil = 0;
  for (const range of findMatchingCfgAttrRanges(masked, source, isTestOnlyCfgAttr)) {
    if (range.start < coveredUntil) continue;
    const end = testItemEnd(masked, range.end);
    for (let i = range.start; i < end; i++) {
      if (out[i] !== "\n") out[i] = " ";
    }
    coveredUntil = end;
  }
  return out.join("");
}

/** Parses out-of-line `mod name;` and `#[path = "..."] mod name;` declarations. */
export function parseModDecls(filePath, source, { isCrateRoot = null, viaExplicitPath = false, masked: preMasked = null } = {}) {
  const masked = preMasked ?? codeOnly(source);
  const attrRanges = [];
  for (const m of masked.matchAll(/#\s*\[/g)) {
    const bracketStart = m.index + m[0].length - 1;
    const bracketEnd = closing(masked, bracketStart);
    const attrRaw = source.slice(m.index, bracketEnd + 1);
    attrRanges.push({
      start: m.index,
      end: bracketEnd + 1,
      raw: attrRaw,
      isCfgTest: isTestOnlyCfgAttr(attrRaw),
      isCfgWindows: isWindowsOnlyCfgAttr(attrRaw),
    });
  }
  const attrByEnd = new Map(attrRanges.map((a) => [a.end, a]));

  const readStackedAttrs = (itemStart) => {
    let cursor = itemStart;
    let isCfgTest = false;
    let isCfgWindows = false;
    let pathVal = null;
    while (cursor > 0) {
      while (cursor > 0 && /\s/.test(masked[cursor - 1])) cursor--;
      const attr = attrByEnd.get(cursor);
      if (!attr) break;
      if (attr.isCfgTest) isCfgTest = true;
      if (attr.isCfgWindows) isCfgWindows = true;
      if (pathVal === null) {
        const pm = attr.raw.match(/#\s*\[\s*path\s*=\s*"([^"\n]+)"\s*\]/);
        if (pm) pathVal = pm[1];
      }
      cursor = attr.start;
    }
    return { isCfgTest, isCfgWindows, pathVal };
  };

  const inlineModBlocks = [];
  for (const m of masked.matchAll(/\b(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*\{/g)) {
    const openBrace = m.index + m[0].length - 1;
    const closeBrace = closing(masked, openBrace);
    const attrs = readStackedAttrs(m.index);
    inlineModBlocks.push({
      start: openBrace,
      end: closeBrace,
      name: m[1],
      isCfgTest: attrs.isCfgTest,
      isCfgWindows: attrs.isCfgWindows,
      explicitPath: attrs.pathVal,
    });
  }

  let fileCfgTest = false;
  let fileCfgWindows = false;
  if (/#\s*!\s*\[/.test(masked)) {
    const innerAttrs = [];
    for (const m of masked.matchAll(/#\s*!\s*\[/g)) {
      const bracketStart = m.index + m[0].length - 1;
      const bracketEnd = closing(masked, bracketStart);
      const outerForm = source.slice(m.index, bracketEnd + 1).replace(/^#\s*!/, "#");
      const isCfgTest = isTestOnlyCfgAttr(outerForm);
      const isCfgWindows = isWindowsOnlyCfgAttr(outerForm);
      if (isCfgTest || isCfgWindows) innerAttrs.push({ index: m.index, isCfgTest, isCfgWindows });
    }
    if (innerAttrs.length > 0) {
      const inlineModByOpen = new Map(inlineModBlocks.map((b) => [b.start, b]));
      const braceStack = [];
      let attrIdx = 0;
      for (let i = 0; i < masked.length && attrIdx < innerAttrs.length; i++) {
        while (attrIdx < innerAttrs.length && innerAttrs[attrIdx].index === i) {
          const ia = innerAttrs[attrIdx++];
          if (braceStack.length === 0) {
            if (ia.isCfgTest) fileCfgTest = true;
            if (ia.isCfgWindows) fileCfgWindows = true;
          } else {
            const enclosingMod = inlineModByOpen.get(braceStack.at(-1));
            if (enclosingMod) {
              if (ia.isCfgTest) enclosingMod.isCfgTest = true;
              if (ia.isCfgWindows) enclosingMod.isCfgWindows = true;
            }
          }
        }
        const ch = masked[i];
        if (ch === "{") braceStack.push(i);
        else if (ch === "}" && braceStack.length > 0) braceStack.pop();
      }
    }
  }

  const dir = posix.dirname(filePath);
  const base = posix.basename(filePath);
  const isRootLike =
    isCrateRoot !== null
      ? Boolean(isCrateRoot) || viaExplicitPath || base === "mod.rs"
      : viaExplicitPath ||
        base === "lib.rs" ||
        base === "main.rs" ||
        base === "mod.rs" ||
        base === "build.rs" ||
        /^(?:(?!src\/)[^/]+\/)?(?:src\/bin|tests)\/[^/]+\.rs$/.test(filePath);
  const fileSubDir = isRootLike ? dir : posix.join(dir, base.replace(/\.rs$/, ""));

  const decls = [];
  const modRe = /\b(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(\w+)\s*;/g;
  for (const match of masked.matchAll(modRe)) {
    const attrs = readStackedAttrs(match.index);
    const enclosing = inlineModBlocks.filter((b) => b.start < match.index && match.index < b.end);
    const enclosingMods = enclosing.map((b) => b.name);
    const isCfgTest = fileCfgTest || attrs.isCfgTest || enclosing.some((b) => b.isCfgTest);
    const isCfgWindows = fileCfgWindows || attrs.isCfgWindows || enclosing.some((b) => b.isCfgWindows);
    const modName = match[1];
    let inlineSubDir = fileSubDir;
    for (let i = 0; i < enclosing.length; i++) {
      const b = enclosing[i];
      inlineSubDir =
        b.explicitPath !== null
          ? posix.normalize(posix.join(i === 0 ? dir : inlineSubDir, b.explicitPath))
          : posix.join(inlineSubDir, b.name);
    }
    const targets =
      attrs.pathVal !== null
        ? [posix.normalize(posix.join(enclosing.length > 0 ? inlineSubDir : dir, attrs.pathVal))]
        : [posix.join(inlineSubDir, `${modName}.rs`), posix.join(inlineSubDir, modName, "mod.rs")];
    decls.push({
      isCfgTest,
      isCfgWindows,
      modName,
      enclosingMods,
      hasExplicitPath: attrs.pathVal !== null,
      targets,
    });
  }
  return decls;
}

/** Computes `.rs` files in a crate reachable only under `#[cfg(test)]`. */
export function resolveTestOnlyPaths(crateName, entries) {
  const byPath = new Map(entries.map(entry => [entry.relPath, entry.source]));
  const parsed = new Map(entries.map(entry => [entry.relPath, parseModDecls(entry.relPath, entry.source)]));

  const reachableProd = new Set();
  const prodQueue = [
    `${crateName}/src/lib.rs`,
    `${crateName}/src/main.rs`,
    `${crateName}/build.rs`,
    ...entries.map(e => e.relPath).filter(p => p.startsWith(`${crateName}/src/bin/`) && p.endsWith(".rs")),
  ].filter(p => byPath.has(p));
  for (const p of prodQueue) reachableProd.add(p);

  while (prodQueue.length) {
    const current = prodQueue.shift();
    for (const decl of parsed.get(current) ?? []) {
      if (decl.isCfgTest) continue;
      for (const target of decl.targets) {
        if (byPath.has(target) && !reachableProd.has(target)) {
          reachableProd.add(target);
          prodQueue.push(target);
        }
      }
    }
  }

  const testOnly = new Set();
  const testQueue = [];
  for (const decls of parsed.values()) {
    for (const decl of decls) {
      if (!decl.isCfgTest) continue;
      for (const target of decl.targets) {
        if (byPath.has(target) && !reachableProd.has(target) && !testOnly.has(target)) {
          testOnly.add(target);
          testQueue.push(target);
        }
      }
    }
  }
  while (testQueue.length) {
    const current = testQueue.shift();
    for (const decl of parsed.get(current) ?? []) {
      for (const target of decl.targets) {
        if (byPath.has(target) && !reachableProd.has(target) && !testOnly.has(target)) {
          testOnly.add(target);
          testQueue.push(target);
        }
      }
    }
  }
  return testOnly;
}

/** Collect all `.rs` files recursively under `directory`. */
export function rustFiles(directory) {
  if (!existsSync(directory)) return [];
  return readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    if (entry.name === "node_modules" || entry.name === "target" || entry.name === "build.noindex") return [];
    const path = join(directory, entry.name);
    return entry.isDirectory() ? rustFiles(path) : entry.name.endsWith(".rs") ? [path] : [];
  });
}

/**
 * Load all production `.rs` source files for a crate under `<cratesRoot>/<crateName>/src`,
 * skipping files reachable only via `#[cfg(test)] mod` declarations.
 */
export function collectCrateProductionSources(cratesRoot, crateName) {
  const crateDir = join(cratesRoot, crateName);
  const srcDir = join(crateDir, "src");
  if (!existsSync(srcDir)) return [];
  const srcFiles = rustFiles(srcDir);
  const buildRs = join(crateDir, "build.rs");
  const allFiles = existsSync(buildRs) ? [...srcFiles, buildRs] : srcFiles;
  const entries = allFiles.map(path => ({
    path,
    relPath: relative(cratesRoot, path).replaceAll("\\", "/"),
    source: readFileSync(path, "utf8"),
  }));
  const testOnly = resolveTestOnlyPaths(crateName, entries);
  return entries
    .filter(entry => entry.path !== buildRs && !testOnly.has(entry.relPath))
    .map(({ relPath, source }) => ({ relPath, source }));
}

/** Scan non-test production code with offset-accurate line reporting. */
export function scanProduction(path, source, visitor, prepared = { production: stripTestCode(source) }) {
  const code = prepared.code ??= codeOnly(prepared.production);
  const issues = [];
  const add = (offset, message) => issues.push(`${path}:${prepared.production.slice(0, offset).split("\n").length}: ${message}`);
  visitor(prepared.production, code, add);
  return issues;
}
