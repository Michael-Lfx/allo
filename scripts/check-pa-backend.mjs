import { execFileSync, spawnSync } from "node:child_process";
import { appendFileSync, existsSync, lstatSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { isDeepStrictEqual } from "node:util";

const desktop = "flowy-pa-desktop";
const capture = (cmd, ...args) => execFileSync(cmd, args, {
  encoding: "utf8", stdio: ["ignore", "pipe", "inherit"], maxBuffer: 32 * 1024 * 1024,
});
const git = (...args) => capture("git", ...args).trimEnd();

export function plan(paths, hasHost, hasFrontend = false) {
  if (paths.length && paths.every(p => p === ".github/pull_request_template.md" || /^(docs\/.*\.md|[^/]+\.md)$/.test(p))) return [];
  const required = ["workspace"];
  if (hasFrontend || paths.some(p => /^(frontend\/|package\.json$|bun\.lock$)/.test(p))) {
    required.unshift("frontend");
  }
  if (hasHost || paths.some(p => p.startsWith("desktop/"))) required.push(desktop);
  return required;
}

export function changeSet(base, head) {
  if (!base || spawnSync("git", ["rev-parse", "--verify", "--quiet", "--end-of-options",
    base + "^{commit}"]).status !== 0) {
    return { paths: [], reason: "baseline unavailable, check all" };
  }
  const paths = git("diff", "--no-renames", "--name-only", "-z", base, head, "--")
    .split("\0").filter(Boolean);
  return { paths, reason: paths.length ? "changed paths: " + paths.length : "unchanged tree, check all" };
}

export function hasDesktop(workspace) {
  return workspace.packages.some(pkg =>
    workspace.workspace_members.includes(pkg.id) && pkg.name === desktop &&
    resolve(pkg.manifest_path) === resolve(workspace.workspace_root, "desktop/Cargo.toml"));
}

export function checkProduction(tree) {
  const forbidden = tree.match(/^flowy-http .*::.*\btest-support\b|^flowy-pa-harness .*::.*\bcapture-acceptance\b|^(?:gpui\S*|flowy-ui|nomifun-app) /m);
  if (forbidden) throw new Error("Forbidden production dependency: " + forbidden[0]);
}

export function webDigest({ assets }) {
  return Bun.SHA256.hash(JSON.stringify(Object.keys(assets).sort().map(name => [name, assets[name]])), "hex");
}

export function requireWeb(web, expected) {
  if (webDigest(web) !== expected) throw new Error("Web assets differ from the verified build");
}

function requireUpload(upload) {
  if (upload?.outcome !== "success" || !upload.outputs?.["artifact-id"]) {
    throw new Error("Missing required artifact upload");
  }
}

export function assertComplete(required, sha, checks, upload, lane = "local", expected) {
  if (checks?.outcome !== "success" || checks.outputs?.sha !== sha ||
    (lane !== "local" && checks.outputs.lane !== lane)) {
    throw new Error("Missing checks, failed checks or wrong revision or lane");
  }
  if ((lane === "workspace" || lane === "harness") &&
      required.includes("workspace") && checks.outputs[lane] !== sha) {
    throw new Error(lane + " checks missing or from another revision");
  }
  if (required.includes("frontend")) {
    if (lane === "package" && checks.outputs.ipc !== sha) throw new Error("Missing or stale IPC check");
    if (checks.outputs.frontend !== sha) throw new Error("Missing or stale frontend check");
    const { digest } = checks.outputs;
    if (lane !== "local" && (!/^[a-f0-9]{64}$/.test(digest) || (lane !== "web" && digest !== expected))) {
      throw new Error("Missing or stale verified web digest");
    }
    if (lane === "web") requireUpload(upload);
  }
  if (required.includes(desktop) && (lane === "local" || lane === "package")) {
    if (!checks.outputs.exe) throw new Error("Required Windows executable was not built");
    requireUpload(upload);
  }
}

function run(cmd, ...args) {
  const started = Date.now();
  console.log("+", cmd, ...args);
  const result = spawnSync(cmd, args, { stdio: "inherit" });
  console.log(cmd, args[0], "exit", result.status, result.signal ?? "", Date.now() - started, "ms");
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error("Failed: " + cmd + " " + args[0]);
}

const dist = "frontend/assistant-web/dist";

function verifyFrontend() {
  for (const dir of ["frontend", "frontend/assistant-web", dist]) {
    if (lstatSync(dir, { throwIfNoEntry: false })?.isSymbolicLink()) throw new Error("Linked web directory");
  }
  for (const path of ["package.json", "bun.lock", "frontend/assistant-web/package.json"]) {
    if (!existsSync(path)) throw new Error("Incomplete frontend workspace: " + path);
  }
  run(process.execPath, "run", "check:frontend");
  return webAssets(dist);
}

export function webAssets(root) {
  const assets = {};
  let entry;
  function scan(dir) {
    for (const file of readdirSync(join(root, dir), { withFileTypes: true })) {
      const name = dir + file.name;
      if (file.isDirectory()) scan(name + "/");
      else {
        if (!file.isFile()) throw new Error("Expected regular web assets");
        const bytes = readFileSync(join(root, name));
        assets[name] = Bun.SHA256.hash(bytes, "hex");
        if (name === "index.html") entry = bytes.toString("utf8");
      }
    }
  }
  if (!lstatSync(root).isDirectory()) throw new Error("Expected a web build directory");
  scan("");
  if (!entry) throw new Error("Missing web build");
  return { assets, entry };
}

const workspace = ["--workspace", "--locked", "--all-targets"];
const runner = [process.execPath, join(import.meta.dir, "run-pa-test.mjs")];
export const workspaceTest = [
  "test", ...workspace, "--config", "target.'cfg(all())'.runner=" + JSON.stringify(runner),
];

export function testCommand(lane) {
  const harness = "flowy-pa-harness";
  const flags = workspaceTest.slice(2);
  switch (lane) {
    case "local": return workspaceTest;
    case "workspace": return ["test", "--workspace", "--exclude", harness, ...flags];
    case "harness": return ["test", "-p", harness, ...flags];
    default: throw new Error("Unknown Rust test lane " + lane);
  }
}

function verifyWorkspace(lane) {
  if (lane === "harness") return run("cargo", ...testCommand(lane));
  run(process.execPath, "test", "./scripts/check-git-attribution.test.mjs", "./scripts/check-pa-backend.test.mjs");
  run("cargo", "fmt", "--all", "--", "--check");
  run("cargo", "check", ...workspace);
  run("cargo", ...testCommand(lane));
  run("cargo", "clippy", ...workspace, "--", "-D", "warnings");
}

function entryStructure(html) {
  const nodes = [];
  new HTMLRewriter().on("*", {
    element(el) {
      nodes.push([el.tagName, [...el.attributes].filter(([key]) => key !== "nonce").sort()]);
      if (el.canHaveContent) el.onEndTag(() => { nodes.push("/"); });
    },
  }).onDocument({
    doctype(t) { nodes.push(["doctype", t.name, t.publicId, t.systemId]); },
    text(t) { if (t.text.trim()) nodes.push(t.text.trim()); },
  }).transform(html);
  return nodes;
}

export function checkHost(report, web) {
  if (report?.identifier !== "com.flowy.pa" || report.icon !== true ||
    report.frontend !== Boolean(web)) {
    throw new Error("Desktop identity or embedded resources do not match this checkout");
  }
  const expected = { ...web?.assets };
  if (web) {
    if (!report.entry || !isDeepStrictEqual(entryStructure(report.entry), entryStructure(web.entry))) {
      throw new Error("Unexpected desktop web entry");
    }
    expected["index.html"] = Bun.SHA256.hash(report.entry, "hex");
  } else if (report.entry !== null) throw new Error("Unexpected web entry in a host-only build");
  if (!isDeepStrictEqual(report.assets, expected)) throw new Error("Embedded web asset mismatch");
}

function buildDesktop(web) {
  const messages = capture("cargo", "build", "--locked", "--release", "-p", desktop,
    "--bin", desktop, "--message-format=json-render-diagnostics");
  const artifact = messages.trim().split("\n").map(line => JSON.parse(line)).find(msg =>
    msg.reason === "compiler-artifact" && msg.target.name === desktop && msg.executable);
  if (!artifact || !statSync(artifact.executable).size) throw new Error("Missing desktop executable");
  const report = JSON.parse(execFileSync(artifact.executable, ["--check-host"], {
    encoding: "utf8", windowsHide: true, timeout: 15_000,
  }));
  checkHost(report, web);
  console.log("Flowy desktop:", report.frontend ? "web assets embedded" : "host only; web UI unavailable");
  return artifact.executable;
}

function checkCandidate(required, lane) {
  if (git("status", "--porcelain", "--untracked-files=normal")) {
    throw new Error("Backend checks require a clean candidate");
  }
  if (git("ls-files", "--", "Cargo.lock", "*/Cargo.lock") !== "Cargo.lock") {
    throw new Error("Expected a single tracked root Cargo.lock");
  }
  if (lane === "web") return;
  const metadata = JSON.parse(capture("cargo", "metadata", "--locked", "--format-version", "1", "--no-deps"));
  console.log("Workspace:", metadata.packages.map(pkg => pkg.name));
  if (required.includes(desktop) && !hasDesktop(metadata)) {
    throw new Error("Required desktop/Cargo.toml is missing from the root workspace");
  }
}

function verify(required, lane, expected, sha) {
  if (!required.length) {
    console.log("PA backend: documentation only");
    return {};
  }
  checkCandidate(required, lane);
  let web;
  if (required.includes("frontend")) {
    if (lane === "local" || lane === "web") web = verifyFrontend();
    else {
      web = webAssets(dist);
      requireWeb(web, expected);
    }
  }
  const receipts = [];
  if (lane === "local" || lane === "workspace" || lane === "harness") {
    verifyWorkspace(lane);
    receipts.push((lane === "harness" ? "harness" : "workspace") + "=" + sha);
  }
  let exe;
  if (lane === "local" || lane === "package") {
    if (web) {
      run(process.execPath, "run", "check:ipc");
      receipts.push("ipc=" + sha);
    }
    if (required.includes(desktop)) exe = buildDesktop(web);
  }
  return { web, exe, receipts };
}

if (import.meta.main) {
  const [base, head, lane = "local", mode] = process.argv.slice(2);
  if (!["local", "web", "workspace", "harness", "package"].includes(lane) || (mode && mode !== "--summary")) {
    throw new Error("Unknown check lane or mode");
  }
  const sha = git("rev-parse", "HEAD");
  if (!head || sha !== git("rev-parse", "--verify", head + "^{commit}")) {
    throw new Error("Check out the candidate before verifying its backend");
  }
  const { paths, reason } = changeSet(base, head);
  const required = plan(paths, existsSync("desktop/Cargo.toml"),
    ["frontend", "package.json", "bun.lock"].some(path => existsSync(path)));
  console.log("PA backend", lane, sha, reason, "required:", required);
  if (mode === "--summary") {
    assertComplete(required, sha, JSON.parse(process.env.CHECKS), JSON.parse(process.env.UPLOAD),
      lane, process.env.WEB_DIGEST);
  } else {
    const { web, exe, receipts = [] } = verify(required, lane, process.env.WEB_DIGEST, sha);
    if (git("rev-parse", "HEAD") !== sha) throw new Error("Candidate changed during verification");
    if (process.env.GITHUB_OUTPUT) {
      const lines = ["sha=" + sha, "lane=" + lane, ...receipts];
      if (web) lines.push("frontend=" + sha, "digest=" + webDigest(web));
      if (exe) lines.push("exe=" + exe);
      appendFileSync(process.env.GITHUB_OUTPUT, lines.join("\n") + "\n");
    }
    console.log("PA backend checks completed for", sha);
  }
}
