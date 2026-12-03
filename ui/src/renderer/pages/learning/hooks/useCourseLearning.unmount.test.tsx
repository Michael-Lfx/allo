/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** useCourseLearning 卸载中止（ac1 / Q7）：
 * 离开课程页卸载组件后，`pollLessonTask` 与 `prefetchLesson` 必须立刻停表、
 * 停止后续轮询、停止对已卸载组件调用 `load()` / `setBusyId` / `Message.error`、
 * 并跳过下一课自动预生成——同时绝不取消后台已入队的生成任务。
 *
 * 测试缝：真实 `useCourseLearning` hook 挂在 jsdom 容器的探针组件中；
 * HTTP 边界 `learningApi` 逐用例打补丁并还原；长定时器（≥1s）登记可手动放行，
 * 不真等 2s 轮询间隔且不污染全局（`afterAll` 全量还原）。 */
import * as bunTest from 'bun:test';
const { afterEach, describe, expect, test } = bunTest;
// The pinned bun-types in this checkout predate the afterAll declaration.
const afterAll = (bunTest as unknown as { afterAll: (callback: () => void) => void }).afterAll;
// @ts-expect-error jsdom has no bundled declarations and @types/jsdom is absent.
import { JSDOM } from 'jsdom';
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';

import { configService } from '@/common/config/configService';
import type { ProviderId } from '@/common/types/ids';
import { AppMessage, notificationStore } from '@/renderer/components/notifications';
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { learningApi } from '../api';
import type { LearningGenerationTaskView, Lesson } from '../types';
import type { Translate } from '../utils';
import { useCourseLearning } from './useCourseLearning';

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
const raf = (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 16) as unknown as number;
globals.requestAnimationFrame = raf;
globals.cancelAnimationFrame = (id: number) => clearTimeout(id);

class InertWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  readyState = 0;
  addEventListener = () => undefined;
  removeEventListener = () => undefined;
  send = () => undefined;
  close = () => undefined;
}
previousGlobals['WebSocket'] = globals['WebSocket'];
globals['WebSocket'] = InertWebSocket;

// ── 拦截 ≥1s 轮询定时器：支持验证 clearTimeout + 立刻放行残留定时器 ────────
const POLL_TIMER_FLOOR_MS = 1_000;
const realSetTimeout = globalThis.setTimeout;
const realClearTimeout = globalThis.clearTimeout;
const longTimers = new Map<ReturnType<typeof setTimeout>, { armed: boolean; fire: () => void }>();
globals.setTimeout = ((callback: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
  if (typeof delay === 'number' && delay >= POLL_TIMER_FLOOR_MS) {
    const entry = { armed: true, fire: () => undefined };
    entry.fire = () => {
      if (!entry.armed) return;
      entry.armed = false;
      longTimers.delete(handle);
      callback(...args);
    };
    const handle = realSetTimeout(entry.fire, delay);
    longTimers.set(handle, entry);
    return handle;
  }
  return realSetTimeout(callback, delay, ...args);
}) as unknown as typeof setTimeout;
globals.clearTimeout = ((handle: ReturnType<typeof setTimeout> | undefined) => {
  if (handle !== undefined) longTimers.delete(handle);
  realClearTimeout(handle);
}) as unknown as typeof clearTimeout;

let root: Root | null = null;
const container = win.document.getElementById('root') as HTMLElement;

const realApi = {
  generateLesson: learningApi.generateLesson,
  generationTasks: learningApi.generationTasks,
  cancelGenerationTask: learningApi.cancelGenerationTask,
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
  for (const handle of [...longTimers.keys()]) realClearTimeout(handle);
  longTimers.clear();
  for (const [key, value] of Object.entries(realApi)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
  AppMessage.clear();
  configService.setLocal('learning.autogenModel', undefined);
});

afterAll(async () => {
  await unmountIfNeeded();
  for (const handle of [...longTimers.keys()]) realClearTimeout(handle);
  longTimers.clear();
  for (const [key, value] of Object.entries(previousGlobals)) {
    if (value === undefined) delete globals[key];
    else globals[key] = value;
  }
  globals.setTimeout = realSetTimeout;
  globals.clearTimeout = realClearTimeout;
});

const deferred = <T,>() => {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
};

const flush = async (rounds = 6) => {
  for (let index = 0; index < rounds; index += 1) {
    await act(async () => {
      await new Promise((resolve) => realSetTimeout(resolve, 0));
    });
  }
};

const t = ((key: string) => key) as unknown as Translate;

const lessonFixture = (id: string, title: string, generated = false): Lesson => ({
  id,
  title,
  summary: '',
  purpose: '',
  intent: '',
  scope: '',
  position: 0,
  generated,
  est: 10,
  source: null,
  sources: [],
  status: 'not_started',
  activities: [],
  sections: [],
});

