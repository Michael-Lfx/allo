/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 已会声明的真取消（sf10 R-c）：声明进行中（注册表在途行 / 本地发起）显
 * 示取消钮（按任务键取消端点，queued 与 running 都认）；原 declare 请求以
 * 409「生成已被用户取消」收尾时走中性提示，不再弹红色「已会声明失败」。
 * jsdom 宿主：LearningGraphWorkspace.regenerate-conflict.test 同仪式 +
 * GateCoverage.declare.test 的确认框仪式（Modal.confirm 的 copyRender 面）；
 * toast 断言读进程全局 notificationStore；WebSocket 换哑插座。 */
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

import '@arco-design/web-react/lib/_util/react-19-adapter';
import { BackendHttpError } from '@/common/adapter/httpBridge';
import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage, notificationStore } from '@/renderer/components/notifications';
// LearningModelSelector → useEffectiveModelTier → useCloudAuth 需要 Provider；
// 用真实 Provider（其 ipc effects 在测试宿主失败即降级、被 catch），不 mock
// （bun 的 mock.module 进程全局常驻，污染 test:ui 全套件——同波测试纪律）。
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { learningApi } from '../api';
import type { CourseDetail, StructureView, TerrainView } from '../types';
import LearningGraphWorkspace from './LearningGraphWorkspace';

// ── jsdom 宿主（regenerate-conflict / declare 两份仪式合并） ────────────────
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

/** 等 Arco 自己销毁确认框（独立 React root，按 CSSTransition 节拍收尾）：
 * 收尾期间它还要用 window / document，必须在本文件的 jsdom 宿主拆除之前
 * 跑完（GateCoverage.declare.test 同仪式）。 */
const waitForConfirmModalsToClose = async () => {
  for (let round = 0; round < 60 && win.document.body.querySelector('.arco-modal'); round += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
  }
  expect(win.document.body.querySelector('.arco-modal')).toBeNull();
  for (let round = 0; round < 10; round += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
  }
};

