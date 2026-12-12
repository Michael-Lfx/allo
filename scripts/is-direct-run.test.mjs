import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { isDirectRun } from "./lib/is-direct-run.mjs";

const SCRIPTS_DIR = dirname(fileURLToPath(import.meta.url));
const SELF_CONTAINED_SCRIPTS = [
  "check-git-attribution.mjs",
  "check-windows-console-hide.mjs",
  "ci-apt-install.mjs",
  "ci-changed-paths.mjs",
  "ci-use-crates-io.mjs",
  "pre-push-flowy18.mjs",
];
const SELF_CONTAINED_SET = new Set(SELF_CONTAINED_SCRIPTS);

function alternateWindowsPathCasing(absPath) {
  if (process.platform !== "win32") return absPath;
  const flippedDrive = /^[A-Z]:/.test(absPath)
    ? `${absPath[0].toLowerCase()}${absPath.slice(1)}`
    : absPath;
  // Also flip the `scripts` directory segment casing so Node's process.argv[1]
  // differs from the canonical on-disk casing even when Node normalizes drive letters.
  return flippedDrive.replace(/([\\/])scripts([\\/])/i, "$1SCRIPTS$2");
}

/** Strip JS line (`//`) and block (`/* ... *\/`) comments while preserving line numbers and strings. */
function stripJsComments(source) {
  let out = "";
  let i = 0;
  let quote = null;
  let inLineComment = false;
  let inBlockComment = false;

  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];

    if (inLineComment) {
      if (ch === "\n") {
        inLineComment = false;
        out += "\n";
      }
      i++;
      continue;
    }
    if (inBlockComment) {
      if (ch === "*" && next === "/") {
        inBlockComment = false;
        i += 2;
      } else {
        if (ch === "\n") out += "\n";
        i++;
      }
      continue;
    }
    if (quote) {
      out += ch;
      if (ch === "\\" && i + 1 < source.length) {
        out += next;
        i += 2;
        continue;
      }
      if (ch === quote) quote = null;
      i++;
      continue;
    }
    if (ch === "/" && next === "/") {
      inLineComment = true;
      i += 2;
      continue;
    }
    if (ch === "/" && next === "*") {
      inBlockComment = true;
      i += 2;
      continue;
    }
    if (ch === "'" || ch === '"' || ch === "`") {
      quote = ch;
    }
    out += ch;
    i++;
  }
  return out;
}

