#!/usr/bin/env bun
import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDirectRun } from './lib/is-direct-run.mjs';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');

export function buildCommands(platform, args = []) {
  const channel = { win32: 'windows', darwin: 'macos', linux: 'linux' }[platform];
  if (!channel) throw new Error(`Unsupported desktop platform: ${platform}`);
  return [
    ['run', '--filter=./ui', 'build', '--mode', 'peladnclaw'],
    [
      'x', 'tauri', 'build',
      '--config', 'apps/desktop/tauri.conf.json',
      '--config', 'apps/desktop/tauri.peladnclaw.conf.json',
      '--config', `apps/desktop/tauri.channel.peladnclaw.${channel}.conf.json`,
      '--config', 'apps/desktop/tauri.ci-skip-ui.conf.json',
      ...args,
    ],
  ];
}

if (isDirectRun(import.meta)) {
  const commands = buildCommands(process.platform, process.argv.slice(2));
  for (const args of commands) {
    const result = spawnSync(process.execPath, args, {
      cwd: ROOT,
      env: { ...process.env, CI: 'true' },
      stdio: 'inherit',
    });
    if (result.error) throw result.error;
    if (result.status !== 0) process.exit(result.status ?? 1);
  }
}