afterAll(async () => {
  await waitForConfirmModalsToClose();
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

// ── 夹具：零节点图课程（学习 Tab 落 DeclarationWindow → 过门自检卡） ────────
const terrain: TerrainView = {
  learner_basis_assumed: '',
  disclaimer: '',
  doors: [
    { id: 'G1', criterion: '能独立完成项目起步', kind: 'hard', covered_blocks: 1 },
  ],
};

const structure: StructureView = {
  scalars: {
    goal: '',
    goal_type: 'capability',
    proficiency_statement: '',
    domain_type: 'engineering',
    form_reference: '',
    source_tier: 'catalog',
    generated_by: '',
    disclaimer: '',
  },
  domain: {
    core_definition: '',
    includes: [],
    excludes: [],
    prerequisite_doors: [],
    audience: '',
    scenarios: [],
    granularity: '',
  },
  spines: [],
  blocks: [
    {
      name: '项目起步',
      slug: 'block-01',
      spine: '主线一',
      stage: 'basic',
      note: '',
      layer: 0,
      no_prereq: true,
      door_refs: ['G1'],
    },
  ],
  edges: [],
  gaps: [],
  quality: [],
  groups: [],
  block_names: ['项目起步'],
  matrix: [],
  hubs: [],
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
      total_lessons: 0,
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
    modules: [],
    next_lesson_id: null,
    due_review_count: 0,
    overloaded_lessons: 0,
    graph: {
      goal: '冒烟目标',
      recommended: [],
      blocked: [],
      ready_count: 0,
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
  declareBasis: learningApi.declareBasis,
  cancelGenerationTask: learningApi.cancelGenerationTask,
};

const activeBasisTask = () => ({
  key: 'basis_declare:course-graph-1:-',
  kind: 'basis_declare',
  course_id: 'course-graph-1',
  node_id: null,
  topic: '已会声明',
  state: 'running',
  step: 'declare',
  detail: null,
  elapsed_secs: 3,
  queued_at_ms: null,
  queue_position: null,
});

/** 挂载零节点图工作区：结构投影给完整结构 + 地形（过门自检卡在场）；
 * declareBasis / cancelGenerationTask / generationTasks 按用例注入。 */
const mountGraphWorkspace = async (
  patches: {
    generationTasks?: typeof learningApi.generationTasks;
    declareBasis?: typeof learningApi.declareBasis;
    cancelGenerationTask?: typeof learningApi.cancelGenerationTask;
  },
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
  learningApi.graphStructure = async () => ({
    course_id: 'course-graph-1',
    structure,
    terrain,
    generated_at: 1,
    mounts: null,
  });
  learningApi.basisView = async () => ({
    course_id: 'course-graph-1',
    doors: [],
    blocks: [],
    concepts: [],
    unresolved_concept_ids: [],
    declarations: 0,
    enabled: true,
  });
  learningApi.generationTasks = patches.generationTasks ?? (async () => []);
  learningApi.growthVerdict = async () => {
    throw new Error('off (test fixture)');
  };
  learningApi.graphHistory = async () => ({ batches: [] });
  learningApi.systemActions = async () => [];
  learningApi.declareBasis = patches.declareBasis ?? (async () => {
    throw new Error('off (test fixture)');
  });
  learningApi.cancelGenerationTask = patches.cancelGenerationTask ?? (async () => {
    throw new Error('off (test fixture)');
  });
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
  // 挂载期读数落定（结构投影 + 注册表快照到达后过门自检卡才渲染）。
  for (let i = 0; i < 6; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
};

const buttonWithText = (text: string): HTMLButtonElement | null =>
  Array.from(container.querySelectorAll('button')).find(
    (button) => (button.textContent ?? '').includes(text)
  ) ?? null;

const newToastsSince = (keys: Set<string>) =>
  notificationStore.getSnapshot().filter((record) => !keys.has(record.key));

const conflict409 = (details: Record<string, unknown>) =>
  new BackendHttpError({
    method: 'POST',
    path: '/api/learning/courses/course-graph-1/basis/declare',
    status: 409,
    body: {
      success: false,
      error: 'Conflict: 生成已被用户取消',
      code: 'CONFLICT',
      details,
    },
  });

/** 勾选门口 → 点声明钮 → 确认框出现 → 点「确认声明」。确认框是
 * Modal.confirm 的 copyRender 独立 root（createRoot 异步渲染 +
 * CSSTransition），大组件树下落 DOM 需要几拍——轮询等它。 */
const declareThroughModal = async (locale: 'zh-CN' | 'en-US' = 'zh-CN') => {
  const checkbox = container.querySelector('input[type="checkbox"]') as HTMLInputElement | null;
  if (!checkbox) throw new Error('door checkbox not found');
  await act(async () => {
    checkbox.click();
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
  const base =
    locale === 'en-US'
      ? learningEn.learningGraphBasisDeclareButton.split('{{')[0].trim()
      : '声明已会';
  const trigger = buttonWithText(base);
  if (!trigger) throw new Error('declare button not found');
  await act(async () => {
    trigger.click();
  });
  let modal: Element | null = null;
  for (let round = 0; round < 30 && !modal; round += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 100));
    });
    modal = win.document.body.querySelector('.arco-modal');
  }
  if (!modal) throw new Error('confirm dialog not found');
  const ok = modal.querySelector('.arco-btn-primary') as HTMLButtonElement | null;
  if (!ok) throw new Error('confirm OK button not found');
  await act(async () => {
    ok.click();
    await new Promise((resolve) => setTimeout(resolve, 100));
  });
};

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
  for (const [key, value] of Object.entries(realApi)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
  await waitForConfirmModalsToClose();
  // toast 落 notificationStore 是进程全局（AppMessage 无宿主也可入队），
  // 清场防跨用例渗漏（soft-gate.test 同仪式）。
  AppMessage.clear();
});

describe('已会声明的真取消（sf10 R-c）', () => {
  test('注册表在跑 basis_declare（running）→ 取消钮在场；点击按任务键取消', async () => {
    const cancelledKeys: string[] = [];
    await mountGraphWorkspace({
      generationTasks: async () => [activeBasisTask()],
      cancelGenerationTask: async (key: string) => {
        cancelledKeys.push(key);
        return { state: 'cancelled' };
      },
    });
    const cancel = buttonWithText(learningZh.genCancel);
    expect(cancel).not.toBeNull();
    await act(async () => {
      cancel!.click();
    });
    for (let i = 0; i < 6; i += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    }
    expect(cancelledKeys).toEqual(['basis_declare:course-graph-1:-']);
  });

  test('注册表排队中 basis_declare（queued）→ 取消钮同样在场', async () => {
    await mountGraphWorkspace({
      generationTasks: async () => [{ ...activeBasisTask(), state: 'queued' }],
    });
    expect(buttonWithText(learningZh.genCancel)).not.toBeNull();
  });

  test('declare 以 409「生成已被用户取消」收尾 → 中性提示，不弹红色失败（zh）', async () => {
    await mountGraphWorkspace({
      declareBasis: async () => {
        throw conflict409({ kind: 'generation.cancelled' });
      },
    });
    const keysBefore = new Set(notificationStore.getSnapshot().map((record) => record.key));
    await declareThroughModal();
    const toasts = newToastsSince(keysBefore);
    expect(toasts.length).toBe(1);
    expect(toasts[0].level).toBe('info');
    expect(toasts[0].content).toBe(learningZh.learningGraphBasisDeclareCancelled);
    expect(String(toasts[0].content)).toContain('未写入');
  });

  test('en-US：取消提示走英文词典句，零中文', async () => {
    await mountGraphWorkspace(
      {
        declareBasis: async () => {
          throw conflict409({ kind: 'generation.cancelled' });
        },
      },
      'en-US'
    );
    const keysBefore = new Set(notificationStore.getSnapshot().map((record) => record.key));
    await declareThroughModal('en-US');
    const toasts = newToastsSince(keysBefore);
    expect(toasts.length).toBe(1);
    expect(toasts[0].level).toBe('info');
    expect(toasts[0].content).toBe(learningEn.learningGraphBasisDeclareCancelled);
    expect(String(toasts[0].content)).not.toMatch(/[\u4e00-\u9fff]/);
  });
});
