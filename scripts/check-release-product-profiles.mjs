#!/usr/bin/env bun
/**
 * Contract gate for the shared Flowy / UniBuddy / PeladnClaw desktop release workflow.
 *
 * The products intentionally share one platform pipeline. This checker
 * prevents a later edit from accepting a channel tag while silently using
 * Flowy branding, channel pointers, or GitHub publication behavior. It also
 * checks that the UniBuddy NSIS welcome sidebar and header bitmaps are the
 * UniBuddy mark, not the Flowy images inherited from the base Tauri config.
 */
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDirectRun } from './lib/is-direct-run.mjs';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const WORKFLOW = '.github/workflows/release-modelscope.yml';
const FORBIDDEN_DUPLICATE = '.github/workflows/release-unibuddy.yml';

function stepBlocks(workflowText) {
  return workflowText.split(/\n(?=      - (?:name:|uses:))/);
}

function requireText(problems, workflowText, needle, label) {
  if (!workflowText.includes(needle)) problems.push(`missing ${label}: ${needle}`);
}

function requireStepArgs(problems, blocks, marker, requiredArgs) {
  const matching = blocks.filter((block) => block.includes(marker));
  if (matching.length === 0) {
    problems.push(`no workflow step contains ${marker}`);
    return;
  }
  for (const block of matching) {
    for (const arg of requiredArgs) {
      if (!block.includes(arg)) {
        problems.push(`${marker} step is missing ${arg}`);
      }
    }
  }
}

