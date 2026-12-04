/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';

const layoutSource = readFileSync(new URL('./Layout.tsx', import.meta.url), 'utf8');
const modalSource = readFileSync(new URL('../settings/UpdateModal.tsx', import.meta.url), 'utf8');
const layoutCss = readFileSync(new URL('../../styles/layout.css', import.meta.url), 'utf8');

describe('global update availability entry', () => {
  test('shows the running app version beside the Flowy wordmark', () => {
    expect(layoutSource.includes("const healthGet = httpGet<{ version?: string }>('/health');")).toBe(true);
    expect(layoutSource.includes("classNames('sider-brand-lockup collapsed-hidden'")).toBe(true);
    expect(layoutSource.includes("className='sidebar-app-version'>v{appVersion}</span>")).toBe(true);
    expect(layoutCss.includes('.sider-brand-lockup {')).toBe(true);
    expect(layoutCss.includes('align-items: center')).toBe(true);
    expect(layoutCss.includes('.sidebar-app-version {')).toBe(true);
    expect(layoutCss.includes('font-size: var(--flowy-text-micro, 11px)')).toBe(true);
  });

  test('does not render the sidebar Logo update button', () => {
    expect(layoutSource.includes("className='sidebar-update-button'")).toBe(false);
    expect(layoutSource.includes("detail: { source: 'sidebar' }")).toBe(false);
  });

  test('keeps startup and modal checks connected to the shared state', () => {
    expect(layoutSource.includes('reportUpdateAvailable(res.data.updateInfo.version)')).toBe(true);
    expect(layoutSource.includes('reportNoUpdateAvailable()')).toBe(true);
    expect(layoutSource.includes('scheduleDeferred')).toBe(true);
    expect(modalSource.includes('reportUpdateAvailable(res.data.latest.version)')).toBe(true);
    expect(modalSource.includes('reportUpdateAvailable(evt.version)')).toBe(true);
  });

  test('polls ModelScope hourly after the deferred startup check', () => {
    expect(layoutSource.includes('UPDATE_CHECK_INTERVAL_MS = 60 * 60 * 1000')).toBe(true);
    expect(layoutSource.includes('window.setInterval')).toBe(true);
    expect(layoutSource.includes("void runCheck('interval')")).toBe(true);
    expect(layoutSource.includes("source === 'startup' || !previouslyAvailable")).toBe(true);
  });

  test('opens through the typed event after the cancellable delay and retains the IPC entry', () => {
    expect(layoutSource).toMatch(/if \(shouldOpenModal\)\s*\{\s*modalTimer = window\.setTimeout\(\(\) => \{\s*if \(cancelled\) return;\s*emitter\.emit\('app\.update\.open', \{ source \}\);\s*\}, 1_500\)/);
    expect(layoutSource).toMatch(/if \(modalTimer != null\) window\.clearTimeout\(modalTimer\)/);
    expect(modalSource).toContain('ipcBridge.update.open.on(handleOpenUpdateModal)');
    expect(modalSource).toContain("addEventListener('app.update.open', handleOpenUpdateModal)");
    expect(modalSource).toContain('removeOpenListener();');
    expect(modalSource).toContain('removeAppOpenListener();');
  });
});
