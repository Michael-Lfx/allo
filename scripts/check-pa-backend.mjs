import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";

export function plan(paths, hasHost) {
  if (paths.length && paths.every(p => /^(docs\/.*\.md|[^/]+\.md)$/.test(p))) return [];
  return hasHost || paths.some(p => p.startsWith("desktop/"))
    ? ["workspace", "flowy-pa-desktop"] : ["workspace"];
}

if (import.meta.main) {
  const [base, head] = process.argv.slice(2);
  if (!base || !head) throw new Error("Expected base and head revisions");
  const git = (...args) => execFileSync("git", args, { encoding: "utf8" }).trimEnd();
  const changed = git("diff", "--no-renames", "--name-only", "-z", base, head, "--")
    .split("\0").filter(Boolean);
  const tasks = plan(changed, existsSync("desktop/Cargo.toml"));
  console.log("PA backend", head, "changed paths:", changed.length, "required:", tasks);
  if (!tasks.length) {
    console.log("PA backend: documentation only");
  } else {
    if (git("rev-parse", "HEAD") !== git("rev-parse", head)) {
      throw new Error("Check out the candidate before verifying its backend");
    }
    if (git("status", "--porcelain", "--untracked-files=normal")) {
      throw new Error("Backend checks require a clean candidate");
    }
    const run = (cmd, ...args) => {
      console.log("+", cmd, ...args);
      execFileSync(cmd, args, { stdio: "inherit" });
    };
    run(process.execPath, "test", "./scripts/check-git-attribution.test.mjs", "./scripts/check-pa-backend.test.mjs");
    run("cargo", "fmt", "--all", "--", "--check");
    for (const cmd of ["check", "test", "clippy"]) {
      run("cargo", cmd, "--workspace", "--locked", "--all-targets",
        ...(cmd === "clippy" ? ["--", "-D", "warnings"] : []));
    }
    if (tasks.includes("flowy-pa-desktop")) {
      run("cargo", "build", "--locked", "--release", "--manifest-path", "desktop/Cargo.toml", "--bin", "flowy-pa-desktop");
    }
    console.log("PA backend checks completed for", head);
  }
}
