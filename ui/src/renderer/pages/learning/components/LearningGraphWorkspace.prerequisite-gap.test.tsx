/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** sf20 前置缺口提示位（情形 A「建议先学 X」，零 LLM 零重排）：R-b 课时级
 * 行内标签——选中课时带 `prerequisite_gaps` 时，标题行下渲染「建议先学」
 * 行内标签（R6 默认裁决：上限 3 条 + 「还有 N 条」）；点击供给标签 =
 * openNode 原位跳转（跨课程供给不在本课 lessonsById 里 no-op，只展示课程
 * 名不做假跳转，同软闸守卫）；en-US 词典同走（零中文回落）。
 * 与薄弱条（weakNodes）分开：weakNodes 语义是「去复习供给节点」（有卡），
 * 缺口是「供给从未学过」（无卡），不并入。
 * jsdom 宿主：LearningGraphWorkspace.soft-gate.test 同仪式——挂载期读数
 * （结构投影/声明/注册表快照/补批判定/检测进度）一概打补丁并还原（HTTP
 * 边界）；学习记录按用例注入批次行；WebSocket 换哑插座。 */
import * as bunTest from 'bun:test';
const { afterEach, describe, expect, test } = bunTest;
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
// 用真实 Provider（其 ipc effects 在测试宿主失败即降级、被 catch），不 mock
// （bun 的 mock.module 进程全局常驻，污染 test:ui 全套件——同波测试纪律）。
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { learningApi } from '../api';
import type { CourseDetail, GraphBatchView, GraphPrerequisiteGapView } from '../types';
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

/** 前置缺口盘面：l1 推荐首位（默认选中，assumes 指向未学的供给），
 * l2 本课供给节点（未学）、l3 / l4 其他可学节点。缺口行按 (lesson,
 * supplier) 注入；supplierCourseTitle 模拟跨课程供给（null = 本课）。 */
const gap = (
  lessonId: string,
  supplierId: string,
  supplierTitle: string,
  supplierCourseTitle: string | null = null,
): GraphPrerequisiteGapView => ({
  lesson_id: lessonId,
  title: '节点甲',
  supplier_lesson_id: supplierId,
  supplier_title: supplierTitle,
  supplier_course_title: supplierCourseTitle,
});

const graphDetail = (gaps: GraphPrerequisiteGapView[]): CourseDetail =>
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
      total_lessons: 4,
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
          lesson('l1', '节点甲', 'not_started'),
          lesson('l2', '节点乙', 'not_started'),
          lesson('l3', '节点丙', 'not_started'),
          lesson('l4', '节点丁', 'completed'),
        ],
      },
    ],
    next_lesson_id: null,
    due_review_count: 0,
    overloaded_lessons: 0,
    graph: {
      goal: '冒烟目标',
      recommended: ['l1', 'l2'],
      blocked: [],
      prerequisite_gaps: gaps,
      ready_count: 2,
      ready_target: 7,
      ready_trigger: 3,
      growth_running: false,
    },
  }) as unknown as CourseDetail;

const batchesWith = (): GraphBatchView[] => [
  {
    batch_id: 'b1',
    seq: 1,
    status: 'applied',
    note: '',
    created_at: 1_700_000_000_000,
    nodes: [
      { lesson_id: 'l1', title: '节点甲', est: 10, status: 'not_started', completed_at: null },
      { lesson_id: 'l2', title: '节点乙', est: 10, status: 'not_started', completed_at: null },
    ],
  } as unknown as GraphBatchView,
];

const noop = () => undefined;

/** 挂载图工作区：注入前置缺口行与挂载期读数补丁（growthVerdict 必须拒绝，
 * 防自动补批 POST 真发）。 */
