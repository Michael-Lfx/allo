import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, expect, test } from 'bun:test';

import {
  ROOT,
  WORKFLOW,
  validateReleaseProductProfiles,
  validateGithubReleaseScripts,
  validateUnibuddyInstallerBitmaps,
  validatePeladnclawInstallerBitmaps,
  validatePeladnclawEndpoints,
} from './check-release-product-profiles.mjs';

const workflow = readFileSync(`${ROOT}/${WORKFLOW}`, 'utf8');

describe('release product profile contract', () => {
  test('the checked-in workflow keeps all products isolated', () => {
    expect(validateReleaseProductProfiles(workflow)).toEqual([]);
  });

  test('GitHub Releases stay draft until every platform asset is uploaded', () => {
    expect(validateGithubReleaseScripts(ROOT)).toEqual([]);
    expect(workflow.includes('scripts/finalize-github-release.sh')).toBe(true);
  });

  test('missing GitHub draft publication job fails', () => {
    const changed = workflow.replace('  finalize-github-release:\n', '  finalize-github-release-disabled:\n');
    expect(validateReleaseProductProfiles(changed).some((item) => item.includes('GitHub draft publication job'))).toBe(true);
  });

  test('missing UniBuddy tag trigger fails', () => {
    const changed = workflow.replace('      - "unibuddy-v*.*.*"\n', '');
    expect(validateReleaseProductProfiles(changed).some((item) => item.includes('UniBuddy tag trigger'))).toBe(true);
  });

  test.each([
    ['      - "peladnclaw-v*.*.*"\n', 'PeladnClaw tag trigger'],
    ['            channel_root="PeladnClaw_channels"\n', 'PeladnClaw channel root'],
    ['            bun run --filter=./ui build --mode peladnclaw\n', 'PeladnClaw UI mode'],
  ])('rejects a missing PeladnClaw profile requirement: %s', (text, label) => {
    expect(workflow.includes(text)).toBe(true);
    expect(validateReleaseProductProfiles(workflow.replace(text, '')).some((item) => item.includes(label))).toBe(true);
  });

  test('a ModelScope step without channel root fails', () => {
    const changed = workflow.replace('            --channel-root "$CHANNEL_ROOT" \\\n', '');
    expect(validateReleaseProductProfiles(changed).some((item) => item.includes('missing --channel-root'))).toBe(true);
  });

  test('PeladnClaw cannot publish into the shared GitHub release family', () => {
    const changed = workflow.replace(
      'linux_channel_config="apps/desktop/tauri.channel.peladnclaw.linux.conf.json"\n            publish_github="false"',
      'linux_channel_config="apps/desktop/tauri.channel.peladnclaw.linux.conf.json"\n            publish_github="true"',
    );
    expect(validateReleaseProductProfiles(changed)).toContain('PeladnClaw profile must set publish_github=false');
  });

  test('UniBuddy installer images and main executable are not Flowy', () => {
    expect(validateUnibuddyInstallerBitmaps(ROOT)).toEqual([]);
  });

  test('PeladnClaw installer images, executable, and updater channels are isolated', () => {
    expect(validatePeladnclawInstallerBitmaps(ROOT)).toEqual([]);
    expect(validatePeladnclawEndpoints(ROOT)).toEqual([]);
  });

  test('rejects PeladnClaw updater fallback to another product', () => {
    const root = mkdtempSync(join(tmpdir(), 'peladnclaw-endpoints-'));
    try {
      mkdirSync(join(root, 'apps/desktop'), { recursive: true });
      for (const platform of ['windows', 'macos', 'linux']) {
        const path = `apps/desktop/tauri.channel.peladnclaw.${platform}.conf.json`;
        const config = JSON.parse(readFileSync(join(ROOT, path), 'utf8'));
        if (platform === 'windows') config.plugins.updater.endpoints.push('https://github.com/Michael-Lfx/allo/releases/latest/download/latest-windows.json');
        writeFileSync(join(root, path), JSON.stringify(config));
      }
      expect(validatePeladnclawEndpoints(root)).toEqual([
        'apps/desktop/tauri.channel.peladnclaw.windows.conf.json: updater must use only the PeladnClaw windows channels',
      ]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test('a hardcoded Flowy macOS binary fails', () => {
    const changed = workflow.replace('Contents/MacOS/$PRODUCT_NAME', 'Contents/MacOS/Flowy');
    expect(validateReleaseProductProfiles(changed).some((item) => item.includes('hardcodes the Flowy binary'))).toBe(true);
  });

  test('an unconditional GitHub upload fails', () => {
    const changed = workflow.replace(
      "        if: needs.release-context.outputs.publish_github == 'true'\n",
      '',
    );
    expect(validateReleaseProductProfiles(changed).some((item) => item.includes('publish_github'))).toBe(true);
  });
});