const taskRow = (lessonId: string, state: string, detail: string | null = null): LearningGenerationTaskView => ({
  key: `lesson:course-1:${lessonId}`,
  kind: 'lesson',
  course_id: 'course-1',
  node_id: lessonId,
  topic: '',
  state,
  step: null,
  detail,
  elapsed_secs: state === 'running' ? 10 : null,
  queued_at_ms: null,
  queue_position: null,
});

const mountHook = async (initialCourseId = 'course-1') => {
  configService.setLocal('learning.autogenModel', {
    provider_id: 'provider-1' as ProviderId,
    model: 'model-1',
  });
  let loads = 0;
  let conflicts = 0;
  const busyCalls: Array<string | null> = [];
  let hook: ReturnType<typeof useCourseLearning> | undefined;

  function Probe({ courseId }: { courseId: string }): null {
    hook = useCourseLearning({
      courseId,
      load: async () => {
        loads += 1;
      },
      t,
      setBusyId: (id) => {
        busyCalls.push(id);
      },
      onGenerationConflict: () => {
        conflicts += 1;
      },
    });
    return null;
  }

  root = createRoot(container);
  const renderCourse = async (courseId: string) => {
    await act(async () => {
      root!.render(
        <CloudAuthProvider>
          <Probe courseId={courseId} />
        </CloudAuthProvider>
      );
    });
    await flush(3);
  };
  await renderCourse(initialCourseId);
  if (!hook) throw new Error('hook probe did not mount');
  return {
    get hook() {
      return hook!;
    },
    rerenderCourse: renderCourse,
    loads: () => loads,
    conflicts: () => conflicts,
    busyCalls,
  };
};

