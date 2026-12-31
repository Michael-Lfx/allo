#!/usr/bin/env bun
/**
 * Fail-closed Cargo workspace DAG planner for `.github/workflows/flowy18-ui.yml`.
 *
 * Computes affected crate subsets across the Flowy 1.8 workspace using live
 * `cargo metadata --no-deps` (normal + build + dev dependency edges) plus
 * verified non-Cargo cross-crate file couplings. Any unknown event, empty diff,
 * git failure, manifest/lockfile/workflow/config/self edit, or unmapped path
 * fails closed to `full_matrix=true` (all workspace crates).
 *
 * Usage:
 *   bun flowy18_wip/scripts/ci-dag-plan.mjs              # plan & write $GITHUB_OUTPUT
 *   bun flowy18_wip/scripts/ci-dag-plan.mjs --self-test  # run contract assertions
 */
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const SAFE_CRATE_RE = /^flowy-[a-z0-9-]+$/;
const ZERO_SHA_RE = /^0+$/;

export const JOB_PARTITIONS = Object.freeze({
  linuxCoreNonAuto: [
    "flowy-core",
    "flowy-pa-harness",
    "flowy-agent-store",
    "flowy-memory",
    "flowy-net",
    "flowy-auth",
    "flowy-obs",
    "flowy-ota",
    "flowy-runtime",
    "flowy-skills",
    "flowy-creation",
    "flowy-creation-tools",
    "flowy-media-gateway",
    "flowy-production",
    "flowy-media-jobs",
    "flowy-media-compose",
    "flowy-vimax",
    "flowy-vimax-flowy",
    "flowy-clip-jobs",
    "flowy-tv",
    "flowy-video-player",
    "flowy-mcp",
    "flowy-local-engine",
    "flowy-agent-core",
    "flowy-agent",
    "flowy-studio-ports",
  ],
  linuxCoreLibClippy: ["flowy-agent", "flowy-studio-ports"],
  linuxUi: [
    "flowy-ui",
    "flowy-pa-client",
    "flowy-i18n",
    "flowy-shell",
    "flowy-library",
    "flowy-composer",
    "flowy-board",
    "flowy-manuscript",
    "flowy-create",
    "flowy-studio",
    "flowy-app",
  ],
  sandbox: ["flowy-agent-core"],
  windowsCoreNonAgent: [
    "flowy-core",
    "flowy-pa-harness",
    "flowy-agent-store",
    "flowy-memory",
    "flowy-net",
    "flowy-auth",
    "flowy-obs",
    "flowy-ota",
    "flowy-runtime",
    "flowy-skills",
    "flowy-creation",
    "flowy-creation-tools",
    "flowy-media-gateway",
    "flowy-production",
    "flowy-media-jobs",
    "flowy-media-compose",
    "flowy-vimax",
    "flowy-vimax-flowy",
    "flowy-clip-jobs",
    "flowy-tv",
    "flowy-video-player",
    "flowy-studio-ports",
    "flowy-agent-core",
    "flowy-mcp",
    "flowy-local-engine",
  ],
  windowsCore: [
    "flowy-core",
    "flowy-pa-harness",
    "flowy-agent-store",
    "flowy-memory",
    "flowy-net",
    "flowy-auth",
    "flowy-obs",
    "flowy-ota",
    "flowy-runtime",
    "flowy-skills",
    "flowy-creation",
    "flowy-creation-tools",
    "flowy-media-gateway",
    "flowy-production",
    "flowy-media-jobs",
    "flowy-media-compose",
    "flowy-vimax",
    "flowy-vimax-flowy",
    "flowy-clip-jobs",
    "flowy-tv",
    "flowy-video-player",
    "flowy-studio-ports",
    "flowy-agent-core",
    "flowy-mcp",
    "flowy-local-engine",
    "flowy-agent",
  ],
  windowsUiFoundationNonAuto: [
    "flowy-ui",
    "flowy-pa-client",
    "flowy-i18n",
    "flowy-shell",
    "flowy-library",
    "flowy-composer",
    "flowy-board",
    "flowy-manuscript",
    "flowy-create",
  ],
  windowsUiFoundation: [
    "flowy-ui",
    "flowy-pa-client",
    "flowy-i18n",
    "flowy-automation",
    "flowy-shell",
    "flowy-library",
    "flowy-composer",
    "flowy-board",
    "flowy-manuscript",
    "flowy-create",
  ],
  windowsUiApp: ["flowy-studio", "flowy-app", "flowy-desktop"],
});

