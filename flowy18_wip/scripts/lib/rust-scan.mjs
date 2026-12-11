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

/** Blank only `#[cfg(test)]`-gated items/fields/blocks while preserving newlines and offsets. */
export function stripTestCode(source) {
  const masked = codeOnly(source);
  const out = source.split("");
  let coveredUntil = 0;
  for (const match of masked.matchAll(/#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]/g)) {
    if (match.index < coveredUntil) continue;
    const end = testItemEnd(masked, match.index + match[0].length);
    for (let i = match.index; i < end; i++) {
      if (out[i] !== "\n") out[i] = " ";
    }
    coveredUntil = end;
  }
  return out.join("");
}

/** Parses out-of-line `mod name;` and `#[path = "..."] mod name;` declarations. */
export function parseModDecls(filePath, source) {
  const masked = codeOnly(source);
  const decls = [];
  const attrModRe = /((?:#\s*\[[^\]]*\]\s*)*)(?:\bpub(?:\s*\([^)]*\))?\s+)?\bmod\s+(\w+)\s*;/g;
  for (const match of masked.matchAll(attrModRe)) {
    const attrRaw = source.slice(match.index, match.index + match[1].length);
    const attrMasked = match[1];
    const isCfgTest = /#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]/.test(attrMasked);
    const pathMatch = attrRaw.match(/#\s*\[\s*path\s*=\s*"([^"\n]+)"\s*\]/);
    const modName = match[2];
    const dir = posix.dirname(filePath);
    const base = posix.basename(filePath);
    const subDir = (base === "lib.rs" || base === "main.rs" || base === "mod.rs" || base === "build.rs")
      ? dir
      : posix.join(dir, base.replace(/\.rs$/, ""));
    const targets = pathMatch
      ? [posix.normalize(posix.join(dir, pathMatch[1]))]
      : [posix.join(subDir, `${modName}.rs`), posix.join(subDir, modName, "mod.rs")];
    decls.push({ isCfgTest, modName, hasExplicitPath: Boolean(pathMatch), targets });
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
