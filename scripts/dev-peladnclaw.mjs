#!/usr/bin/env bun
import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
if (process.argv.includes('--help') || process.argv.includes('-h')) {
  console.log('Usage: bun run dev:peladnclaw [Tauri dev options]');
  console.log('Starts the allo Tauri + React desktop with channel Peladn and display name Peladn Claw.');
  process.exit(0);
}

const platform = { win32: 'windows', darwin: 'macos', linux: 'linux' }[process.platform];
if (!platform) throw new Error(`Unsupported desktop platform: ${process.platform}`);

const commands = [
  ['scripts/ensure-ui-dist.mjs'],
  ['scripts/ensure-voice-companion.mjs'],
  [
    '--env-file=ui/.env.peladnclaw', 'scripts/run-dev.mjs',
    '--config', 'apps/desktop/tauri.peladnclaw.conf.json',
    '--config', `apps/desktop/tauri.channel.peladnclaw.${platform}.conf.json`,
    ...process.argv.slice(2),
  ],
];

for (const args of commands) {
  const result = spawnSync(process.execPath, args, {
    cwd: ROOT,
    env: process.env,
    stdio: 'inherit',
    windowsHide: true,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}
