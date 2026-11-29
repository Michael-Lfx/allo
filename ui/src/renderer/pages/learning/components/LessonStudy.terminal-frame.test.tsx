/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** LessonBlock 课时通道终态帧（sf4 R-a）：按需生成课时的行内迷你进度行由
 * `learning.lesson-generation` 帧驱动，终态帧清空文本、停表。终态集必须与
 * 前端相位单源（phaseMeta）的核心四态对齐——此前只认 completed / failed，
 * cancelled 帧到了进度行不收（取消后仍挂着「规划节清单 · 3:21」）。
 * jsdom 宿主（LessonStudy.activity-delete.test 同仪式）；WS 边界用可控哑
 * WebSocket（httpBridge.test 的 ResilienceFakeWebSocket 同款）：真 ipcBridge
 * 在订阅时建连，用例推 message 帧（发射器的 emit 是空操作）。 */
import * as bunTest from 'bun:test';
const { describe, expect, test } = bunTest;
// The pinned bun-types in this checkout predate the afterAll declaration
// (same stale-types gap as CourseWorkspace.quiz-entry.test.tsx).
const afterAll = (bunTest as unknown as { afterAll: (callback: () => void) => void }).afterAll;
// @ts-expect-error jsdom has no bundled declarations and @types/jsdom is absent.
import { JSDOM } from 'jsdom';
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { createInstance } from 'i18next';
import { I18nextProvider, initReactI18next } from 'react-i18next';
import { MemoryRouter } from 'react-router-dom';

import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
// Arco 2.66 + React 19：确认框等 copyRender 面需要 main.tsx 同款适配引导。
import '@arco-design/web-react/lib/_util/react-19-adapter';
// LearningModelSelector → useEffectiveModelTier → useCloudAuth 需要 Provider；
// 用真实 Provider（其 ipc effects 在测试宿主失败即降级、被 catch），不 mock
// （bun 的 mock.module 进程全局常驻，污染 test:ui 全套件——同波测试纪律）。
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import type { Lesson } from '../types';
import { LessonBlock } from './LessonStudy';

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
  'HTMLIFrameElement',
  'HTMLBodyElement',
  'HTMLInputElement',
  'Element',
  'Node',
  'Event',
  'MouseEvent',
  'localStorage',
  'sessionStorage',
  'getComputedStyle',
  'MutationObserver',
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

// ── 可控哑 WebSocket ────────────────────────────────────────────────────────
class ControlledWebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  static instances: ControlledWebSocket[] = [];

  readyState = ControlledWebSocket.CONNECTING;
  private readonly listeners = new Map<string, Array<(event: unknown) => void>>();

  constructor() {
    ControlledWebSocket.instances.push(this);
  }

  addEventListener(type: string, listener: (event: unknown) => void) {
    const list = this.listeners.get(type) ?? [];
    list.push(listener);
    this.listeners.set(type, list);
  }

  removeEventListener() {}

  send() {}

  close() {
    this.readyState = ControlledWebSocket.CLOSING;
  }

  dispatch(type: string, event: unknown) {
    if (type === 'open') this.readyState = ControlledWebSocket.OPEN;
    for (const listener of this.listeners.get(type) ?? []) listener(event);
  }
}
previousGlobals['WebSocket'] = globals['WebSocket'];
globals['WebSocket'] = ControlledWebSocket;

let root: Root | null = null;
const container = win.document.getElementById('root') as HTMLElement;

afterAll(async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  for (const [key, value] of Object.entries(previousGlobals)) {
    if (value === undefined) delete globals[key];
    else globals[key] = value;
  }
});

const initTestI18n = async () => {
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: 'zh-CN',
    fallbackLng: 'zh-CN',
    resources: { 'zh-CN': { translation: { learning: learningZh } } },
    interpolation: { escapeValue: false },
  });
  return instance;
};

const noop = () => undefined;

/** 未生成的课时：LessonBlock 渲染「生成课时内容」入口 + 行内进度行。 */
const lessonFixture = (): Lesson =>
  ({
    id: 'lesson-1',
    title: '值存储位置',
    summary: '',
    purpose: '',
    intent: '',
    scope: '',
    position: 0,
    generated: false,
    est: 10,
    source: null,
    sources: [],
    status: 'not_started',
    activities: [],
    sections: [],
  }) as unknown as Lesson;

const flush = async (rounds = 4) => {
  for (let index = 0; index < rounds; index += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
};

const mountLessonBlock = async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
  const instance = await initTestI18n();
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <CloudAuthProvider>
          <MemoryRouter>
            <LessonBlock
              lesson={lessonFixture()}
              sourceKbId={null}
              busyId={null}
              attemptResults={{}}
              onProgress={noop}
              onAttempt={noop}
              onGenerate={noop}
              onRefresh={noop}
            />
          </MemoryRouter>
        </CloudAuthProvider>
      </I18nextProvider>
    );
  });
  await flush();
};

/** 服务端推一帧课时流（信封同 httpBridge 的消息格式）。 */
const sendLessonFrame = async (data: Record<string, unknown>) => {
  const socket = ControlledWebSocket.instances.at(-1);
  if (!socket) throw new Error('LessonBlock did not subscribe to the lesson channel');
  await act(async () => {
    socket.dispatch('message', {
      data: JSON.stringify({ name: 'learning.lesson-generation', data }),
    });
    await Promise.resolve();
  });
  await flush(2);
};

describe('LessonBlock 课时通道终态帧', () => {
  for (const phase of ['completed', 'failed', 'cancelled']) {
    test(`${phase} 终态帧：进度行清空（与核心四态对齐）`, async () => {
      await mountLessonBlock();
      // 生成起步 → 节进度帧：行内出现进度行。
      await sendLessonFrame({ phase: 'started', lesson_id: 'lesson-1' });
      await sendLessonFrame({ phase: 'plan', lesson_id: 'lesson-1', index: 1, total: 3 });
      expect(container.textContent).toContain('规划节清单');

      await sendLessonFrame({ phase, lesson_id: 'lesson-1' });

      expect(container.textContent).not.toContain('规划节清单');
    });
  }

  test('别的课时的 cancelled 帧不碰本课时的进度行', async () => {
    await mountLessonBlock();
    await sendLessonFrame({ phase: 'plan', lesson_id: 'lesson-1', index: 1, total: 3 });
    expect(container.textContent).toContain('规划节清单');

    await sendLessonFrame({ phase: 'cancelled', lesson_id: 'lesson-of-another-course' });

    expect(container.textContent).toContain('规划节清单');
  });
});