/**
 * Verified non-Cargo cross-crate/workspace file couplings discovered via
 * include_str!/include_bytes!/build.rs/CARGO_MANIFEST_DIR audit.
 */
export const EXTRA_PATH_COUPLINGS = Object.freeze([
  {
    prefix: "flowy18_wip/crates/flowy-studio/examples/fixtures/",
    crates: ["flowy-studio", "flowy-library", "flowy-agent", "flowy-app"],
  },
  {
    prefix: "flowy18_wip/crates/flowy-agent/tests/fixtures/web_tools/",
    crates: ["flowy-agent", "flowy-mcp"],
  },
  {
    prefix: "flowy18_wip/brands/",
    crates: ["flowy-app", "flowy-desktop"],
  },
]);

const FAIL_CLOSED_PATTERNS = [
  /(?:^|\/)Cargo\.toml$/,
  /(?:^|\/)Cargo\.lock$/,
  /^\.github\/workflows\//,
  /^\.cargo\//,
  /^scripts\/ci-apt-install\.mjs$/,
  /^scripts\/ci-use-crates-io\.mjs$/,
  /^flowy18_wip\/patches\//,
  /^flowy18_wip\/\.config\//,
  /^flowy18_wip\/(?:clippy\.toml|rust-toolchain\.toml)$/,
  /^flowy18_wip\/scripts\/ci-dag-plan\.mjs$/,
  /^flowy18_wip\/scripts\/dx-capture-wrapper\//,
];

const NON_RUST_ALLOWLIST_PATTERNS = [
  /^flowy18_wip\/docs\//,
  /^flowy18_wip\/[^/]+\.md$/,
  /^flowy18_wip\/scripts\/(?:lib\/)?[^/]+\.mjs$/,
];

export function assertSafeCrateName(name) {
  if (typeof name !== "string" || !SAFE_CRATE_RE.test(name)) {
    throw new Error(`unsafe or invalid Flowy crate name: ${JSON.stringify(name)}`);
  }
  return name;
}

export function allPartitionedCrates() {
  return new Set([
    ...JOB_PARTITIONS.windowsCore,
    ...JOB_PARTITIONS.windowsUiFoundation,
    ...JOB_PARTITIONS.windowsUiApp,
  ]);
}

export function allLinuxPartitionedCrates() {
  return new Set([
    ...JOB_PARTITIONS.linuxCoreNonAuto,
    "flowy-automation",
    ...JOB_PARTITIONS.linuxUi,
    "flowy-desktop",
  ]);
}

/**
 * Parse `cargo metadata --format-version 1 --no-deps` JSON into workspace crate
 * list and reverse dependency map (including normal, build, and dev edges).
 */
export function parseCargoMetadataDag(metadata) {
  const memberIds = new Set(metadata?.workspace_members ?? []);
  const pkgs = (metadata?.packages ?? []).filter((pkg) => memberIds.has(pkg.id));
  const crates = pkgs.map((pkg) => assertSafeCrateName(pkg.name)).sort();
  const crateSet = new Set(crates);
  const reverseDeps = new Map(crates.map((name) => [name, new Set()]));
  const manifestPaths = new Map();

  for (const pkg of pkgs) {
    if (typeof pkg.manifest_path === "string" && pkg.manifest_path.length > 0) {
      manifestPaths.set(pkg.name, pkg.manifest_path);
    }
    for (const dep of pkg.dependencies ?? []) {
      if (crateSet.has(dep.name)) {
        reverseDeps.get(dep.name).add(pkg.name);
      }
    }
  }
  const workspaceRoot =
    typeof metadata?.workspace_root === "string" && metadata.workspace_root.length > 0
      ? metadata.workspace_root
      : null;
  return { crates, crateSet, reverseDeps, manifestPaths, workspaceRoot };
}

