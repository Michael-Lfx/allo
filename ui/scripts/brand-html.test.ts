import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { loadEnv } from 'vite';
import { renderBrandHtml } from './brand-html';
import enCommon from '../src/renderer/services/i18n/locales/en-US/common.json';
import zhCommon from '../src/renderer/services/i18n/locales/zh-CN/common.json';

const template = readFileSync(new URL('../index.html', import.meta.url), 'utf8');

test('default HTML keeps the existing Flowy name and web icons', () => {
  const html = renderBrandHtml(template, {});
  expect(html).toContain('<title>Flowy</title>');
  expect(html).toContain('href="./pwa/icon-192.png"');
  expect(html).toContain('href="./manifest.webmanifest"');
  expect(html).not.toContain('__BRAND_');
});

test('PeladnClaw uses its display name and its own web assets', () => {
  const env = loadEnv('peladnclaw', fileURLToPath(new URL('../', import.meta.url)), 'VITE_');
  const html = renderBrandHtml(template, env);
  expect(html).toContain('<title>Peladn Claw</title>');
  expect(html).toContain('<link rel="icon" href="./brand/PeladnClaw/favicon.ico" />');
  expect(html).toContain('href="./brand/PeladnClaw/icon-180.png"');
  expect(html).toContain('href="./brand/PeladnClaw/manifest.webmanifest"');
  expect(html).toContain('name="theme-color" content="#000000"');
  expect(html).not.toContain('__BRAND_');
});

test('brand text is escaped for HTML attributes and titles', () => {
  expect(renderBrandHtml('__BRAND_NAME__', { VITE_BRAND_NAME: 'A & "B" <C>' }))
    .toBe('A &amp; &quot;B&quot; &lt;C&gt;');
});

test.each([['en-US', enCommon], ['zh-CN', zhCommon]])(
  '%s keeps the display name in translated brand labels',
  (_locale, common) => {
    for (const key of ['tray.showWindow', 'tray.about'] as const) {
      expect(common[key]).toContain('{{brandName}}');
      expect(common[key].replace('{{brandName}}', 'Peladn Claw')).toContain('Peladn Claw');
    }
  },
);
