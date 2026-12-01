/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 结构「生成」失败 toast 的 409 分流（sf5 R-b）：此前任何 409 都显示「结构
 * 生成已在进行中」——把已归档 / 未配置 / 已取消等永久性条件说成瞬时忙。
 * 现在只有同类生成确实在跑（`isGenerationConflict`，报文含 already running）
 * 才用专门句（非阻塞 warning）；其余 409 走 errorMessage 按原因码映射。
 * jsdom 宿主：LearningGraphWorkspace.quiz-entry.test 同仪式——挂载期读数
 * 一概打补丁并还原（HTTP 边界）；regenerateGraphStructure 按用例注入拒绝；
 * toast 断言读进程全局 notificationStore（AppMessage 无宿主也可入队，
 * soft-gate.test 同仪式）；WebSocket 换哑插座。 */
import * as bunTest from 'bun:test';
const { afterEach, describe, expect, test } = bunTest;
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

import { BackendHttpError } from '@/common/adapter/httpBridge';
import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage, notificationStore } from '@/renderer/components/notifications';
// LearningModelSelector → useEffectiveModelTier → useCloudAuth 需要 Provider；
// 用真实 Provider（其 ipc effects 在测试宿主失败即降级、被 catch），不 mock
// （bun 的 mock.module 进程全局常驻，污染 test:ui 全套件——同波测试纪律）。
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { learningApi } from '../api';
import type { CourseDetail } from '../types';
import LearningGraphWorkspace from './LearningGraphWorkspace';

// ── jsdom 宿主（LearningGraphWorkspace.quiz-entry.test 同仪式） ─────────────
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
// 哑 WebSocket：构造即挂起（永不 open/error），事件订阅链路在测试宿主保持
// 惰性——重连/看门狗定时器随订阅注销（afterAll 卸载）一并清理。
class InertWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  CONNECTING = 0;
  OPEN = 1;
  CLOSING = 2;
  CLOSED = 3;
  readyState = 0;
  addEventListener = () => undefined;
  removeEventListener = () => undefined;
  send = () => undefined;
  close = () => undefined;
}
previousGlobals['WebSocket'] = globals['WebSocket'];
globals['WebSocket'] = InertWebSocket;

const raf = (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 16) as unknown as number;
globals.requestAnimationFrame = raf;
globals.cancelAnimationFrame = (id: number) => clearTimeout(id);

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

const initTestI18n = async (locale: 'zh-CN' | 'en-US' = 'zh-CN') => {
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: locale,
    fallbackLng: 'zh-CN',
    resources: {
      'zh-CN': { translation: { learning: learningZh } },
      'en-US': { translation: { learning: learningEn } },
    },
    interpolation: { escapeValue: false },
  });
  return instance;
};

const graphDetail = (): CourseDetail =>
  ({
    course: {
      id: 'course-graph-1',
      title: '图课程',
      description: '',
      domain: '',
      source_kb_id: null,
      source_kb_ids: [],
      version: 1,
      enrolled: true,
      total_lessons: 1,
      completed_lessons: 0,
      skipped_lessons: 0,
      enabled: true,
      settled_or_completed: 0,
      due_today: 0,
      total_xp: null,
      updated_at: 0,
      tags: [],
      course_kind: 'learning_graph',
      learning_goal: null,
      sampling: null,
      source_plan: null,
    },
    enrollment_id: null,
    modules: [
      {
        id: 'm1',
        title: '学习图',
        description: '',
        position: 0,
        lessons: [
          {
            id: 'l1',
            title: '节点甲',
            summary: '',
            purpose: '',
            intent: '',
            scope: '',
            position: 0,
            generated: true,
            est: 10,
            source: null,
            sources: [],
            status: 'not_started',
            activities: [],
            sections: [],
          },
        ],
      },
    ],
    next_lesson_id: null,
    due_review_count: 0,
    overloaded_lessons: 0,
    graph: {
      goal: '冒烟目标',
      recommended: ['l1'],
      blocked: [],
      ready_count: 1,
      ready_target: 7,
      ready_trigger: 3,
      growth_running: false,
    },
  }) as unknown as CourseDetail;

const noop = () => undefined;

const realApi = {
  quizProgress: learningApi.quizProgress,
  graphStructure: learningApi.graphStructure,
  basisView: learningApi.basisView,
  generationTasks: learningApi.generationTasks,
  growthVerdict: learningApi.growthVerdict,
  graphHistory: learningApi.graphHistory,
  systemActions: learningApi.systemActions,
  regenerateGraphStructure: learningApi.regenerateGraphStructure,
};

/** 挂载图工作区：结构投影给 Missing 空投影（「生成知识结构」入口在场），
 * 挂载期其余读数统一打离场补丁（growthVerdict 必须拒绝，防自动补批 POST
 * 真发）；regenerateGraphStructure 按用例注入。 */