export function loadWorkspaceDag(manifestPath) {
  const raw = execFileSync(
    "cargo",
    ["metadata", "--manifest-path", manifestPath, "--format-version", "1", "--no-deps"],
    { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
  );
  return parseCargoMetadataDag(JSON.parse(raw));
}

export function reverseClosure(seeds, reverseDeps) {
  const visited = new Set();
  const queue = [];
  for (const seed of seeds) {
    assertSafeCrateName(seed);
    if (!visited.has(seed)) {
      visited.add(seed);
      queue.push(seed);
    }
  }
  while (queue.length > 0) {
    const current = queue.shift();
    for (const dependent of reverseDeps.get(current) ?? []) {
      if (!visited.has(dependent)) {
        visited.add(dependent);
        queue.push(dependent);
      }
    }
  }
  return visited;
}

function isNonRustContractOnly(path) {
  if (path === "flowy18_wip/scripts/ci-dag-plan.mjs") {
    return false;
  }
  return NON_RUST_ALLOWLIST_PATTERNS.some((pattern) => pattern.test(path));
}

function isFailClosedPath(path) {
  return FAIL_CLOSED_PATTERNS.some((pattern) => pattern.test(path));
}

function partitionsMatchWorkspace(crateSet) {
  const winUnion = [
    ...JOB_PARTITIONS.windowsCore,
    ...JOB_PARTITIONS.windowsUiFoundation,
    ...JOB_PARTITIONS.windowsUiApp,
  ];
  const linuxUnion = [
    ...JOB_PARTITIONS.linuxCoreNonAuto,
    "flowy-automation",
    ...JOB_PARTITIONS.linuxUi,
    "flowy-desktop",
  ];
  if (new Set(winUnion).size !== winUnion.length || new Set(linuxUnion).size !== linuxUnion.length) {
    return false;
  }
  if (winUnion.length !== crateSet.size || linuxUnion.length !== crateSet.size) {
    return false;
  }
  return winUnion.every((c) => crateSet.has(c)) && linuxUnion.every((c) => crateSet.has(c));
}

function selectCrates(partition, affectedSet) {
  const selected = partition.filter((crate) => affectedSet.has(crate));
  for (const crate of selected) {
    assertSafeCrateName(crate);
  }
  return selected;
}

function buildPlanOutputs(affectedSet, { fullMatrix, reason, directSeeds = [] }) {
  const linuxCoreNonAuto = selectCrates(JOB_PARTITIONS.linuxCoreNonAuto, affectedSet);
  const linuxCoreHasAuto = affectedSet.has("flowy-automation");
  const linuxCoreLibClippy = selectCrates(JOB_PARTITIONS.linuxCoreLibClippy, affectedSet);
  const linuxUi = selectCrates(JOB_PARTITIONS.linuxUi, affectedSet);
  const linuxUiCheckDesktop = fullMatrix || affectedSet.has("flowy-desktop");
  const runSandbox = fullMatrix || JOB_PARTITIONS.sandbox.some((c) => affectedSet.has(c));

  const winCoreNonAgent = selectCrates(JOB_PARTITIONS.windowsCoreNonAgent, affectedSet);
  const winCoreHasAgent = affectedSet.has("flowy-agent");
  const winCoreClippy = selectCrates(JOB_PARTITIONS.windowsCore, affectedSet);

  const winUiFoundNonAuto = selectCrates(JOB_PARTITIONS.windowsUiFoundationNonAuto, affectedSet);
  const winUiFoundHasAuto = affectedSet.has("flowy-automation");
  const winUiFoundClippy = selectCrates(JOB_PARTITIONS.windowsUiFoundation, affectedSet);

  const winUiApp = selectCrates(JOB_PARTITIONS.windowsUiApp, affectedSet);

  return {
    fullMatrix,
    reason,
    directSeeds: [...directSeeds].sort(),
    affectedCrates: [...affectedSet].sort(),
    outputs: {
      full_matrix: String(fullMatrix),
      affected_count: String(affectedSet.size),
      run_linux_core: String(fullMatrix || linuxCoreNonAuto.length > 0 || linuxCoreHasAuto),
      linux_core_non_auto_crates: linuxCoreNonAuto.join(" "),
      linux_core_has_automation: String(fullMatrix || linuxCoreHasAuto),
      linux_core_lib_clippy_crates: linuxCoreLibClippy.join(" "),
      run_linux_ui: String(fullMatrix || linuxUi.length > 0 || linuxUiCheckDesktop),
      linux_ui_crates: linuxUi.join(" "),
      linux_ui_check_desktop: String(linuxUiCheckDesktop),
      run_sandbox: String(runSandbox),
      run_windows_core: String(fullMatrix || winCoreClippy.length > 0),
      windows_core_non_agent_crates: winCoreNonAgent.join(" "),
      windows_core_has_agent: String(fullMatrix || winCoreHasAgent),
      // Inline Rust tests can live anywhere in src (e.g. Guardian in #833).
      windows_core_full_agent: String(fullMatrix || directSeeds.includes("flowy-agent")),
      windows_core_clippy_crates: winCoreClippy.join(" "),
      run_windows_ui_foundation: String(fullMatrix || winUiFoundClippy.length > 0),
      windows_ui_foundation_non_auto_crates: winUiFoundNonAuto.join(" "),
      windows_ui_foundation_has_automation: String(fullMatrix || winUiFoundHasAuto),
      windows_ui_foundation_clippy_crates: winUiFoundClippy.join(" "),
      run_windows_ui_app: String(fullMatrix || winUiApp.length > 0),
      windows_ui_app_crates: winUiApp.join(" "),
    },
  };
}

export function planFromPaths(paths, dag) {
  if (!dag || dag.crates.length === 0) {
    throw new Error("workspace DAG has zero crates");
  }
  if (!partitionsMatchWorkspace(dag.crateSet)) {
    return buildPlanOutputs(dag.crateSet, {
      fullMatrix: true,
      reason: "workspace crate list diverged from JOB_PARTITIONS; failing closed to full matrix",
    });
  }
  if (!Array.isArray(paths) || paths.length === 0) {
    return buildPlanOutputs(dag.crateSet, {
      fullMatrix: true,
      reason: "changed path set is empty or unavailable; failing closed to full matrix",
    });
  }

  const directSeeds = new Set();
  for (const rawPath of paths) {
    const path = rawPath.replaceAll("\\", "/").trim();
    if (!path) {
      continue;
    }
    if (isFailClosedPath(path)) {
      return buildPlanOutputs(dag.crateSet, {
        fullMatrix: true,
        reason: `fail-closed path touched: ${path}`,
      });
    }
    if (!path.startsWith("flowy18_wip/")) {
      // Unrelated root paths (e.g. docs/ or apps/) do not affect flowy18_wip unless matched by FAIL_CLOSED_PATTERNS above.
      continue;
    }
    if (isNonRustContractOnly(path)) {
      continue;
    }

    let matchedCoupling = false;
    for (const coupling of EXTRA_PATH_COUPLINGS) {
      if (path.startsWith(coupling.prefix)) {
        for (const crate of coupling.crates) {
          if (!dag.crateSet.has(crate)) {
            return buildPlanOutputs(dag.crateSet, {
              fullMatrix: true,
              reason: `coupling crate ${crate} missing from workspace; failing closed`,
            });
          }
          directSeeds.add(crate);
        }
        matchedCoupling = true;
      }
    }
    if (matchedCoupling) {
      continue;
    }

    if (path.startsWith("flowy18_wip/crates/")) {
      const crateName = path.slice("flowy18_wip/crates/".length).split("/", 1)[0];
      if (dag.crateSet.has(crateName)) {
        directSeeds.add(crateName);
        continue;
      }
    }

    return buildPlanOutputs(dag.crateSet, {
      fullMatrix: true,
      reason: `unmapped flowy18_wip path: ${path}`,
    });
  }

  const affected = reverseClosure(directSeeds, dag.reverseDeps);
  const reason =
    affected.size === 0
      ? "only non-Rust docs/contract scripts changed under flowy18_wip/"
      : `DAG closure of [${[...directSeeds].sort().join(", ")}] -> ${affected.size}/${dag.crates.length} crate(s)`;

  return buildPlanOutputs(affected, {
    fullMatrix: false,
    reason,
    directSeeds: [...directSeeds],
  });
}

export function changedPathsForPullRequest({ event, headSha, run }) {
  const base = event?.pull_request?.base?.sha;
  const head = event?.pull_request?.head?.sha ?? headSha;
  if (!base || ZERO_SHA_RE.test(base) || !head || ZERO_SHA_RE.test(head)) {
    return null;
  }
  try {
    const mergeBase = run(["merge-base", base, head]).trim();
    if (!mergeBase || ZERO_SHA_RE.test(mergeBase)) {
      return null;
    }
    return run(["diff", "--name-only", "--no-renames", mergeBase, head])
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0);
  } catch {
    return null;
  }
}

