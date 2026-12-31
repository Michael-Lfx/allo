# Workflows

Three workflows live here:

| Workflow | Trigger | Purpose |
| --- | --- | --- |
| `ci.yml` | every pull request, every push to `main` | compile every crate + test target, run the repo gates that are green; documentation-only changes skip the two Rust jobs, and `flowy18_wip/**` + `flowy18-ui.yml`-only changes skip root Rust and `repo-gates` |
| `flowy18-ui.yml` | pull requests & `main` pushes touching `flowy18_wip/**`, `.github/workflows/flowy18-ui.yml`, `.cargo/config.toml`, `scripts/ci-apt-install.mjs`, or `scripts/ci-use-crates-io.mjs` | run fast fail-closed `cargo metadata` DAG planning (`dag-plan`) in parallel with source/docs/scroll contracts and `rustfmt` (`source-contracts`), followed by Linux-first cross-platform core (`linux-core-agent`, 12 crates) and headless GPUI UI (`linux-ui-headless`, 8 crates via `cargo nextest`) tests + clippy, gated Linux/macOS sandbox integration (`flowy-agent-core`), three parallel Windows jobs (`windows-core-agent` + `windows-ui-foundation` + `windows-ui-app`, 100% full 21-crate coverage on `main`/`workflow_dispatch`/fail-closed PRs and DAG-scoped Windows clippy + Windows-platform tests on PRs), and two-wave post-merge `main` cache pruning (`cache-gc-unix` + `cache-gc`) |
| `release-modelscope.yml` | tag `vX.Y.Z` / `unibuddy-vX.Y.Z` / `peladnclaw-vX.Y.Z` (or `workflow_dispatch`) | publish the selected product's per-OS OTA channels |

## Workflow change policy

Workflow changes are allowed when CI or release behavior requires them. Extend
an existing workflow where practical instead of duplicating its jobs. A PR that
changes triggers, permissions, environments, secrets, signing, or publication
must describe those changes explicitly, retain least-privilege permissions and
required gates, run the affected local scripts, and update this file plus the
relevant release documentation. Adding, deleting, or renaming a workflow needs
an explicit rationale and owner review.

## PR CI (`ci.yml`)

Four jobs on `ubuntu-24.04`. `changes` runs first and only decides whether the
Rust jobs are needed; the other three use the same toolchain setup the release
workflow uses (`oven-sh/setup-bun`, `dtolnay/rust-toolchain`, `Swatinem/rust-cache`,
`bun scripts/ci-use-crates-io.mjs`, `bun scripts/ci-apt-install.mjs`,
`bun install --frozen-lockfile`):

- **Linux APT isolation (`scripts/ci-apt-install.mjs`)** — shared by `ci.yml`,
  `flowy18-ui.yml` (`linux-ui-headless` and `linux-sandbox`, invoked directly via preinstalled `node`
  without `setup-bun`), and `release-modelscope.yml`. Checks `dpkg-query` first so jobs whose tools
  are already preinstalled on `ubuntu-24.04` (such as `repo-gates`'s
  `squashfs-tools` and `7zip`) skip APT network calls while still verifying the
  required binaries on `PATH`. When packages are missing, it builds a temporary
  Ubuntu-only APT source config (excluding unrelated runner third-party repos
  like `packages.microsoft.com` that intermittently return `403 Forbidden`) and
  runs fail-closed retries (never `--fix-missing`).

