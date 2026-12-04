/**
 * Workspace-wide module and directory naming contract for Flowy 1.8 crates.
 * Rejects newly created generic catch-all module/directory names and returns
 * self-correcting remediation hints pointing to `flowy18_wip/docs/conventions.md`.
 */
import assert from "node:assert/strict";

const BANNED_EXACT_SEGMENTS = new Set([
  "util",
  "utils",
  "helper",
  "helpers",
  "misc",
  "common",
  "manager",
  "data",
  "extra",
  "more",
  "temp",
  "tmp",
  "stuff",
]);

const BANNED_SUFFIX_RE = /(?:_(?:util|utils|helper|helpers|misc|common|extra)|(?:^|_)part_?\d+)$/;

// Shrink-only allowlist of legacy generic module files predating this contract.
// Never add new entries; remove each entry when the file is renamed or split.
const legacyGenericModuleNames = new Set([
  "flowy-agent/src/artifact_store/io_helpers.rs",
  "flowy-agent/src/web_tools/search/common.rs",
]);

/**
 * Inspect a crate-relative Rust production source path (e.g. `flowy-ui/src/components/misc.rs`)
 * for forbidden generic catch-all module or directory names.
 */
export function inspectModuleNaming(relPath) {
  const normalized = relPath.replaceAll("\\", "/");
  if (legacyGenericModuleNames.has(normalized)) return [];
  const srcMarker = "/src/";
  const srcIndex = normalized.indexOf(srcMarker);
  if (srcIndex < 0) return [];

  const inner = normalized.slice(srcIndex + srcMarker.length);
  const parts = inner.split("/").filter(Boolean);
  const issues = [];
  const seen = new Set();

  for (let i = 0; i < parts.length; i++) {
    const raw = parts[i];
    const isFile = i === parts.length - 1;
    const segment = (isFile ? raw.replace(/\.rs$/i, "") : raw).toLowerCase();
    if (isFile && (segment === "lib" || segment === "main" || segment === "mod")) {
      continue;
    }
    if (BANNED_EXACT_SEGMENTS.has(segment) || BANNED_SUFFIX_RE.test(segment)) {
      const kind = isFile ? "module file" : "module directory";
      const message = `${normalized}: forbidden generic ${kind} name '${raw}' — name modules after their domain object or responsibility (e.g. 'file_open_guard.rs', 'query_normalization.rs', 'session_filter.rs'); see flowy18_wip/docs/conventions.md`;
      if (!seen.has(message)) {
        seen.add(message);
        issues.push(message);
      }
    }
  }
  return issues;
}

/** Unit fixtures executed by `check-ui-contracts.mjs --self-test`. */
export function selfTestModuleNaming(check) {
  for (const validPath of [
    "flowy-ui/src/components/form_controls.rs",
    "flowy-agent/src/artifact_store/io_helpers.rs",
    "flowy-agent/src/web_tools/search/common.rs",
    "flowy-agent-core/src/types.rs",
    "flowy-studio/src/metadata.rs",
    "flowy-studio/src/format_data.rs",
    "flowy-studio/src/window_manager.rs",
    "flowy-studio/src/extra_args.rs",
    "flowy-studio/src/multipart.rs",
  ]) {
    check(() => assert.deepEqual(inspectModuleNaming(validPath), [], `valid or allowlisted path passes: ${validPath}`));
  }

  check(() => assert.match(
    inspectModuleNaming("flowy-ui/src/components/misc.rs")[0] ?? "",
    /forbidden generic module file name 'misc\.rs'.*docs\/conventions\.md/,
    "banned exact module filename fails with remediation pointer",
  ));
  check(() => assert.match(
    inspectModuleNaming("flowy-ui\\src\\components\\misc.rs")[0] ?? "",
    /flowy-ui\/src\/components\/misc\.rs: forbidden generic module file name 'misc\.rs'/,
    "Windows backslash path normalizes and fails closed",
  ));
  check(() => assert.match(
    inspectModuleNaming("flowy-studio/src/utils/mod.rs")[0] ?? "",
    /forbidden generic module directory name 'utils'.*docs\/conventions\.md/,
    "banned directory holding mod.rs fails",
  ));
  check(() => assert.match(
    inspectModuleNaming("flowy-studio/src/Utils/session_filter.rs")[0] ?? "",
    /forbidden generic module directory name 'Utils'/,
    "uppercase banned directory fails",
  ));
  check(() => assert.match(
    inspectModuleNaming("flowy-app/src/app/skills/market_helpers.rs")[0] ?? "",
    /forbidden generic module file name 'market_helpers\.rs'/,
    "banned *_helpers suffix fails",
  ));
  check(() => assert.match(
    inspectModuleNaming("flowy-studio/src/board/global_part2.rs")[0] ?? "",
    /forbidden generic module file name 'global_part2\.rs'/,
    "mechanical *_part2 split filename fails",
  ));
  check(() => assert.match(
    inspectModuleNaming("flowy-studio/src/board/global_part_2.rs")[0] ?? "",
    /forbidden generic module file name 'global_part_2\.rs'/,
    "mechanical *_part_2 split filename fails",
  ));
  check(() => assert.match(
    inspectModuleNaming("flowy-studio/src/board/part2.rs")[0] ?? "",
    /forbidden generic module file name 'part2\.rs'/,
    "bare part2.rs split filename fails",
  ));
  check(() => assert.match(
    inspectModuleNaming("flowy-app/src/app/more.rs")[0] ?? "",
    /forbidden generic module file name 'more\.rs'/,
    "catch-all more.rs fails",
  ));
  check(() => assert.equal(
    inspectModuleNaming("flowy-studio/src/utils/helpers.rs").length,
    2,
    "dual-banned directory and file both report actionable issues",
  ));
  check(() => assert.equal(
    inspectModuleNaming("flowy-studio/src/utils/sub/utils/a.rs").length,
    1,
    "repeated banned directory segments deduplicate identical messages",
  ));
  check(() => assert.equal(
    inspectModuleNaming("flowy-app/src/artifact_store/io_helpers.rs").length,
    1,
    "legacy allowlist is scoped to exact crate path",
  ));
}
