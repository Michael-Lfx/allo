import { expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { buildCommands } from './build-peladnclaw.mjs';

test.each([['win32', 'windows'], ['darwin', 'macos'], ['linux', 'linux']])(
  '%s packages the PeladnClaw channel for %s',
  (platform, channel) => {
    const [ui, desktop] = buildCommands(platform, ['--debug']);
    expect(ui).toEqual(['run', '--filter=./ui', 'build', '--mode', 'peladnclaw']);
    expect(desktop.at(-1)).toBe('--debug');
    const configs = desktop.filter((_, i) => desktop[i - 1] === '--config');
    expect(configs).toEqual([
      'apps/desktop/tauri.conf.json',
      'apps/desktop/tauri.peladnclaw.conf.json',
      `apps/desktop/tauri.channel.peladnclaw.${channel}.conf.json`,
      'apps/desktop/tauri.ci-skip-ui.conf.json',
    ]);
    for (const path of configs) {
      expect(existsSync(fileURLToPath(new URL(`../${path}`, import.meta.url)))).toBe(true);
    }
    const overlay = JSON.parse(readFileSync(new URL(`../${configs[2]}`, import.meta.url), 'utf8'));
    expect(overlay.plugins.updater.endpoints).toHaveLength(2);
    for (const endpoint of overlay.plugins.updater.endpoints) {
      expect(endpoint).toContain(`/PeladnClaw_channels/${channel}/latest.json`);
      expect(endpoint).not.toContain('github.com');
    }
  },
);

test('unsupported hosts fail before a build starts', () => {
  expect(() => buildCommands('freebsd')).toThrow('Unsupported desktop platform');
});