const mountGraphWorkspace = async (
  regenerate: typeof learningApi.regenerateGraphStructure,
  locale: 'zh-CN' | 'en-US' = 'zh-CN'
) => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
  learningApi.quizProgress = async () => ({ settled_count: 0, trigger_count: 6, due: false });
  learningApi.graphStructure = async () =>
    ({ course_id: 'course-graph-1', structure: null, terrain: null, generated_at: null, mounts: null });
  learningApi.basisView = async () => {
    throw new Error('off (test fixture)');
  };
  learningApi.generationTasks = async () => [];
  learningApi.growthVerdict = async () => {
    throw new Error('off (test fixture)');
  };
  learningApi.graphHistory = async () => ({ batches: [] });
  learningApi.systemActions = async () => [];
  learningApi.regenerateGraphStructure = regenerate;
  const instance = await initTestI18n(locale);
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <CloudAuthProvider>
          <MemoryRouter>
            <LearningGraphWorkspace
              detail={graphDetail()}
              busyId={null}
              attemptResults={{}}
              quizProgressToken={0}
              onBack={noop}
              onProgress={noop}
              onAttempt={noop}
              onGenerate={noop}
              onStartQuiz={noop}
              onStartWeakReview={noop}
              onRefresh={noop}
            />
          </MemoryRouter>
        </CloudAuthProvider>
      </I18nextProvider>
    );
  });
  // 挂载期读数落定（结构投影到达后「生成知识结构」入口才渲染）。
  for (let i = 0; i < 4; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
};

const buttonWithText = (text: string): HTMLButtonElement | null => {
  const buttons = Array.from(container.querySelectorAll('button'));
  return buttons.find((button) => (button.textContent ?? '').includes(text)) ?? null;
};

const newToastsSince = (keys: Set<string>) =>
  notificationStore.getSnapshot().filter((record) => !keys.has(record.key));

const conflict409 = (body: Record<string, unknown>) =>
  new BackendHttpError({
    method: 'POST',
    path: '/api/learning/courses/course-graph-1/graph/structure/regenerate',
    status: 409,
    body,
  });

afterEach(() => {
  for (const [key, value] of Object.entries(realApi)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
  // toast 落 notificationStore 是进程全局（AppMessage 无宿主也可入队），
  // 清场防跨用例渗漏（soft-gate.test 同仪式）。
  AppMessage.clear();
});

describe('LearningGraphWorkspace「生成知识结构」失败的 409 分流（sf5 R-b）', () => {
  test('归档课的 409 → 错误 toast 说「这门课已归档」，不再是「结构生成已在进行中」', async () => {
    let calls = 0;
    await mountGraphWorkspace(async () => {
      calls += 1;
      throw conflict409({
        success: false,
        error: 'Conflict: 课程已归档，恢复后可继续学习',
        code: 'CONFLICT',
        details: { kind: 'course.archived' },
      });
    });
    const generate = buttonWithText(learningZh.learningGraphStructureGenerate);
    expect(generate).not.toBeNull();
    const keysBefore = new Set(notificationStore.getSnapshot().map((record) => record.key));
    await act(async () => {
      generate!.click();
    });
    for (let i = 0; i < 4; i += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    }
    expect(calls).toBe(1);
    const toasts = newToastsSince(keysBefore);
    expect(toasts.length).toBe(1);
    expect(toasts[0].level).toBe('error');
    expect(toasts[0].title).toBe(learningZh.learningGraphStructureFailed);
    expect(toasts[0].content).toBe('这门课已归档，恢复后才能继续');
    expect(String(toasts[0].content)).not.toBe(learningZh.learningGraphStructureConflict);
    expect(String(toasts[0].content)).not.toBe(learningZh.conflictBusy);
  });

  test('同类生成确实在跑（already running）→ 沿用「结构生成已在进行中」专门句（warning，零改动）', async () => {
    await mountGraphWorkspace(async () => {
      throw conflict409({
        success: false,
        error: 'Conflict: course generation for this source is already running (kb:math)',
        code: 'CONFLICT',
      });
    });
    const keysBefore = new Set(notificationStore.getSnapshot().map((record) => record.key));
    await act(async () => {
      buttonWithText(learningZh.learningGraphStructureGenerate)!.click();
    });
    for (let i = 0; i < 4; i += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    }
    const toasts = newToastsSince(keysBefore);
    expect(toasts.length).toBe(1);
    expect(toasts[0].level).toBe('warning');
    expect(toasts[0].content).toBe(learningZh.learningGraphStructureConflict);
  });

  test('en-US：归档课的 409 走英文词典句，零中文', async () => {
    await mountGraphWorkspace(
      async () => {
        throw conflict409({
          success: false,
          error: 'Conflict: 课程已归档，恢复后可继续学习',
          code: 'CONFLICT',
          details: { kind: 'course.archived' },
        });
      },
      'en-US'
    );
    const keysBefore = new Set(notificationStore.getSnapshot().map((record) => record.key));
    await act(async () => {
      buttonWithText(learningEn.learningGraphStructureGenerate)!.click();
    });
    for (let i = 0; i < 4; i += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    }
    const toasts = newToastsSince(keysBefore);
    expect(toasts.length).toBe(1);
    expect(toasts[0].content).toBe('This course is archived. Restore it to continue.');
    expect(String(toasts[0].content)).not.toMatch(/[\u4e00-\u9fff]/);
  });
});