function auditScriptEntrypointSource(file, sourceText, { selfContainedSet = SELF_CONTAINED_SET } = {}) {
  const codeLines = stripJsComments(sourceText).split(/\r?\n/);
  const isSelfContained = selfContainedSet.has(file);
  const violations = [];

  for (let i = 0; i < codeLines.length; i++) {
    const line = codeLines[i];
    const mentionsMain = /\bimport\.meta\.main\b/.test(line);
    const mentionsArgv1 = /\bprocess\.argv\[1\]/.test(line);
    const comparesFileUrl =
      /\bfileURLToPath\s*\(\s*import\.meta\.url\s*\)[^\n]*===|===[^\n]*\bfileURLToPath\s*\(\s*import\.meta\.url\s*\)/.test(
        line,
      );

    if (!isSelfContained) {
      if (mentionsMain) {
        violations.push(`${file}:${i + 1}: must use isDirectRun(import.meta) instead of inline import.meta.main`);
      }
      if (mentionsArgv1 || comparesFileUrl) {
        violations.push(`${file}:${i + 1}: must use isDirectRun(import.meta) instead of inline argv[1]/fileURLToPath guard`);
      }
      continue;
    }

    if (mentionsMain || mentionsArgv1) {
      const windowText = codeLines.slice(Math.max(0, i - 4), Math.min(codeLines.length, i + 8)).join("\n");
      const hasAllRequiredTokens =
        /\bprocess\.argv\[1\]/.test(windowText) &&
        /\bfileURLToPath\b/.test(windowText) &&
        /process\.platform\s*===\s*['"]win32['"]/.test(windowText) &&
        /\.toLowerCase\(\s*\)/.test(windowText);
      if (!hasAllRequiredTokens) {
        violations.push(`${file}:${i + 1}: incomplete self-contained direct-run guard`);
      }
    }
  }
  return violations;
}

function auditSelfContainedRelativeImports(file, sourceText) {
  const codeLines = stripJsComments(sourceText).split(/\r?\n/);
  const violations = [];
  for (let i = 0; i < codeLines.length; i++) {
    if (/(?:\bfrom|\bimport\s*\(?)\s*["']\.\.?\//.test(codeLines[i])) {
      violations.push(`${file}:${i + 1}: self-contained script must not use relative import`);
    }
  }
  return violations;
}

describe("isDirectRun helper", () => {
  test("accepts Bun import.meta.main directly", () => {
    expect(isDirectRun({ main: true, url: import.meta.url }, "", "linux")).toBe(true);
  });

  test("matches case-insensitively on win32 and case-sensitively on POSIX", () => {
    const scriptPath = resolve(SCRIPTS_DIR, "build-peladnclaw.mjs");
    const url = pathToFileURL(scriptPath).href;
    const altCase = scriptPath.replace(/build-peladnclaw\.mjs$/, "BUILD-PELADNCLAW.MJS");
    expect(isDirectRun({ main: false, url }, altCase, "win32")).toBe(true);
    expect(isDirectRun({ main: false, url }, altCase, "linux")).toBe(false);
    expect(isDirectRun({ main: false, url }, scriptPath, "linux")).toBe(true);
    expect(isDirectRun({ main: false, url }, "", "win32")).toBe(false);
    expect(isDirectRun({ main: false, url }, resolve(SCRIPTS_DIR, "other.mjs"), "win32")).toBe(false);
  });
});

describe("entrypoint guard contract checker", () => {
  test("rejects bare import.meta.main with decoy comment, non-self-contained inline guard, and dynamic relative import", () => {
    const decoyCommentFixture = [
      "// process.argv[1] fileURLToPath process.platform === 'win32' .toLowerCase()",
      "/* process.argv[1] fileURLToPath process.platform === \"win32\" .toLowerCase() */",
      "if (import.meta.main) main();",
    ].join("\n");
    expect(auditScriptEntrypointSource("ci-use-crates-io.mjs", decoyCommentFixture).length).toBeGreaterThan(0);

    const inlineInNormalScript = [
      'const scriptPath = fileURLToPath(import.meta.url);',
      'const invokedPath = process.argv[1] ? resolve(process.argv[1]) : "";',
      'const isDirectRun = Boolean(import.meta.main) || (Boolean(invokedPath) && (process.platform === "win32" ? invokedPath.toLowerCase() === scriptPath.toLowerCase() : invokedPath === scriptPath));',
    ].join("\n");
    expect(auditScriptEntrypointSource("build-peladnclaw.mjs", inlineInNormalScript).length).toBeGreaterThan(0);
    expect(auditScriptEntrypointSource("ci-use-crates-io.mjs", inlineInNormalScript)).toEqual([]);

    const missingFileUrl = [
      'const invokedPath = process.argv[1] ? resolve(process.argv[1]) : "";',
      'const isDirectRun = Boolean(import.meta.main) || (process.platform === "win32" && invokedPath.toLowerCase() === "x");',
    ].join("\n");
    expect(auditScriptEntrypointSource("ci-use-crates-io.mjs", missingFileUrl).length).toBeGreaterThan(0);

    const dynamicRelativeImport = 'const helper = await import("./lib/is-direct-run.mjs");\n';
    expect(auditSelfContainedRelativeImports("ci-apt-install.mjs", dynamicRelativeImport).length).toBe(1);

    const sideEffectRelativeImport = 'import "./lib/is-direct-run.mjs";\n';
    expect(auditSelfContainedRelativeImports("ci-apt-install.mjs", sideEffectRelativeImport).length).toBe(1);

    const parentRelativeImport = 'import x from "../foo.mjs";\n';
    expect(auditSelfContainedRelativeImports("ci-apt-install.mjs", parentRelativeImport).length).toBe(1);

    const commentedImport = '// import { isDirectRun } from "./lib/is-direct-run.mjs";\n';
    expect(auditSelfContainedRelativeImports("ci-apt-install.mjs", commentedImport)).toEqual([]);
  });
});

describe("root scripts/*.mjs entrypoint guard contract", () => {
  test("no root scripts/*.mjs uses bare import.meta.main, case-sensitive argv[1], or unauthorized inline guards", () => {
    const files = readdirSync(SCRIPTS_DIR)
      .filter((name) => name.endsWith(".mjs") && !name.endsWith(".test.mjs"))
      .sort();
    expect(files.length).toBeGreaterThan(20);

    const violations = [];
    for (const file of files) {
      const text = readFileSync(join(SCRIPTS_DIR, file), "utf8");
      violations.push(...auditScriptEntrypointSource(file, text));
    }
    expect(violations).toEqual([]);
  });

  test("CI and hook self-contained scripts have zero static or dynamic relative imports", () => {
    const violations = [];
    for (const file of SELF_CONTAINED_SCRIPTS) {
      const text = readFileSync(join(SCRIPTS_DIR, file), "utf8");
      violations.push(...auditSelfContainedRelativeImports(file, text));
    }
    expect(violations).toEqual([]);
  });

  test("unified scripts execute directly under Node even with alternate Windows path casing", () => {
    const profilesScript = alternateWindowsPathCasing(resolve(SCRIPTS_DIR, "check-release-product-profiles.mjs"));
    const profilesRes = spawnSync("node", [profilesScript], { encoding: "utf8", windowsHide: true });
    expect(profilesRes.error).toBeUndefined();
    expect(profilesRes.status).toBe(0);
    expect(profilesRes.stdout).toContain("PASS:");

    const marketScript = alternateWindowsPathCasing(resolve(SCRIPTS_DIR, "check-agent-store-market.mjs"));
    const marketRes = spawnSync("node", [marketScript, "--self-test"], { encoding: "utf8", windowsHide: true });
    expect(marketRes.error).toBeUndefined();
    expect(marketRes.status).toBe(0);
    expect(marketRes.stdout).toContain("self-test");
  });
});
