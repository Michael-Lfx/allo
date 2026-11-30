/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 空态分叉（sf22 R-a）：推荐集为空时按真实原因分诊，不再一句「暂无可学
 * 的节点」兜三种情况——
 * ① 全部学完 → 「本课已学完」；
 * ② 全部满足但含跳过 → 中性兜底（如实，不说「学完」，R11）；
 * ③ 被 R 软闸挡住（graph.blocked 非空，订正节：非 sf20 gap）→ 指向薄弱
 *    供给节点 + 内容区行动入口（订正节：不依赖可折叠头部可见）。
 * 另盖 R-b：节点行时长读数带「约 …（估）」轻注、「?? 10」兜底不上屏。
 * jsdom 宿主：LearningGraphWorkspace.soft-gate.test 同仪式（挂载期读数
 * 一概打补丁并还原；WebSocket 换哑插座）。 */
import * as bunTest from 'bun:test';
const { afterEach, beforeEach, describe, expect, test } = bunTest;
// The pinned bun-types in this checkout predate the afterAll declaration
// (same stale-types gap as LearningGraphWorkspace.soft-gate.test.tsx).
const afterAll = (bunTest as unknown as { afterAll: (callback: () => void) => void }).afterAll;
// @ts-expect-error jsdom has no bundled declarations and @types/jsdom is absent.
import { JSDOM } from 'jsdom';
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { createInstance } from 'i18next';
import { I18nextProvider, initReactI18next } from 'react-i18next';
import { MemoryRouter } from 'react-router-dom';

import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage } from '@/renderer/components/notifications';
// LearningModelSelector → useEffectiveModelTier → useCloudAuth 需要 Provider；
// 用真实 Provider（其 ipc effects 在测试宿主失败即降级、被 catch），不 mock。
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { learningApi } from '../api';
import type { CourseDetail, GraphBlockedView } from '../types';
import LearningGraphWorkspace from './LearningGraphWorkspace';

// ── jsdom 宿主（LearningGraphWorkspace.soft-gate.test 同仪式） ─────────────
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
// 哑 WebSocket：构造即挂起（永不 open/error）——事件订阅链路在测试宿主保持惰性。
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

const lesson = (id: string, title: string, status: string) =>
  ({
    id,
    title,
    summary: '',
    purpose: '',
    intent: '',
    scope: '',
    position: 0,
    generated: true,
    est: 10,
    source: null,
    sources: [],
    status,
    activities: [],
    sections: [],
  }) as unknown as CourseDetail['modules'][number]['lessons'][number];

/** 盘面：推荐集缺省恒空（primaryReadyId = null → 主推荐卡走空态臂）。三臂
 * 经 lessons 状态与 blocked 注入切换：
 * - blocked 臂：l3/l4 被挡（结构就绪但供给 l2 已遗忘）；
 * - completed 臂：全部 completed；
 * - skipped 臂：l1 completed + l2 skipped（满足集含跳过，R11 中性臂）。
 * recommended 可注入非空盘面（R-b 时长读数探针用）。 */
const detail = (options?: {
  statuses?: Array<[string, string, string]>;
  blocked?: GraphBlockedView[];
  recommended?: string[];
}): CourseDetail => ({
  course: {
    id: 'course-empty-1',
    title: '空态课程',
    description: '',
    domain: '',
    source_kb_id: null,
    source_kb_ids: [],
    version: 1,
    enrolled: true,
    total_lessons: options?.statuses?.length ?? 4,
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
      lessons: (options?.statuses ?? [
        ['l1', '节点甲', 'not_started'],
        ['l2', '节点乙', 'completed'],
        ['l3', '节点丙', 'not_started'],
        ['l4', '节点丁', 'not_started'],
      ]).map(([id, title, status]) => lesson(id, title, status)),
    },
  ],
  next_lesson_id: null,
  due_review_count: 0,
  overloaded_lessons: 0,
  graph: {
    goal: '冒烟目标',
    recommended: options?.recommended ?? [],
    blocked: options?.blocked ?? [],
    ready_count: 0,
    ready_target: 7,
    ready_trigger: 3,
    growth_running: false,
  },
}) as unknown as CourseDetail;

const defaultBlocked: GraphBlockedView[] = [
  { lesson_id: 'l3', title: '节点丙', supplier_lesson_id: 'l2', supplier_title: '节点乙', r: 0.61, due_count: 3 },
];

const noop = () => undefined;

