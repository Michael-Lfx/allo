/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** useLessonCompletionResync 单元测试（ac1）：
 * 聚焦终态帧再核与兜底刷新契约：
 * - `completed` 终态帧在全部 `REGISTRY_SETTLE_RECHECKS` 次再核后若注册表仍显在途，
 *   仍必须兜底触发一次 `onRefresh()`（后端严格先落库再发 COMPLETED），绝不让 UI
 *   卡在旧的 `generated: false`；
 * - `failed` / `cancelled` 终态帧在再核耗尽后不误触发 `onRefresh()`；
 * - 提前出队则立刻刷新且停止后续再核；卸载时立刻清理定时器且不再刷新。 */
import * as bunTest from 'bun:test';
const { afterEach, describe, expect, test } = bunTest;
// The pinned bun-types in this checkout predate the afterAll declaration.
const afterAll = (bunTest as unknown as { afterAll: (callback: () => void) => void }).afterAll;
// @ts-expect-error jsdom has no bundled declarations and @types/jsdom is absent.
import { JSDOM } from 'jsdom';
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';

import { ipcBridge } from '@/common';
import {
  REGISTRY_SETTLE_DELAY_MS,
  REGISTRY_SETTLE_RECHECKS,
  useLessonCompletionResync,
} from './useLessonCompletionResync';

// ── jsdom 宿主 ─────────────────────────────────────────────────────────────
const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', {
  url: 'http://localhost/',
});
const win = dom.window as unknown as Window & typeof globalThis;
const globals = globalThis as unknown as Record<string, unknown>;
const previousGlobals: Record<string, unknown> = {};
for (const key of [
  'window',
  'document',
  'navigator',
  'HTMLElement',
  'Element',
  'Node',
  'Event',
  'MouseEvent',
  'localStorage',
  'sessionStorage',
  'getComputedStyle',
  'requestAnimationFrame',
  'cancelAnimationFrame',
  'IS_REACT_ACT_ENVIRONMENT',
] as const) {
  previousGlobals[key] = globals[key];
  globals[key] =
    key === 'getComputedStyle'
      ? win.getComputedStyle.bind(win)
      : key === 'IS_REACT_ACT_ENVIRONMENT'
        ? true
        : (win as unknown as Record<string, unknown>)[key];
}

// ── 拦截 settle 定时器（=== REGISTRY_SETTLE_DELAY_MS）：可确定性手动步进 ───
const realSetTimeout = globalThis.setTimeout;
const realClearTimeout = globalThis.clearTimeout;
const settleTimers = new Map<ReturnType<typeof setTimeout>, () => void>();
globals.setTimeout = ((callback: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
  if (delay === REGISTRY_SETTLE_DELAY_MS) {
    let armed = true;
    const fire = () => {
      if (!armed) return;
      armed = false;
      settleTimers.delete(handle);
      callback(...args);
    };
    // 挂远期真时钟防止测试无意超时，测试通过 stepSettleTimers 立即放行。
    const handle = realSetTimeout(fire, 60_000);
    settleTimers.set(handle, fire);
    return handle;
  }
  return realSetTimeout(callback, delay, ...args);
}) as unknown as typeof setTimeout;
globals.clearTimeout = ((handle: ReturnType<typeof setTimeout> | undefined) => {
  if (handle !== undefined) settleTimers.delete(handle);
  realClearTimeout(handle);
}) as unknown as typeof clearTimeout;

// ── 劫持 ipcBridge 订阅通道：纯本地分发，零真实 WS 依赖 ───────────────────
type LessonEvent = Parameters<Parameters<typeof ipcBridge.learning.lessonGeneration.on>[0]>[0];
const lessonListeners = new Set<(event: LessonEvent) => void>();
const reconnectedListeners = new Set<() => void>();
const realLessonOn = ipcBridge.learning.lessonGeneration.on;
const realReconnectedOn = ipcBridge.conversation.reconnected.on;
(ipcBridge.learning.lessonGeneration as unknown as { on: typeof realLessonOn }).on = (cb) => {
  lessonListeners.add(cb);
  return () => {
    lessonListeners.delete(cb);
  };
};
(ipcBridge.conversation.reconnected as unknown as { on: typeof realReconnectedOn }).on = (cb) => {
  reconnectedListeners.add(cb);
  return () => {
    reconnectedListeners.delete(cb);
  };
};

let root: Root | null = null;
const container = win.document.getElementById('root') as HTMLElement;

const flush = async (rounds = 4) => {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await new Promise((resolve) => realSetTimeout(resolve, 0));
    });
  }
};

const fireNextSettleTimer = async () => {
  const next = settleTimers.entries().next();
  if (next.done) return false;
  const [handle, fire] = next.value;
  realClearTimeout(handle);
  await act(async () => {
    fire();
  });
  await flush();
  return true;
};

const unmountIfNeeded = async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
};

afterEach(async () => {
  await unmountIfNeeded();
  for (const handle of [...settleTimers.keys()]) realClearTimeout(handle);
  settleTimers.clear();
  lessonListeners.clear();
  reconnectedListeners.clear();
});