export function validateReleaseProductProfiles(workflowText) {
  const problems = [];
  const blocks = stepBlocks(workflowText);

  for (const [needle, label] of [
    ['- "v*.*.*"', 'Flowy tag trigger'],
    ['- "unibuddy-v*.*.*"', 'UniBuddy tag trigger'],
    ['- "peladnclaw-v*.*.*"', 'PeladnClaw tag trigger'],
    ['- "!peladnclaw-v*.*.*-*"', 'PeladnClaw prerelease exclusion'],
    ['^v([0-9]+\\.[0-9]+\\.[0-9]+)$', 'Flowy tag parser'],
    ['^unibuddy-v([0-9]+\\.[0-9]+\\.[0-9]+)$', 'UniBuddy tag parser'],
    ['^peladnclaw-v([0-9]+\\.[0-9]+\\.[0-9]+)$', 'PeladnClaw tag parser'],
    ['profile="flowy"', 'Flowy profile'],
    ['product_name="Flowy"', 'Flowy product name'],
    ['product_config=""', 'Flowy base-config preservation'],
    ['channel_root="channels"', 'Flowy channel root'],
    ['publish_github="true"', 'Flowy GitHub publication'],
    ['profile="unibuddy"', 'UniBuddy profile'],
    ['product_name="UniBuddy"', 'UniBuddy product name'],
    ['product_config="apps/desktop/tauri.unibuddy.conf.json"', 'UniBuddy Tauri config'],
    ['channel_root="unibuddy_channels"', 'UniBuddy channel root'],
    ['windows_channel_config="apps/desktop/tauri.channel.unibuddy.windows.conf.json"', 'UniBuddy Windows channel config'],
    ['macos_channel_config="apps/desktop/tauri.channel.unibuddy.macos.conf.json"', 'UniBuddy macOS channel config'],
    ['linux_channel_config="apps/desktop/tauri.channel.unibuddy.linux.conf.json"', 'UniBuddy Linux channel config'],
    ['publish_github="false"', 'UniBuddy GitHub isolation'],
    ['profile="peladnclaw"', 'PeladnClaw profile'],
    ['product_name="PeladnClaw"', 'PeladnClaw product name'],
    ['product_config="apps/desktop/tauri.peladnclaw.conf.json"', 'PeladnClaw Tauri config'],
    ['channel_root="PeladnClaw_channels"', 'PeladnClaw channel root'],
    ['windows_channel_config="apps/desktop/tauri.channel.peladnclaw.windows.conf.json"', 'PeladnClaw Windows channel config'],
    ['macos_channel_config="apps/desktop/tauri.channel.peladnclaw.macos.conf.json"', 'PeladnClaw macOS channel config'],
    ['linux_channel_config="apps/desktop/tauri.channel.peladnclaw.linux.conf.json"', 'PeladnClaw Linux channel config'],
    ['bun run --filter=./ui build --mode peladnclaw', 'PeladnClaw UI mode'],
    ['Contents/MacOS/$PRODUCT_NAME', 'product macOS binary check'],
    ['--binary "$PRODUCT_NAME"', 'product macOS universal binary'],
    ['permissions:\n  contents: read', 'read-only workflow default permission'],
  ]) {
    requireText(problems, workflowText, needle, label);
  }

  const peladnclawProfile = workflowText.match(/elif \[\[ "\$RELEASE_TAG" =~ \^peladnclaw-v[\s\S]*?\n          else/)?.[0] ?? '';
  if (!peladnclawProfile.includes('publish_github="false"')) {
    problems.push('PeladnClaw profile must set publish_github=false');
  }

  requireStepArgs(problems, blocks, 'make:latest --host modelscope', [
    '--product',
    '--channel-root',
  ]);
  requireStepArgs(problems, blocks, 'run-upload-modelscope.mjs', ['--channel-root']);
  requireStepArgs(problems, blocks, 'verify-modelscope-release.py', ['--channel-root']);

  for (const platform of ['win', 'mac', 'linux']) {
    requireStepArgs(problems, blocks, `bun run build:${platform}`, [
      'PRODUCT_CONFIG',
      'CHANNEL_CONFIG',
      'apps/desktop/tauri.ci-skip-ui.conf.json',
    ]);
  }

  requireStepArgs(problems, blocks, 'artifacts to GitHub Release', [
    "if: needs.release-context.outputs.publish_github == 'true'",
  ]);
  requireText(problems, workflowText, 'finalize-github-release:', 'GitHub draft publication job');
  requireText(problems, workflowText, 'scripts/finalize-github-release.sh', 'GitHub draft publication script');

  for (const hardcoded of ['Contents/MacOS/Flowy', '--binary Flowy']) {
    if (workflowText.includes(hardcoded)) {
      problems.push(`macOS bundle step still hardcodes the Flowy binary: ${hardcoded}`);
    }
  }

  return problems;
}

const UNIBUDDY_NSIS_BITMAPS = [
  ['sidebarImage', 'icons/unibuddy/nsis-sidebar.bmp', 'icons/nsis-sidebar.bmp', 164, 314],
  ['headerImage', 'icons/unibuddy/nsis-header.bmp', 'icons/nsis-header.bmp', 150, 57],
];

function readBmpInfo(bytes) {
  return {
    signature: bytes.toString('ascii', 0, 2),
    width: bytes.readInt32LE(18),
    height: bytes.readInt32LE(22),
    bpp: bytes.readUInt16LE(28),
    compression: bytes.readUInt32LE(30),
  };
}

export function validateUnibuddyInstallerBitmaps(root = ROOT) {
  return validateInstallerBitmaps(root, 'unibuddy', 'UniBuddy', UNIBUDDY_NSIS_BITMAPS);
}

export function validatePeladnclawInstallerBitmaps(root = ROOT) {
  const bitmaps = UNIBUDDY_NSIS_BITMAPS.map(([key, relativePath, flowyPath, width, height]) => [
    key, relativePath.replace('/unibuddy/', '/PeladnClaw/'), flowyPath, width, height,
  ]);
  return validateInstallerBitmaps(root, 'peladnclaw', 'PeladnClaw', bitmaps);
}

function validateInstallerBitmaps(root, profile, product, bitmaps) {
  const problems = [];
  const relativeConfigPath = `apps/desktop/tauri.${profile}.conf.json`;
  const configPath = join(root, relativeConfigPath);
  if (!existsSync(configPath)) return [`${relativeConfigPath}: missing`];
  const config = JSON.parse(readFileSync(configPath, 'utf8'));
  if (config.mainBinaryName !== product) {
    problems.push(`${product} mainBinaryName must be ${product} so the installer extracts ${product}.exe`);
  }
  const nsis = config.bundle?.windows?.nsis ?? {};
  for (const [key, relativePath, flowyRelativePath, width, height] of bitmaps) {
    if (nsis[key] !== relativePath) {
      problems.push(`${product} nsis.${key} must be ${relativePath}`);
    }
    const filePath = join(root, 'apps/desktop', relativePath);
    if (!existsSync(filePath)) {
      problems.push(`${relativePath}: missing`);
      continue;
    }
    const bytes = readFileSync(filePath);
    const info = readBmpInfo(bytes);
    if (info.signature !== 'BM' || info.width !== width || info.height !== height || info.bpp !== 24 || info.compression !== 0) {
      problems.push(`${relativePath}: expected ${width}x${height} 24-bit uncompressed BMP`);
    }
    const flowyPath = join(root, 'apps/desktop', flowyRelativePath);
    if (existsSync(flowyPath) && bytes.equals(readFileSync(flowyPath))) {
      problems.push(`${relativePath}: still identical to the Flowy installer bitmap`);
    }
    if (product === 'PeladnClaw') {
      const unibuddyPath = join(root, 'apps/desktop', relativePath.replace('/PeladnClaw/', '/unibuddy/'));
      if (existsSync(unibuddyPath) && bytes.equals(readFileSync(unibuddyPath))) {
        problems.push(`${relativePath}: still identical to the UniBuddy installer bitmap`);
      }
    }
  }
  return problems;
}

export function validatePeladnclawEndpoints(root = ROOT) {
  const problems = [];
  for (const platform of ['windows', 'macos', 'linux']) {
    const configPath = `apps/desktop/tauri.channel.peladnclaw.${platform}.conf.json`;
    if (!existsSync(join(root, configPath))) {
      problems.push(`${configPath}: missing`);
      continue;
    }
    const config = JSON.parse(readFileSync(join(root, configPath), 'utf8'));
    const endpoints = config.plugins?.updater?.endpoints;
    const expected = [
      ['modelscope.cn', 'flowy2025/flowyaipc'],
      ['modelscope.ai', 'flowy2025/flowy'],
    ].map(([host, repo]) =>
      `https://${host}/api/v1/models/${repo}/repo?Revision=master&FilePath=allo/PeladnClaw_channels/${platform}/latest.json`);
    if (JSON.stringify(endpoints) !== JSON.stringify(expected)) {
      problems.push(`${configPath}: updater must use only the PeladnClaw ${platform} channels`);
    }
  }
  return problems;
}

export function validateGithubReleaseScripts(root = ROOT) {
  const problems = [];
  const publishPath = join(root, 'scripts/publish-github-ota.sh');
  const finalizePath = join(root, 'scripts/finalize-github-release.sh');
  if (!existsSync(publishPath)) problems.push('scripts/publish-github-ota.sh: missing');
  if (!existsSync(finalizePath)) problems.push('scripts/finalize-github-release.sh: missing');
  if (problems.length) return problems;

  const publish = readFileSync(publishPath, 'utf8');
  const finalize = readFileSync(finalizePath, 'utf8');
  if (!publish.includes('gh release create') || !publish.includes('--draft')) {
    problems.push('scripts/publish-github-ota.sh must create a draft GitHub Release');
  }
  if (publish.includes('--draft=false') || publish.includes('gh release edit')) {
    problems.push('scripts/publish-github-ota.sh must not publish the GitHub Release');
  }
  if (!finalize.includes('--draft=false')) {
    problems.push('scripts/finalize-github-release.sh must publish the draft GitHub Release');
  }
  return problems;
}

export function validateCheckedInReleaseProfiles(root = ROOT) {
  const workflowPath = join(root, WORKFLOW);
  const problems = [];
  if (!existsSync(workflowPath)) return [`${WORKFLOW}: missing`];
  if (existsSync(join(root, FORBIDDEN_DUPLICATE))) {
    problems.push(`${FORBIDDEN_DUPLICATE}: duplicate product workflow must not exist`);
  }
  return problems.concat(
    validateReleaseProductProfiles(readFileSync(workflowPath, 'utf8')),
    validateGithubReleaseScripts(root),
    validateUnibuddyInstallerBitmaps(root),
    validatePeladnclawInstallerBitmaps(root),
    validatePeladnclawEndpoints(root),
  );
}

function main() {
  const problems = validateCheckedInReleaseProfiles();
  if (problems.length) {
    for (const problem of problems) console.error(`FAIL: ${problem}`);
    process.exit(1);
  }
  console.log('PASS: shared release workflow keeps Flowy, UniBuddy, and PeladnClaw product profiles isolated');
}

if (isDirectRun(import.meta)) main();

export { FORBIDDEN_DUPLICATE, ROOT, WORKFLOW };