- **changes** — `bun scripts/ci-changed-paths.mjs` decides `docs_only`,
  `flowy18_only`, and `rust_needed`, running its own contract assertions
  (`--self-test`) first. It is deliberately the cheapest job here: `fetch-depth: 0`
  (the payload's base and head commits must exist locally for `git merge-base`)
  together with `sparse-checkout: scripts`, which keeps it off the 111 MiB /
  6508-file working tree. Do not add `filter` alongside `sparse-checkout`:
  `actions/checkout` treats the two as alternatives and `filter` wins, which
  silently pulls the whole tree. See § Docs-only changes.
- **rust-compile** — `cargo check --workspace --tests --locked`. Compiles every
  crate *and* every test target; it does not run them. A cold run is slow (the
  workspace includes the vendored sherpa/onnx build scripts), which is what the
  cache (`save-if: ${{ github.ref == 'refs/heads/main' }}` on both `rust-compile`
  and `tests` so PRs/failed builds never pollute the 10 GiB repo cache budget)
  and the 120-minute timeout are for. Skipped only when
  `rust_needed == 'false'` (all changed paths are docs or Flowy 1.8 UI).
- **repo-gates** — the gates that are green today, one per line so a failure
  names the offender: `check:i18n`, `check:theme`, `check:icons`,
  `check:codemirror-runtime`, `check:error-surface-contract`,
  `check:support-surface-contract`, `check:windows-console-hide`,
  `check:process-runtime-boundary`, `check:browser-platform-boundary`,
  `check:market`, `check:fingerprint`, `check:release-product-profiles`,
  `check:release-voice-preparation`, `bun test scripts/ci-apt-install.test.mjs`,
  `bun test scripts/ci-use-crates-io.test.mjs`,
  `bun test scripts/is-direct-run.test.mjs`,
  `bun test scripts/pre-push-flowy18.test.mjs`,
  `bun test scripts/verify-voice-release-package.test.mjs`,
  `bun run help --check`, plus `typecheck:auth` + `test:auth`. Skipped only when
  `flowy18_only == 'true'` (every changed path is under `flowy18_wip/` or
  `.github/workflows/flowy18-ui.yml`); runs on docs-only and mixed docs +
  `flowy18_wip/` changes because `check:fingerprint` reads `docs/agent-store/`.
- **tests** — actually *runs* six fast, deterministic suites:
  `cargo test -p nomi-agent --lib`, `cargo test -p nomifun-conversation --lib`,
  `cargo test -p nomifun-api-types --lib`, `cargo test -p nomifun-audio --lib`,
  `cargo test -p voice-companion --lib`, and
  `cargo test -p voice-companion --features voice-skeleton --test voice_streaming`.
  This is the job that catches "compiles but the assertion is stale", which
  `rust-compile` structurally cannot. Widen it as additional workspace suites
  become trustworthy enough to gate. Skipped only when `rust_needed == 'false'`.

### Docs-only and Flowy 1.8 UI-only changes

A change is documentation-only when **every** changed path matches one of four
patterns (`DOC_PATH_PATTERNS` in `scripts/ci-changed-paths.mjs`):

| Pattern | Covers |
| --- | --- |
| `docs/` | the whole docs tree, markdown and assets |
| `<name>.md` at the repository root | `README.md`, `AGENTS.md`, `CHANGELOG.md`, … |
| `.github/<name>.md` | `pull_request_template.md`, `copilot-instructions.md` |
| `.github/workflows/README.md` | workflow documentation (never `.github/workflows/*.yml`) |

A change is Flowy 1.8 UI-only (`flowy18_only=true`) when **every** changed path
matches `FLOWY18_ONLY_PATTERNS`:

| Pattern | Covers |
| --- | --- |
| `flowy18_wip/` | the independent Flowy 1.8 GPUI workspace |
| `.github/workflows/flowy18-ui.yml` | the Flowy 1.8 CI workflow |

When every changed path matches `DOC_PATH_PATTERNS`, `rust_needed=false` and
`repo-gates` still runs (`check:fingerprint` reads `docs/agent-store/`). When
every changed path matches `FLOWY18_ONLY_PATTERNS`, `rust_needed=false` and
`flowy18_only=true`, so `rust-compile`, `tests`, and `repo-gates` are all
skipped in `ci.yml` while `flowy18-ui.yml` gates the PR. When a PR mixes `docs/`
and `flowy18_wip/` (without touching root code/workflows/scripts),
`rust_needed=false` and `flowy18_only=false`, so root Rust jobs skip while
`repo-gates` still runs.

**The allowlist is by prefix, never by extension, and that is the whole point.**
Markdown is compiled into Rust in this repository — `include_str!` pulls in
`crates/agent/nomi-agent/src/goal/templates/` (`goal/runtime.rs`,
`horizon/delta.rs`), `crates/agent/nomi-vimax/skills/builtin/`
(`skills/builtin.rs`) and `crates/backend/nomifun-learning/assets/tutorial/`
(`tutorial.rs`). A rule of "any `.md` is documentation" would skip
`cargo test -p nomi-agent --lib` — the one suite that covers those templates —
for the pull request that edits them. Extending the list to `ui/` or
`apps/` markdown is a deliberate non-goal: a missing entry costs one unnecessary
Rust run, an extra entry costs a gate.

Two further properties, both about never skipping silently:

- **Every unknown runs the Rust jobs and `repo-gates`.** An empty change set, an
  unrecognised event, an all-zero `before` (a branch is created), and a failing
  `git` all decide `docs_only=false`, `flowy18_only=false`, `rust_needed=true`.
  So does an empty output, because the Rust condition is `!= 'false'` and the
  `repo-gates` condition is `!= 'true'`.
- **The gate is a job-level `if`, not a trigger-level `paths-ignore`.** A skipped
  job is still reported as a check run on the pull request, whereas a path filter
  makes the check never appear at all — which would leave a docs-only or
  Flowy 1.8-only pull request pending forever once `main` has required checks.
  The condition also carries `!cancelled()`, because the implicit `success()`
  would skip downstream jobs whenever the detector job fails.
- **Concurrency never cancels `push` to `main`.** Both `ci.yml` and
  `flowy18-ui.yml` set `cancel-in-progress: ${{ github.event_name == 'pull_request' }}`
  so rapid merges to `main` never abort in-flight `main` verification runs.

`git diff` runs with `--no-renames` for two reasons: with rename detection a move
from `crates/…/templates/a.md` to `docs/a.md` reports only the new path and would
be mistaken for a docs-only change, and rename detection needs blob contents,
which the sparse (blobless) checkout does not carry.

### Quarantined test

None. `nomifun-conversation --lib` used to run with one `--skip`,
`stalled_terminal_artifact_correction_withholds_enclosing_terminal`, because it was
red on `main` itself while fail-closed was not visible on the wire (issue #233).
The relay now retracts invalidated artifact receipts before the first terminal
persistence await, so the skip is gone and the crate is gated in full.

### Deliberately not wired in yet

Several `bun run check` frontend gates are not yet wired into `repo-gates` until
they are green on `main`; add each one to `repo-gates` in the same pull request
that makes it pass:

- `typecheck` (`ui/`) — full SPA. A narrow green subset is already gated as
  `typecheck:auth` + `test:auth` (email OTP login path).
- `check:motion`
- `check:button-layout-contract`
- `check:css-scope`
- `check:dead-css`
- `check:tauri-renderer-boundary`
- `check:agent-vocabulary` (Retired — no longer part of active gates)

### Known behaviours to expect

- The Rust jobs run on Linux and are green on `main`. They are the cheapest jobs
  that would have caught the Dependabot `rmcp` 1.x → 2.0 bump that landed with no
  code adaptation and left `main` uncompilable.
- The full workspace test suite (including the long `nomifun-db` targets and the
  Windows-`sh`-dependent cases) is still run locally, not here.

## Flowy 1.8 GPUI CI (`flowy18-ui.yml`)

Eleven jobs gating `flowy18_wip/**`, `.github/workflows/flowy18-ui.yml`,
`.cargo/config.toml`, `scripts/ci-apt-install.mjs`, and
`scripts/ci-use-crates-io.mjs`:

- **dag-plan (`ubuntu-24.04`)** — lightweight `fetch-depth: 0` planner using
  preinstalled `node` and preinstalled `stable` `cargo` (no `setup-bun` or
  toolchain download) to run `flowy18_wip/scripts/ci-dag-plan.mjs` (`--self-test`
  then plan) in ~8–10s, releasing downstream Rust jobs immediately without
  blocking on `source-contracts`.
- **source-contracts (`ubuntu-24.04`)** — runs in parallel with `dag-plan` and
  downstream Rust jobs; installs Bun and `rustfmt`, runs
  `bun flowy18_wip/scripts/check-fast.mjs` (covering `check-ui-contracts.mjs`,
  `check-docs-and-scroll.mjs` with 2-way crate-ledger consistency between
  `Cargo.toml` and full-matrix Windows CI steps plus `ci-dag-plan.mjs`
  `JOB_PARTITIONS` and living-doc line/section anchors, `ci-dag-plan.mjs --self-test`,
  `ci-cache-gc.mjs --self-test`, `verify-touched.mjs --self-test`, and
  `cargo fmt --check`), runs `bun scripts/check-process-runtime-boundary.mjs`,
  and verifies the active `[patch.crates-io]` manifest
  (`flowy18_wip/patches/accesskit_windows/Cargo.toml`) is present and tracked in git.
- **Fail-closed DAG planner (`flowy18_wip/scripts/ci-dag-plan.mjs`)** — builds
  the reverse-dependency closure (`normal` + `build` + `dev` edges) dynamically
  from `cargo metadata --no-deps`, plus three audited non-Cargo cross-crate file
  couplings (`crates/flowy-studio/examples/fixtures/` → `flowy-studio`,
  `flowy-library`, `flowy-agent`, `flowy-app`; `crates/flowy-agent/tests/fixtures/web_tools/`
  → `flowy-agent`, `flowy-mcp`; `brands/` → `flowy-app`, `flowy-desktop`).
  - `push` to `main`, `workflow_dispatch`, empty/unknown diffs, git errors, or
    any edit touching `Cargo.toml`, `Cargo.lock`, `.github/workflows/**`,
    `.cargo/**`, `scripts/ci-apt-install.mjs`, `scripts/ci-use-crates-io.mjs`,
    `patches/**`, `.config/**`, `clippy.toml`, `rust-toolchain.toml`,
    `ci-dag-plan.mjs` itself, `scripts/dx-capture-wrapper/**`, or any unmapped
    path always fail closed to `full_matrix=true` (all 21 crates).
  - Pure `flowy18_wip/docs/**`, `flowy18_wip/*.md`, and non-DAG contract scripts
    under `flowy18_wip/scripts/*.mjs` skip Rust jobs while still gated by
    `source-contracts`.
  - Downstream jobs gate on `!cancelled() && needs.dag-plan.outputs.<flag> != 'false'`
    so skipped jobs report clean `skipped` checks while missing outputs fail
    closed to run.
- **Tier 1 runner & cache hygiene** (all Rust jobs):
  - `CARGO_PROFILE_DEV_OPT_LEVEL=0` and `CARGO_PROFILE_DEV_DEBUG=false` unify CI
    `dev` (`clippy`) and `test` profiles without altering `flowy18_wip/Cargo.toml`
    (preserving local dev/hotpatch settings).
  - Every `Swatinem/rust-cache@v2` step hashes `flowy18_wip/Cargo.toml`,
    `flowy18_wip/patches/*/Cargo.toml`, and `flowy18_wip/patches/*/src/**` via
    `FLOWY18_WORKSPACE_MANIFEST_HASH` and sets
    `save-if: ${{ github.ref == 'refs/heads/main' }}` (no `cache-on-failure`),
    keeping PR runs read-only so the repository stays well under the 10 GiB
    cache eviction limit.
  - **Two-wave cache GC (`cache-gc-unix` + `cache-gc`, `ubuntu-24.04`, `push` or
    `workflow_dispatch` on `main` only)** — `cache-gc-unix` prunes superseded Unix caches as soon as the
    4 fast Linux/macOS jobs finish (keeping full-matrix `Cargo.toml`/`Cargo.lock`
    rotation peaks below GitHub's 10 GiB cap while Windows jobs compile), and
    `cache-gc` runs final cleanup after all 7 Rust jobs finish. Both use scoped
    least-privilege `permissions: { contents: read, actions: write }` (workflow
    default remains `contents: read`) and run
    `node flowy18_wip/scripts/ci-cache-gc.mjs --apply` to keep strictly the
    newest 1 entry per Flowy 1.8 cache prefix (never touching root
    `v0-rust-ci-linux-check-*` or `bun-*` caches).
  - All Rust jobs drop `oven-sh/setup-bun@v2` and strip the `.cargo/config.toml`
    rsproxy mirror via `node scripts/ci-use-crates-io.mjs` (fail-closed, shared
    with `ci.yml` and `release-modelscope.yml`).
  - The three Windows jobs exclude `$GITHUB_WORKSPACE`, `$CARGO_HOME` (fallback
    `~/.cargo`), and `$TEMP` from Windows Defender real-time scanning before
    checkout.
- **Linux-first cross-platform execution + Windows platform safety**:
  - **linux-core-agent (`ubuntu-24.04`)** runs `cargo nextest run` across
    affected crates in the 12 non-UI crates (serializing `flowy-automation` and
    high-contention `flowy-agent` suites via `.config/nextest.toml`), runs
    `cargo test -p flowy-agent-store --doc --locked` when `flowy-agent-store` is
    affected, runs `--all-targets` clippy on all affected crates, plus `--lib`
    clippy (without `test-support`) for `flowy-agent` and `flowy-studio-ports`.
  - **linux-ui-headless (`ubuntu-24.04`)** installs minimal GPUI build libraries
    via `scripts/ci-apt-install.mjs` (invoked under preinstalled `node`) and
    runs headless `#[gpui::test]` suites in parallel via `cargo nextest run`
    (skipping empty doc-tests while reusing the warm `test` cache) +
    `--all-targets` clippy across affected crates in the 8 cross-platform UI
    crates (`flowy-ui`, `flowy-i18n`, `flowy-shell`, `flowy-library`,
    `flowy-composer`, `flowy-board`, `flowy-studio`, `flowy-app`), plus
    `cargo check -p flowy-desktop --locked` when `flowy-desktop` is affected.
  - **linux-sandbox (`ubuntu-26.04`)** and **macos-sandbox (`macos-latest`)**
    run only when `flowy-agent-core` is in the affected closure (or on full
    matrix).
  - **windows-core-agent**, **windows-ui-foundation**, and **windows-ui-app**
    run 100% full 21-crate `cargo test` / `cargo nextest` + `--all-targets`
    clippy on `main`, `workflow_dispatch`, and fail-closed PRs
    (`full_matrix != 'false'`). On DAG-scoped PRs (`full_matrix == 'false'`),
    each affected Windows job runs `--all-targets` clippy on every affected
    crate plus 100% of audited `#[cfg(windows)]` platform tests (full suites for
    fast core/UI-foundation/`flowy-desktop` crates, `--no-tests=fail` nextest
    filterset for `flowy-agent`, and non-zero-checked filtered runs for
    `flowy-studio` and `flowy-app`).

## ModelScope platform release workflow (`release-modelscope.yml`)

`release-modelscope.yml` contains three release profiles that share the same
Windows, macOS, and Linux jobs:

- **Flowy** (`vX.Y.Z`): `allo/channels/<os>/latest.json` on ModelScope CN and
  AI, plus GitHub Releases on this repo (including `latest-{channel}.json`).
- **UniBuddy** (`unibuddy-vX.Y.Z`): `allo/unibuddy_channels/<os>/latest.json`
  on ModelScope CN and AI only. It uses UniBuddy UI/Tauri overlays and never
  publishes or consumes GitHub `releases/latest`.
- **PeladnClaw** (`peladnclaw-vX.Y.Z`): `allo/PeladnClaw_channels/<os>/latest.json`
  on ModelScope CN and AI only (details below). It uses PeladnClaw UI/Tauri
  overlays and never publishes or consumes GitHub `releases/latest`.

All three profiles store versioned artifacts under `allo/<os>/vX.Y.Z/`; product-
specific filenames keep the payloads distinct. The two ModelScope origins are:

- CN: `modelscope.cn` model `flowy2025/flowyaipc`
- AI: `modelscope.ai` model `flowy2025/flowy`

Python upload deps are installed with `uv pip`, not `pip`.

### Trigger

- Push tag `vX.Y.Z` for Flowy, `unibuddy-vX.Y.Z` for UniBuddy, or
  `peladnclaw-vX.Y.Z` for PeladnClaw, or
- `workflow_dispatch` with the same tag

Tag version must match `[workspace.package].version` on that commit.

### Pipeline shape

```
release-context
     ├─ build-ui ────────────────────────────────────────┐
     ├─ build-windows (matrix: x64 ∥ arm64) ─────────────► publish-windows ─┐
     ├─ build-macos (matrix: arm64 ∥ intel) ► merge-macos ► publish-macos ──┼─► finalize-github-release ─► release-status
     └─ build-linux ─────────────────────────────────────► publish-linux ───┘
```

- **Build jobs** use `TAURI_SIGNING_*` only and upload `dist/desktop/` as GitHub
  Artifacts. They do **not** receive ModelScope tokens. The release-context job
  resolves a fixed product profile (UI mode, Tauri config, channel overlays,
  manifest root, and GitHub publication policy) from the validated tag.
- **Publish jobs** run in the `modelscope-alpha` environment, download build
  artifacts, then for CN and AI:
  1. `--artifacts-only` (binaries + `.sig`, per-file retry / skip-existing)
  2. `--manifest-only` (`latest.json` + `channel.yml` + `history/vX.Y.Z.json`)
  3. verify that host
  For the Flowy profile only, `scripts/publish-github-ota.sh` then appends
  updater assets to a **draft** GitHub Release for the tag. UniBuddy skips these steps.
- **finalize-github-release** publishes that draft only after Windows, macOS, and
  Linux uploads succeed. GitHub immutable releases cannot accept assets after
  publication, so platform jobs must not publish the Release themselves.
- **release-status** fails unless all three publishes and the GitHub finalize
  step succeeded.

### Secrets

- `TAURI_SIGNING_PRIVATE_KEY` (+ optional password): build jobs
- `MODELSCOPE_CN_TOKEN`: CN uploads (`MODELSCOPE_TOKEN` is a CN-only fallback)
- `MODELSCOPE_AI_TOKEN`: AI uploads
- `GITHUB_TOKEN`: provided by Actions for Flowy Release upload. The workflow
  defaults to `contents: read`; the three shared publish jobs and
  `finalize-github-release` request `contents: write`, and their GitHub steps
  are gated to the Flowy profile.

### Ops

```bash
# Roll channel pointer back to a history snapshot written at publish time
bun run rollback:modelscope -- --channel windows --to-version 1.0.9

# Verify remote manifest (+ optional size check against release-metadata.json)
bun run verify:modelscope -- --channel linux --version 1.1.0 --platform linux-x86_64 --check-artifacts
bun run verify:modelscope -- --channel linux --api-host modelscope.ai --repo flowy2025/flowy --version 1.1.0 --platform linux-x86_64 --check-artifacts
```

Pinned SDK: `scripts/requirements-modelscope.txt`.

### PeladnClaw product profile

`peladnclaw-vX.Y.Z` uses the same Windows/macOS/Linux jobs and existing signing
and upload secrets. The tag version must match the root Cargo workspace version.
The workflow selects UI mode `peladnclaw`, `tauri.peladnclaw.conf.json`, and the
three `tauri.channel.peladnclaw.<os>.conf.json` overlays. The runtime channel is
`Peladn`, and the artifact product name is `PeladnClaw`; the UI, window, and tray
show `Peladn Claw`.

The update pointers are `allo/PeladnClaw_channels/<os>/latest.json` on both
ModelScope hosts. Artifacts remain under `allo/<os>/vX.Y.Z/` with a `PeladnClaw_`
prefix (or `PeladnClaw.app.tar.gz` on macOS). This profile skips every GitHub
Release upload and does not consume the shared GitHub latest pointer. Workflow
permissions and signing identities are unchanged; no new workflow is introduced.

For manual publication use `--product PeladnClaw --channel-root PeladnClaw_channels`
with `make:latest`, and `--channel-root PeladnClaw_channels` on upload, verification,
and rollback commands. Follow the two-phase upload sequence above.