export function decide({ eventName, event, headSha, run, dag }) {
  if (eventName !== "pull_request") {
    return buildPlanOutputs(dag.crateSet, {
      fullMatrix: true,
      reason: `event \`${eventName || "unknown"}\` always runs full ${dag.crates.length}-crate matrix`,
    });
  }
  const paths = changedPathsForPullRequest({ event, headSha, run });
  if (paths === null) {
    return buildPlanOutputs(dag.crateSet, {
      fullMatrix: true,
      reason: "cannot determine pull_request diff range; failing closed to full matrix",
    });
  }
  return planFromPaths(paths, dag);
}

function defaultGitRun(args) {
  return execFileSync("git", ["-c", "core.quotepath=false", ...args], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
  });
}

function readEventPayload() {
  const path = process.env.GITHUB_EVENT_PATH;
  if (!path) {
    return null;
  }
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch {
    return null;
  }
}

export function selfTest(manifestPath) {
  let count = 0;
  const check = (fn) => {
    fn();
    count += 1;
  };

  const dag = loadWorkspaceDag(manifestPath);
  const BASE = "a".repeat(40);
  const HEAD = "b".repeat(40);
  const MERGE_BASE = "c".repeat(40);
  const prEvent = { pull_request: { base: { sha: BASE }, head: { sha: HEAD } } };
  const fakeGit = (files) => (args) =>
    args[0] === "merge-base" ? `${MERGE_BASE}\n` : `${files.join("\n")}\n`;
  const throwingGit = () => {
    throw new Error("git failed");
  };

  // 1. Live workspace sanity: exact crate count and aligned partitions
  const workspaceSize = 39;
  check(() => assert.equal(dag.crates.length, workspaceSize, "unexpected workspace crate count"));
  check(() => assert.equal(dag.manifestPaths.size, workspaceSize, "unexpected member manifest count"));
  check(() => assert.ok(dag.workspaceRoot && dag.manifestPaths.get("flowy-core")?.endsWith("Cargo.toml")));
  check(() => assert.equal(partitionsMatchWorkspace(dag.crateSet), true, "JOB_PARTITIONS must match workspace"));

  // 2. Non-PR events ALWAYS run full matrix
  for (const eventName of ["push", "workflow_dispatch", "schedule", ""]) {
    check(() => {
      const r = decide({ eventName, event: {}, headSha: HEAD, run: fakeGit(["flowy18_wip/DESIGN.md"]), dag });
      assert.equal(r.fullMatrix, true, `${eventName} must force full_matrix`);
      assert.equal(r.affectedCrates.length, workspaceSize);
      assert.equal(r.outputs.run_sandbox, "true");
    });
  }

  // 3. Fail-closed PR edge cases (empty diff, missing/zero SHAs, git error)
  check(() => assert.equal(decide({ eventName: "pull_request", event: prEvent, headSha: HEAD, run: fakeGit([]), dag }).fullMatrix, true));
  check(() => assert.equal(decide({ eventName: "pull_request", event: { pull_request: { base: { sha: "0".repeat(40) }, head: { sha: HEAD } } }, headSha: HEAD, run: fakeGit(["flowy18_wip/DESIGN.md"]), dag }).fullMatrix, true));
  check(() => assert.equal(decide({ eventName: "pull_request", event: prEvent, headSha: HEAD, run: throwingGit, dag }).fullMatrix, true));

  // 4. Fail-closed paths (manifests, lockfile, workflows, .cargo, patches, .config, self, dx-capture-wrapper, unmapped)
  for (const badPath of [
    "flowy18_wip/Cargo.toml",
    "flowy18_wip/crates/flowy-ui/Cargo.toml",
    "flowy18_wip/Cargo.lock",
    ".github/workflows/flowy18-ui.yml",
    ".cargo/config.toml",
    "scripts/ci-apt-install.mjs",
    "scripts/ci-use-crates-io.mjs",
    "flowy18_wip/patches/accesskit_windows/Cargo.toml",
    "flowy18_wip/.config/nextest.toml",
    "flowy18_wip/clippy.toml",
    "flowy18_wip/rust-toolchain.toml",
    "flowy18_wip/scripts/ci-dag-plan.mjs",
    "flowy18_wip/scripts/dx-capture-wrapper/src/main.rs",
    "flowy18_wip/scripts/dev-hotpatch.ps1",
    "flowy18_wip/unknown-root-file.txt",
  ]) {
    check(() => {
      const r = planFromPaths([badPath], dag);
      assert.equal(r.fullMatrix, true, `${badPath} must fail closed`);
      assert.equal(r.affectedCrates.length, workspaceSize);
    });
  }

  // 4b. Mixed PR touching CI helper scripts + flowy18 docs must fail closed
  for (const helperScript of ["scripts/ci-apt-install.mjs", "scripts/ci-use-crates-io.mjs"]) {
    check(() => {
      const r = planFromPaths([helperScript, "flowy18_wip/DESIGN.md"], dag);
      assert.equal(r.fullMatrix, true, `${helperScript} + docs must fail closed`);
      assert.equal(r.outputs.run_linux_ui, "true");
    });
  }

  // 5. Unpartitioned workspace crate fails closed
  check(() => {
    const mutatedDag = {
      crates: [...dag.crates, "flowy-new-orphan"],
      crateSet: new Set([...dag.crates, "flowy-new-orphan"]),
      reverseDeps: new Map([...dag.reverseDeps, ["flowy-new-orphan", new Set()]]),
    };
    const r = planFromPaths(["flowy18_wip/crates/flowy-studio/src/lib.rs"], mutatedDag);
    assert.equal(r.fullMatrix, true, "unpartitioned workspace crate must fail closed");
  });

  // 6. Policy C non-Rust allowlist (docs + non-DAG contract scripts -> 0/22)
  check(() => {
    const r = planFromPaths(
      ["flowy18_wip/DESIGN.md", "flowy18_wip/docs/conventions.md", "flowy18_wip/scripts/check-ui-contracts.mjs", "flowy18_wip/scripts/lib/rust-scan.mjs"],
      dag,
    );
    assert.equal(r.fullMatrix, false);
    assert.equal(r.affectedCrates.length, 0);
    assert.equal(r.outputs.run_linux_core, "false");
    assert.equal(r.outputs.run_linux_ui, "false");
    assert.equal(r.outputs.run_sandbox, "false");
    assert.equal(r.outputs.run_windows_core, "false");
    assert.equal(r.outputs.run_windows_ui_foundation, "false");
    assert.equal(r.outputs.run_windows_ui_app, "false");
  });

  // 7. Single-crate UI PR (flowy-studio -> 3/22, skips 5 of 6 other Rust jobs)
  check(() => {
    const r = decide({
      eventName: "pull_request",
      event: prEvent,
      headSha: HEAD,
      run: fakeGit(["flowy18_wip/crates/flowy-studio/src/panel/submit.rs"]),
      dag,
    });
    assert.equal(r.fullMatrix, false);
    assert.deepEqual(r.affectedCrates, ["flowy-app", "flowy-desktop", "flowy-studio"]);
    assert.equal(r.outputs.run_linux_core, "false");
    assert.equal(r.outputs.run_linux_ui, "true");
    assert.equal(r.outputs.linux_ui_crates, "flowy-studio flowy-app");
    assert.equal(r.outputs.run_sandbox, "false");
    assert.equal(r.outputs.run_windows_core, "false");
    assert.equal(r.outputs.run_windows_ui_foundation, "false");
    assert.equal(r.outputs.run_windows_ui_app, "true");
    assert.equal(r.outputs.windows_ui_app_crates, "flowy-studio flowy-app flowy-desktop");
  });

  // A PA-only change must select tests and all-targets Clippy on both platforms.
  check(() => {
    const r = planFromPaths(["flowy18_wip/crates/flowy-pa-harness/src/lib.rs"], dag);
    assert.equal(r.fullMatrix, false);
    assert.deepEqual(r.directSeeds, ["flowy-pa-harness"]);
    assert.equal(r.outputs.run_linux_core, "true");
    assert.equal(r.outputs.run_windows_core, "true");
    assert.ok(r.outputs.linux_core_non_auto_crates.split(" ").includes("flowy-pa-harness"));
    assert.ok(r.outputs.windows_core_non_agent_crates.split(" ").includes("flowy-pa-harness"));
    assert.ok(r.outputs.windows_core_clippy_crates.split(" ").includes("flowy-pa-harness"));
  });

  check(() => {
    const r = planFromPaths(["flowy18_wip/crates/flowy-pa-client/src/window.rs"], dag);
    assert.deepEqual(r.directSeeds, ["flowy-pa-client"]);
    assert.equal(r.fullMatrix, false);
    for (const group of ["linux_ui_crates", "windows_ui_foundation_non_auto_crates", "windows_ui_foundation_clippy_crates"]) {
      assert.ok(r.outputs[group].split(" ").includes("flowy-pa-client"));
    }
  });

  // 8. Sandbox gating (flowy-agent-core IN vs OUT of R*(S))
  check(() => {
    const rAgent = planFromPaths(["flowy18_wip/crates/flowy-agent/src/lib.rs"], dag);
    assert.equal(rAgent.fullMatrix, false);
    assert.equal(rAgent.affectedCrates.length, 7);
    assert.equal(rAgent.affectedCrates.includes("flowy-library"), false);
    assert.equal(rAgent.outputs.run_sandbox, "false");
    assert.equal(rAgent.outputs.windows_core_has_agent, "true");
    assert.equal(rAgent.outputs.windows_core_full_agent, "true");
    for (const path of ["src/handle/guardian.rs", "tests/new_integration.rs"]) {
      const pr = decide({
        eventName: "pull_request",
        event: prEvent,
        headSha: HEAD,
        run: fakeGit([`flowy18_wip/crates/flowy-agent/${path}`]),
        dag,
      });
      assert.equal(pr.fullMatrix, false);
      assert.deepEqual(pr.outputs, rAgent.outputs);
    }

    const rMemory = planFromPaths(["flowy18_wip/crates/flowy-memory/src/lib.rs"], dag);
    assert.equal(rMemory.fullMatrix, false);
    assert.equal(rMemory.affectedCrates.length, 8);
    for (const pkg of ["flowy-memory", "flowy-agent", "flowy-composer", "flowy-studio", "flowy-app", "flowy-desktop"]) {
      assert.ok(rMemory.affectedCrates.includes(pkg), `flowy-memory edit must select ${pkg}`);
    }
    assert.equal(rMemory.affectedCrates.includes("flowy-agent-store"), false);
    assert.equal(rMemory.affectedCrates.includes("flowy-agent-core"), false);
    assert.equal(rMemory.outputs.run_sandbox, "false");
    assert.equal(rMemory.outputs.run_linux_core, "true");
    assert.equal(rMemory.outputs.run_windows_core, "true");
    assert.equal(rMemory.outputs.windows_core_has_agent, "true");
    assert.equal(rMemory.outputs.windows_core_full_agent, "false");
    assert.ok(rMemory.outputs.linux_core_non_auto_crates.split(" ").includes("flowy-memory"));
    assert.ok(rMemory.outputs.windows_core_non_agent_crates.split(" ").includes("flowy-memory"));
    assert.ok(rMemory.outputs.windows_core_clippy_crates.split(" ").includes("flowy-memory"));

    const rCore = planFromPaths(["flowy18_wip/crates/flowy-agent-core/src/lib.rs"], dag);
    assert.equal(rCore.fullMatrix, false);
    assert.equal(rCore.affectedCrates.length, 10);
    assert.equal(rCore.outputs.run_sandbox, "true");
  });

  // 9. All 3 verified non-Cargo cross-crate/workspace couplings
  check(() => {
    const rStudioFix = planFromPaths(["flowy18_wip/crates/flowy-studio/examples/fixtures/preview/sample.pdf"], dag);
    assert.equal(rStudioFix.fullMatrix, false);
    assert.ok(rStudioFix.affectedCrates.includes("flowy-library"), "studio fixture must pull upstream flowy-library");
    assert.ok(rStudioFix.affectedCrates.includes("flowy-agent"), "studio fixture must pull upstream flowy-agent");
    assert.ok(rStudioFix.affectedCrates.includes("flowy-app"));
    assert.ok(rStudioFix.affectedCrates.includes("flowy-studio"));
  });
  check(() => {
    const rAgentFix = planFromPaths(["flowy18_wip/crates/flowy-agent/tests/fixtures/web_tools/parallel/tools_list.json"], dag);
    assert.equal(rAgentFix.fullMatrix, false);
    assert.ok(rAgentFix.affectedCrates.includes("flowy-mcp"), "agent web_tools fixture must pull upstream flowy-mcp");
    assert.ok(rAgentFix.affectedCrates.includes("flowy-agent"));
  });
  check(() => {
    const rBrands = planFromPaths(["flowy18_wip/brands/flowy/brand.toml"], dag);
    assert.equal(rBrands.fullMatrix, false);
    assert.deepEqual(rBrands.affectedCrates, ["flowy-app", "flowy-desktop"]);
  });

  // 10. Dev-dependency reverse propagation & manifest_path preservation (synthetic metadata)
  check(() => {
    const synthetic = parseCargoMetadataDag({
      workspace_root: "/ws",
      workspace_members: ["id-a", "id-b"],
      packages: [
        { id: "id-a", name: "flowy-a", dependencies: [] },
        {
          id: "id-b",
          name: "flowy-b",
          manifest_path: "/ws/crates/custom-dir/Cargo.toml",
          dependencies: [{ name: "flowy-a", kind: "dev" }],
        },
      ],
    });
    assert.deepEqual([...reverseClosure(["flowy-a"], synthetic.reverseDeps)].sort(), ["flowy-a", "flowy-b"]);
    assert.equal(synthetic.workspaceRoot, "/ws");
    assert.equal(synthetic.manifestPaths.has("flowy-a"), false);
    assert.equal(synthetic.manifestPaths.get("flowy-b"), "/ws/crates/custom-dir/Cargo.toml");
  });

  // 10b. Locale JSON and flowy-i18n Rust edits always select flowy-i18n in linux_ui_crates
  for (const i18nPath of ["flowy18_wip/crates/flowy-i18n/locales/en.json", "flowy18_wip/crates/flowy-i18n/src/lib.rs"]) {
    check(() => {
      const r = planFromPaths([i18nPath], dag);
      assert.equal(r.fullMatrix, false);
      assert.equal(r.outputs.run_linux_ui, "true");
      assert.ok(r.outputs.linux_ui_crates.split(" ").includes("flowy-i18n"), `${i18nPath} must include flowy-i18n`);
    });
  }

  // 11. Crate name injection defense & desktop-only Linux check
  check(() => assert.throws(() => assertSafeCrateName("flowy-ui; rm -rf /"), /unsafe or invalid/));
  check(() => assert.throws(() => assertSafeCrateName("$(whoami)"), /unsafe or invalid/));
  check(() => {
    const rDesktop = planFromPaths(["flowy18_wip/crates/flowy-desktop/src/main.rs"], dag);
    assert.equal(rDesktop.fullMatrix, false);
    assert.equal(rDesktop.outputs.run_linux_ui, "true");
    assert.equal(rDesktop.outputs.linux_ui_crates, "");
    assert.equal(rDesktop.outputs.linux_ui_check_desktop, "true");
  });

  console.log(`Flowy 1.8 CI DAG planner: ${count} contract assertions passed`);
}

