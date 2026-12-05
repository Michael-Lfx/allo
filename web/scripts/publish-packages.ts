/**
 * WP-6 release: publish the TypeScript packages to npm.
 *
 * - `protocol` / `client` / `runtime-node`: tsdown build (runtime-node is plain
 *   ESM, published as-is) → `npm publish`
 * - `sdk`: depends on the three above, published last
 *
 * There is no platform binary any more: the SDK hosts the store in process via
 * `@flowy-agent-store/runtime-node` (doc `53` §6.4), so a release no longer
 * builds `agent-store` or ships a per-platform package.
 *
 * Usage:
 *
 *   bun scripts/publish-packages.ts            # 0.1.0-beta.1 (default beta tag)
 *   VERSION=0.1.0 TAG=latest bun scripts/publish-packages.ts
 *   DRY_RUN=1 bun scripts/publish-packages.ts  # pack only, no network
 */
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { delimiter, join } from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = fileURLToPath(new URL(".", import.meta.url));
const WEB_ROOT = join(SCRIPT_DIR, "..");
const PACKAGES_DIR = join(WEB_ROOT, "packages");

const VERSION = process.env["VERSION"] ?? "0.1.0-beta.1";
const TAG = process.env["TAG"] ?? "beta";
const DRY_RUN = process.env["DRY_RUN"] === "1";
/** npm registry for publish (npmmirror is read-only mirror; publish goes to npmjs). */
const REGISTRY = process.env["REGISTRY"] ?? "https://registry.npmjs.org/";
const PLATFORM = process.platform;

function run(cmd: string, args: string[], cwd: string, usePath = false): void {
  const label = `${cmd} ${args.join(" ")} (cwd=${cwd})`;
  console.log(`\n$ ${label}`);
  const env = usePath
    ? { ...process.env, PATH: `${process.env["CARGO_HOME"] ?? ""}${delimiter}${join(process.env["USERPROFILE"] ?? "", ".cargo", "bin")}${delimiter}${process.env["PATH"] ?? ""}` }
    : process.env;
  const result = spawnSync(cmd, args, { cwd, stdio: "inherit", shell: PLATFORM === "win32", env });
  if (result.status !== 0) {
    throw new Error(`${label} → exit ${result.status}`);
  }
}

function setVersion(pkgDir: string, name: string): void {
  const path = join(pkgDir, "package.json");
  const pkg = JSON.parse(readFileSync(path, "utf-8"));
  pkg.version = VERSION;
  for (const field of ["dependencies", "optionalDependencies", "peerDependencies"]) {
    for (const dep of Object.keys(pkg[field] ?? {})) {
      if (dep.startsWith("@flowy-agent-store/")) pkg[field][dep] = VERSION;
    }
  }
  writeFileSync(path, `${JSON.stringify(pkg, null, 2)}\n`);
  console.log(`version ${name} → ${VERSION}`);
}

// Publish order matters: every package pins the ones before it (npm needs them
// on the registry first), so this list *is* the dependency order.
const PACKAGES = ["protocol", "client", "runtime-node", "sdk"] as const;
const BUILD_PACKAGES = new Set(["protocol", "client", "sdk"]);

// 1. Lockstep version, all four.
for (const name of PACKAGES) setVersion(join(PACKAGES_DIR, name), name);

// 2. Build the packages that have a build step.
for (const name of PACKAGES) {
  if (BUILD_PACKAGES.has(name)) run("bun", ["run", "build"], join(PACKAGES_DIR, name));
}

// 3. Sanity: the packed SDK must start its host and answer a roundtrip.
if (!DRY_RUN) run("bun", ["scripts/verify-published-sdk.ts"], WEB_ROOT);

// 4. Publish (pack first so a tarball failure costs nothing).
for (const name of PACKAGES) {
  const publishArgs = ["publish", "--access", "public", "--registry", REGISTRY, "--tag", TAG];
  if (DRY_RUN) publishArgs.push("--dry-run");
  run("npm", publishArgs, join(PACKAGES_DIR, name));
  console.log(`✓ ${DRY_RUN ? "packed" : "published"} @flowy-agent-store/${name}@${VERSION} (tag=${TAG})`);
}
console.log(`\nALL ${DRY_RUN ? "PACKED (dry-run, nothing uploaded)" : "PUBLISHED"} version=${VERSION} tag=${TAG}`);