describe('useCourseLearning 卸载中止（ac1 / Q7）', () => {
  test('轮询休眠期间卸载：立刻清除 2s 轮询定时器，停止后续轮询，不取消后台任务', async () => {
    let pollReads = 0;
    let cancelCalls = 0;
    const generatedIds: string[] = [];
    learningApi.generateLesson = async (id) => {
      generatedIds.push(id);
      return {
        task_key: `lesson:course-1:${id}`,
        lesson_id: id,
        course_id: 'course-1',
        state: 'running',
        poll: '/api/learning/generation-tasks',
      };
    };
    learningApi.generationTasks = async () => {
      pollReads += 1;
      return [taskRow('l1', 'running')];
    };
    learningApi.cancelGenerationTask = async () => {
      cancelCalls += 1;
      return { key: 'lesson:course-1:l1', state: 'cancelled' };
    };

    const mounted = await mountHook();
    const l1 = lessonFixture('l1', '课时一', false);
    const l2 = lessonFixture('l2', '课时二', false);

    // 启动课时生成：首轮轮询读到 running，进入 2000ms 休眠。
    const timersBefore = new Set(longTimers.keys());
    const pending = mounted.hook.generateLesson(l1, [l1, l2]);
    await flush(4);
    expect(pollReads).toBe(1);
    const pollTimers = [...longTimers.keys()].filter((handle) => !timersBefore.has(handle));
    expect(pollTimers.length).toBe(1);
    const busyCountBeforeUnmount = mounted.busyCalls.length;

    // 切页卸载。
    await unmountIfNeeded();
    const outcome = await Promise.race([
      pending.then(() => 'settled' as const),
      new Promise<'hung'>((resolve) => realSetTimeout(() => resolve('hung'), 80)),
    ]);
    await flush(3);

    // 卸载必须立刻唤醒并结束挂起的轮询（不进入 35 分钟僵尸等待），并清除 2s 定时器。
    expect(outcome).toBe('settled');
    const remainingPollTimers = pollTimers.filter((handle) => longTimers.has(handle));
    expect(remainingPollTimers.length).toBe(0);
    for (const handle of remainingPollTimers) longTimers.get(handle)?.fire();
    await flush(3);

    expect(pollReads).toBe(1);
    expect(mounted.loads()).toBe(0);
    expect(mounted.busyCalls.length).toBe(busyCountBeforeUnmount);
    expect(generatedIds).toEqual(['l1']);
    expect(cancelCalls).toBe(0);
  });

  test('轮询请求在途时卸载、随后快照返回 done：不调 load、不写 setBusyId、不触发下一课预生成', async () => {
    const tasksGate = deferred<LearningGenerationTaskView[]>();
    const generatedIds: string[] = [];
    learningApi.generateLesson = async (id) => {
      generatedIds.push(id);
      return {
        task_key: `lesson:course-1:${id}`,
        lesson_id: id,
        course_id: 'course-1',
        state: 'running',
        poll: '/api/learning/generation-tasks',
      };
    };
    learningApi.generationTasks = () => tasksGate.promise;

    const mounted = await mountHook();
    const l1 = lessonFixture('l1', '课时一', false);
    const l2 = lessonFixture('l2', '课时二', false);

    const pending = mounted.hook.generateLesson(l1, [l1, l2]);
    await flush(3);
    const busyCountBeforeUnmount = mounted.busyCalls.length;

    // 请求在途时卸载。
    await unmountIfNeeded();
    // 卸载后才收到 done。
    tasksGate.resolve([taskRow('l1', 'done')]);
    await pending;
    await flush(3);

    expect(mounted.loads()).toBe(0);
    expect(mounted.busyCalls.length).toBe(busyCountBeforeUnmount);
    expect(generatedIds).toEqual(['l1']);
  });

  test('轮询请求在途时卸载、随后快照返回 failed：不弹 Message.error、不写 setBusyId', async () => {
    const tasksGate = deferred<LearningGenerationTaskView[]>();
    learningApi.generateLesson = async (id) => ({
      task_key: `lesson:course-1:${id}`,
      lesson_id: id,
      course_id: 'course-1',
      state: 'running',
      poll: '/api/learning/generation-tasks',
    });
    learningApi.generationTasks = () => tasksGate.promise;

    const mounted = await mountHook();
    const l1 = lessonFixture('l1', '课时一', false);
    const beforeNotifications = new Set(notificationStore.getSnapshot().map((item) => item.key));

    const pending = mounted.hook.generateLesson(l1);
    await flush(3);
    const busyCountBeforeUnmount = mounted.busyCalls.length;

    await unmountIfNeeded();
    tasksGate.resolve([taskRow('l1', 'failed', 'provider timeout')]);
    await pending;
    await flush(3);

    const newNotifications = notificationStore
      .getSnapshot()
      .filter((item) => !beforeNotifications.has(item.key));
    expect(newNotifications).toEqual([]);
    expect(mounted.busyCalls.length).toBe(busyCountBeforeUnmount);
    expect(mounted.conflicts()).toBe(0);
  });

  test('下一课预生成（prefetchLesson）轮询期间卸载：中止预生成轮询且不再调用 load', async () => {
    const prefetchPollGate = deferred<LearningGenerationTaskView[]>();
    let pollCalls = 0;
    const generatedIds: string[] = [];
    learningApi.generateLesson = async (id) => {
      generatedIds.push(id);
      return {
        task_key: `lesson:course-1:${id}`,
        lesson_id: id,
        course_id: 'course-1',
        state: 'running',
        poll: '/api/learning/generation-tasks',
      };
    };
    learningApi.generationTasks = () => {
      pollCalls += 1;
      if (pollCalls === 1) return Promise.resolve([taskRow('l1', 'done')]);
      return prefetchPollGate.promise;
    };

    const mounted = await mountHook();
    const l1 = lessonFixture('l1', '课时一', false);
    const l2 = lessonFixture('l2', '课时二', false);

    // l1 完成 → load() 1 次 → 触发 l2 预生成并停在 prefetchPollGate。
    await mounted.hook.generateLesson(l1, [l1, l2]);
    await flush(4);
    expect(mounted.loads()).toBe(1);
    expect(generatedIds).toEqual(['l1', 'l2']);
    expect(pollCalls).toBe(2);

    // 预生成轮询期间卸载。
    await unmountIfNeeded();
    // 卸载后预生成任务 done 返回。
    prefetchPollGate.resolve([taskRow('l2', 'done')]);
    await flush(4);

    // load 不应因已卸载组件的预生成完成而被再次调用。
    expect(mounted.loads()).toBe(1);
  });

  test('切课（courseId 从 course-1 切到 course-2，组件保持挂载）：立刻中止旧课轮询并清空旧课 busyId', async () => {
    let pollReads = 0;
    const generatedIds: string[] = [];
    learningApi.generateLesson = async (id) => {
      generatedIds.push(id);
      return {
        task_key: `lesson:course-1:${id}`,
        lesson_id: id,
        course_id: 'course-1',
        state: 'running',
        poll: '/api/learning/generation-tasks',
      };
    };
    learningApi.generationTasks = async () => {
      pollReads += 1;
      return [taskRow('l1', 'running')];
    };

    const mounted = await mountHook('course-1');
    const l1 = lessonFixture('l1', '课时一', false);
    const l2 = lessonFixture('l2', '课时二', false);

    const timersBefore = new Set(longTimers.keys());
    const pending = mounted.hook.generateLesson(l1, [l1, l2]);
    await flush(4);
    expect(pollReads).toBe(1);
    const pollTimers = [...longTimers.keys()].filter((handle) => !timersBefore.has(handle));
    expect(pollTimers.length).toBe(1);

    // 切课（组件不卸载，仅 courseId 变更）。
    await mounted.rerenderCourse('course-2');
    const outcome = await Promise.race([
      pending.then(() => 'settled' as const),
      new Promise<'hung'>((resolve) => realSetTimeout(() => resolve('hung'), 80)),
    ]);
    await flush(3);

    expect(outcome).toBe('settled');
    expect(pollTimers.filter((handle) => longTimers.has(handle)).length).toBe(0);
    expect(pollReads).toBe(1);
    expect(mounted.loads()).toBe(0);
    expect(generatedIds).toEqual(['l1']);
    expect(mounted.busyCalls[mounted.busyCalls.length - 1]).toBeNull();
  });
});