const mountGraphWorkspace = async (options?: {
  statuses?: Array<[string, string, string]>;
  blocked?: GraphBlockedView[];
  recommended?: string[];
  onStartWeakReview?: (nodeIds: string[]) => void;
}) => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
  learningApi.quizProgress = async () => ({ settled_count: 8, trigger_count: 6, due: false });
  learningApi.graphStructure = async () =>
    ({ course_id: 'course-empty-1', structure: null, terrain: null, generated_at: null, mounts: null });
  learningApi.basisView = async () => {
    throw new Error('off (test fixture)');
  };
  learningApi.generationTasks = async () => [];
  learningApi.growthVerdict = async () => {
    throw new Error('off (test fixture)');
  };
  learningApi.graphHistory = async () => ({ batches: [] });
  learningApi.systemActions = async () => [];
  const instance = await initTestI18n();
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <CloudAuthProvider>
          <MemoryRouter>
            <LearningGraphWorkspace
              detail={detail(options)}
              busyId={null}
              attemptResults={{}}
              quizProgressToken={0}
              onBack={noop}
              onProgress={noop}
              onAttempt={noop}
              onGenerate={noop}
              onStartQuiz={noop}
              onStartWeakReview={options?.onStartWeakReview ?? noop}
              onRefresh={noop}
            />
          </MemoryRouter>
        </CloudAuthProvider>
      </I18nextProvider>
    );
  });
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
};

const realApi = {
  quizProgress: learningApi.quizProgress,
  graphStructure: learningApi.graphStructure,
  basisView: learningApi.basisView,
  generationTasks: learningApi.generationTasks,
  growthVerdict: learningApi.growthVerdict,
  graphHistory: learningApi.graphHistory,
  systemActions: learningApi.systemActions,
};

afterEach(() => {
  for (const [key, value] of Object.entries(realApi)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
  AppMessage.clear();
});

// 头部折叠态落在 localStorage（per-course 持久层）——用例间清场，防「收起
// 头部」用例的持久态渗漏进后续挂载。
beforeEach(() => {
  win.localStorage.clear();
});

const buttonWithText = (text: string): HTMLButtonElement | null => {
  const buttons = Array.from(container.querySelectorAll('button'));
  return buttons.find((button) => (button.textContent ?? '').includes(text)) ?? null;
};

describe('推荐集空态分叉（sf22 R-a）', () => {
  test('软闸臂：blocked 非空 → 指向薄弱供给节点，旧句「暂无可学的节点」退场', async () => {
    await mountGraphWorkspace({ blocked: defaultBlocked });
    const text = container.textContent ?? '';
    expect(text).toContain('建议先复习');
    // 指向被挡原因：薄弱供给节点名上屏（graph.blocked 数据源）
    expect(text).toContain('节点乙');
    expect(text).not.toContain('暂无可学的节点');
    // 内容区行动入口（订正节：不依赖可折叠头部可见）
    expect(buttonWithText('复习薄弱节点')).not.toBeNull();
  });

  test('软闸臂行动闭环：内容区「复习薄弱节点」点击回调携带供给节点集', async () => {
    const captured: string[][] = [];
    await mountGraphWorkspace({ blocked: defaultBlocked, onStartWeakReview: (ids) => captured.push(ids) });
    const action = buttonWithText('复习薄弱节点');
    expect(action).not.toBeNull();
    await act(async () => {
      action!.click();
      await Promise.resolve();
    });
    expect(captured).toEqual([['l2']]);
  });

  test('软闸臂：头部折叠后内容区入口仍在（真无出路订正）', async () => {
    await mountGraphWorkspace({ blocked: defaultBlocked });
    const collapse = buttonWithText('收起头部');
    expect(collapse).not.toBeNull();
    await act(async () => {
      collapse!.click();
      await Promise.resolve();
    });
    const text = container.textContent ?? '';
    expect(text).toContain('建议先复习');
    expect(buttonWithText('复习薄弱节点')).not.toBeNull();
  });

  test('学完臂：全部 completed → 「本课已学完」，不再兜「暂无可学的节点」', async () => {
    await mountGraphWorkspace({
      statuses: [
        ['l1', '节点甲', 'completed'],
        ['l2', '节点乙', 'completed'],
      ],
    });
    const text = container.textContent ?? '';
    expect(text).toContain('本课已学完');
    expect(text).not.toContain('暂无可学的节点');
    expect(text).not.toContain('已跳过');
  });

  test('跳过臂：满足集含 skipped → 中性兜底（不说「学完」），R11', async () => {
    await mountGraphWorkspace({
      statuses: [
        ['l1', '节点甲', 'completed'],
        ['l2', '节点乙', 'skipped'],
      ],
    });
    const text = container.textContent ?? '';
    expect(text).toContain('部分节点已跳过');
    expect(text).not.toContain('本课已学完');
    expect(text).not.toContain('暂无可学的节点');
  });

  test('R-b：节点行与正文时长读数带「约 …（估）」轻注', async () => {
    // 非空推荐盘面：主推荐卡、其他可学行与正文头部都渲染时长读数（est = 10）
    await mountGraphWorkspace({
      statuses: [
        ['l1', '节点甲', 'not_started'],
        ['l2', '节点乙', 'completed'],
        ['l3', '节点丙', 'not_started'],
      ],
      recommended: ['l1', 'l3'],
    });
    const text = container.textContent ?? '';
    expect(text).toContain('约 10 分钟（估）');
    // 轻注在两处消费面一致出现：主推荐卡行与正文头部行。
    expect(text.split('约 10 分钟（估）').length - 1).toBeGreaterThanOrEqual(2);
  });
});