afterAll(async () => {
  await unmountIfNeeded();
  for (const handle of [...settleTimers.keys()]) realClearTimeout(handle);
  settleTimers.clear();
  (ipcBridge.learning.lessonGeneration as unknown as { on: typeof realLessonOn }).on = realLessonOn;
  (ipcBridge.conversation.reconnected as unknown as { on: typeof realReconnectedOn }).on =
    realReconnectedOn;
  for (const [key, value] of Object.entries(previousGlobals)) {
    if (value === undefined) delete globals[key];
    else globals[key] = value;
  }
  globals.setTimeout = realSetTimeout;
  globals.clearTimeout = realClearTimeout;
});

const mountResync = async ({
  lessonIds = ['l1'],
  refreshBusyLessons,
}: {
  lessonIds?: string[];
  refreshBusyLessons: () => Promise<ReadonlySet<string>>;
}) => {
  let refreshes = 0;
  const idSet = new Set(lessonIds);

  function Probe(): null {
    useLessonCompletionResync({
      courseId: 'course-1',
      hasLesson: (id) => idSet.has(id),
      refreshBusyLessons,
      onRefresh: () => {
        refreshes += 1;
      },
    });
    return null;
  }

  root = createRoot(container);
  await act(async () => {
    root!.render(<Probe />);
  });
  await flush();
  return {
    refreshes: () => refreshes,
  };
};

const emitLessonPhase = async (phase: LessonEvent['phase'], lessonId: string) => {
  await act(async () => {
    for (const listener of [...lessonListeners]) {
      listener({ lesson_id: lessonId, phase } as LessonEvent);
    }
  });
  await flush();
};

describe('useLessonCompletionResync（ac1 终态再核与兜底刷新）', () => {
  test('completed 帧经全部 3 次再核后注册表仍显在途：仍兜底触发 onRefresh() 一次', async () => {
    let busyChecks = 0;
    const mounted = await mountResync({
      refreshBusyLessons: async () => {
        busyChecks += 1;
        // 始终返回该课时仍在途，模拟注册表落定慢于再核窗口。
        return new Set(['l1']);
      },
    });

    await emitLessonPhase('completed', 'l1');
    // 初次核验（check = 0）读到在途，尚未触发刷新，已挂出第 1 拍再核定时器。
    expect(busyChecks).toBe(1);
    expect(mounted.refreshes()).toBe(0);
    expect(settleTimers.size).toBe(1);

    // 推进前 (REGISTRY_SETTLE_RECHECKS - 1) 拍：仍在再核窗口内，不提前刷新。
    for (let retry = 1; retry < REGISTRY_SETTLE_RECHECKS; retry += 1) {
      expect(await fireNextSettleTimer()).toBe(true);
      expect(busyChecks).toBe(1 + retry);
      expect(mounted.refreshes()).toBe(0);
    }

    // 推进最后一拍（check = REGISTRY_SETTLE_RECHECKS）：注册表仍显在途 → 兜底刷新！
    expect(await fireNextSettleTimer()).toBe(true);
    expect(busyChecks).toBe(1 + REGISTRY_SETTLE_RECHECKS);
    expect(mounted.refreshes()).toBe(1);
    expect(settleTimers.size).toBe(0);
  });

  test('failed / cancelled 帧经全部再核仍显在途：不触发 onRefresh()', async () => {
    for (const phase of ['failed', 'cancelled'] as const) {
      await unmountIfNeeded();
      let busyChecks = 0;
      const mounted = await mountResync({
        refreshBusyLessons: async () => {
          busyChecks += 1;
          return new Set(['l1']);
        },
      });

      await emitLessonPhase(phase, 'l1');
      for (let retry = 0; retry < REGISTRY_SETTLE_RECHECKS; retry += 1) {
        expect(await fireNextSettleTimer()).toBe(true);
      }
      expect(busyChecks).toBe(1 + REGISTRY_SETTLE_RECHECKS);
      expect(mounted.refreshes()).toBe(0);
      expect(settleTimers.size).toBe(0);
    }
  });

  test('completed 帧在再核途中确认出队：立刻触发 onRefresh() 一次且停止后续再核', async () => {
    let busyChecks = 0;
    const mounted = await mountResync({
      refreshBusyLessons: async () => {
        busyChecks += 1;
        return busyChecks === 1 ? new Set(['l1']) : new Set();
      },
    });

    await emitLessonPhase('completed', 'l1');
    expect(busyChecks).toBe(1);
    expect(mounted.refreshes()).toBe(0);

    expect(await fireNextSettleTimer()).toBe(true);
    expect(busyChecks).toBe(2);
    expect(mounted.refreshes()).toBe(1);
    expect(settleTimers.size).toBe(0);
  });

  test('再核等待期间卸载：清除定时器且不触发兜底 onRefresh()', async () => {
    const mounted = await mountResync({
      refreshBusyLessons: async () => new Set(['l1']),
    });

    await emitLessonPhase('completed', 'l1');
    expect(settleTimers.size).toBe(1);

    await unmountIfNeeded();
    expect(settleTimers.size).toBe(0);
    expect(mounted.refreshes()).toBe(0);
  });
});