const mountGraphWorkspace = async (gaps: GraphPrerequisiteGapView[], locale?: 'zh-CN' | 'en-US') => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
  learningApi.quizProgress = async () => ({ settled_count: 8, trigger_count: 6, due: false });
  learningApi.graphStructure = async () =>
    ({ course_id: 'course-graph-1', structure: null, terrain: null, generated_at: null, mounts: null });
  learningApi.basisView = async () => {
    throw new Error('off (test fixture)');
  };
  learningApi.generationTasks = async () => [];
  learningApi.growthVerdict = async () => {
    throw new Error('off (test fixture)');
  };
  learningApi.graphHistory = async () => ({ batches: batchesWith() });
  learningApi.systemActions = async () => [];
  const instance = await initTestI18n(locale ?? 'zh-CN');
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <CloudAuthProvider>
          <MemoryRouter>
            <LearningGraphWorkspace
              detail={graphDetail(gaps)}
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
  // toast 落 notificationStore 是进程全局（AppMessage 无宿主也可入队），
  // 清场防跨用例渗漏（soft-gate 同仪式）。
  AppMessage.clear();
});

/** 学习视图正文标题（选中节点的 h4；侧栏/推荐卡/历史行均不用 h4）。 */
const selectedHeading = (): string | null => {
  const heading = container.querySelector('.arco-tabs-content-item-active h4');
  return heading ? (heading.textContent ?? '') : null;
};

/** 「建议先学」行内的供给标签（arco-tag，按文本精确定位——侧栏列表项与
 * 标题行的同名文本不混）。 */
const gapChip = (text: string): HTMLElement | null =>
  Array.from(container.querySelectorAll<HTMLElement>('.arco-tag')).find(
    (element) => (element.textContent ?? '').trim() === text,
  ) ?? null;

describe('LearningGraphWorkspace 前置缺口提示位（sf20）', () => {
  test('R-b：选中课时带缺口 → 「建议先学 X」行内标签渲染，点击供给标签原位跳转', async () => {
    await mountGraphWorkspace([gap('l1', 'l2', '节点乙')]);
    const text = container.textContent ?? '';
    expect(text).toContain('建议先学');
    expect(text).toContain('节点乙');
    // 点击供给标签 = openNode：选中切到供给节点 l2，停留学习页签
    const chip = gapChip('节点乙');
    expect(chip).not.toBeNull();
    await act(async () => {
      chip!.click();
      await Promise.resolve();
    });
    expect(selectedHeading()).toBe('节点乙');
  });

  test('R6 上限：行内标签最多 3 条，余量并入「还有 N 条」', async () => {
    await mountGraphWorkspace([
      gap('l1', 's1', '节点乙'),
      gap('l1', 's2', '节点丙'),
      gap('l1', 's3', '节点丁'),
      gap('l1', 's4', '节点戊'),
    ]);
    const text = container.textContent ?? '';
    expect(text).toContain('节点乙');
    expect(text).toContain('节点丙');
    expect(text).toContain('节点丁');
    expect(text).toContain('还有 1 条');
    // 第 4 条不渲染（上限截断，不折叠渲染）
    expect(gapChip('节点戊')).toBeNull();
  });

  test('跨课程供给：标签带课程名，点击不跳转（openNode 对不在本课的 id no-op）', async () => {
    await mountGraphWorkspace([gap('l1', 'l-prep-1', '节点乙', '准备课')]);
    const text = container.textContent ?? '';
    expect(text).toContain('节点乙（准备课）');
    const chip = gapChip('节点乙（准备课）');
    expect(chip).not.toBeNull();
    await act(async () => {
      chip!.click();
      await Promise.resolve();
    });
    // 不做假跳转：选中仍是节点甲
    expect(selectedHeading()).toBe('节点甲');
  });

  test('en-US：提示行同走词典（零中文回落）', async () => {
    await mountGraphWorkspace(
      [gap('l1', 'l-prep-1', '节点乙', '准备课')],
      'en-US',
    );
    const text = container.textContent ?? '';
    expect(text).not.toContain('建议先学');
    expect(text).not.toContain('还有');
    // 供给名与课程名是夹具数据不走词典（zh 原样）；包装文案走 en 词典
    expect(text).toContain('节点乙 (准备课)');
  });
});