function main() {
  const scriptDir = dirname(fileURLToPath(import.meta.url));
  const manifestPath = resolve(scriptDir, "..", "Cargo.toml");

  if (process.argv.includes("--self-test")) {
    selfTest(manifestPath);
    return;
  }

  const dag = loadWorkspaceDag(manifestPath);
  const plan = decide({
    eventName: process.env.GITHUB_EVENT_NAME ?? "",
    event: readEventPayload(),
    headSha: process.env.GITHUB_SHA ?? "",
    run: defaultGitRun,
    dag,
  });

  const outputPath = process.env.GITHUB_OUTPUT;
  const outputLines = Object.entries(plan.outputs).map(([k, v]) => `${k}=${v}`);
  if (outputPath) {
    appendFileSync(outputPath, `${outputLines.join("\n")}\n`);
  }

  const summaryPath = process.env.GITHUB_STEP_SUMMARY;
  if (summaryPath) {
    const md = [
      "## Flowy 1.8 CI DAG Plan",
      "",
      `- **Mode**: \`${plan.fullMatrix ? "full_matrix" : "dag_pruned"}\` (${plan.affectedCrates.length}/${dag.crates.length} crates)`,
      `- **Reason**: ${plan.reason}`,
      `- **Jobs**: linux-core=\`${plan.outputs.run_linux_core}\`, linux-ui=\`${plan.outputs.run_linux_ui}\`, sandbox=\`${plan.outputs.run_sandbox}\`, win-core=\`${plan.outputs.run_windows_core}\`, win-ui-foundation=\`${plan.outputs.run_windows_ui_foundation}\`, win-ui-app=\`${plan.outputs.run_windows_ui_app}\``,
      "",
    ].join("\n");
    appendFileSync(summaryPath, md);
  }

  console.log(`ci-dag-plan: ${plan.reason}`);
  for (const line of outputLines) {
    console.log(`  ${line}`);
  }
}

const scriptPath = fileURLToPath(import.meta.url);
const invokedPath = process.argv[1] ? resolve(process.argv[1]) : "";
const isDirectRun =
  Boolean(import.meta.main) ||
  (Boolean(invokedPath) &&
    (process.platform === "win32"
      ? invokedPath.toLowerCase() === scriptPath.toLowerCase()
      : invokedPath === scriptPath));
if (isDirectRun) {
  main();
}
