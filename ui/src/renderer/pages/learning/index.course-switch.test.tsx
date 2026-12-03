/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 课程级状态隔离 + 迟到 load 守卫（sf3）：`/learn/:id` 同实例跨课——路由
 * 换参不重挂页面，课程级状态必须随课程走，迟到的旧闭包不得把页面翻回旧课。
 * 挂真实 LearningPage（页面级 seam：路由 → 渲染面 → HTTP 边界），在
 * `/learn/course-a` 与 `/learn/course-b` 之间直接换参。
 * 勾选集跨课残留的可见形态：两课门口编号同为 G1..Gn（后端按结构逐课编
 * 号），A 课勾了 G1、切到 B 后 G1 仍显示为已勾选，并会被提交给 B。
 * HTTP 边界 learningApi 逐用例打补丁并还原（afterEach 统一）；
 * WebSocket 换哑插座（同 LearningGraphWorkspace.soft-gate.test 仪式）。
 * jsdom 宿主：页面经 useConfig（useSyncExternalStore）不能走 SSR 探针。 */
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
import { MemoryRouter, Route, Routes, useLocation, useNavigate } from 'react-router-dom';

import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage, notificationStore } from '@/renderer/components/notifications';
// Arco 2.66 + React 19：`ReactDOM.render` 已移除，确认框（Modal.confirm 的
// copyRender 面）需要 main.tsx 同款 react-19-adapter 引导，否则点「声明已会」
// 即 TypeError（LessonStudy.activity-delete.test 同款先例）。
import '@arco-design/web-react/lib/_util/react-19-adapter';
// LearningModelSelector → useEffectiveModelTier → useCloudAuth 需要 Provider；
// 用真实 Provider（其 ipc effects 在测试宿主失败即降级、被 catch），不 mock
// （bun 的 mock.module 进程全局常驻，污染 test:ui 全套件——同波测试纪律）。
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { configService } from '@/common/config/configService';
import type { ProviderId } from '@/common/types/ids';
import { learningApi } from './api';
import type {
  CourseDetail,
  CourseSummary,
  DeclarationResultView,
  DueReview,
  LearningGenerationTaskView,
  LearningStructureView,
  Lesson,
  StructureView,
  TerrainView,
} from './types';
import LearningPage from './index';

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
 * 跑完——否则它的收尾回调会在宿主还原后撞上 `window is not defined`。 */
const waitForConfirmModalsToClose = async () => {
  for (let round = 0; round < 60 && win.document.body.querySelector('.arco-modal'); round += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
  }
  expect(win.document.body.querySelector('.arco-modal')).toBeNull();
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

const initTestI18n = async () => {
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: 'zh-CN',
    fallbackLng: 'zh-CN',
    resources: {
      'zh-CN': { translation: { learning: learningZh } },
      'en-US': { translation: { learning: learningEn } },
    },
    interpolation: { escapeValue: false },
  });
  return instance;
};

// ── 夹具 ──────────────────────────────────────────────────────────────────

const COURSE_A = 'course-a';
const COURSE_B = 'course-b';
const TITLE_A = '课程甲';
const TITLE_B = '课程乙';
/** 各课结构里独有的块名：串课时「别的课的图」唯一可见的证据。 */
const BLOCK_A = '甲课专属块';
const BLOCK_B = '乙课专属块';
/** 课时生成任务键（generateLesson → pollLessonTask 轮询面）。 */
const LESSON_TASK_KEY = 'task-lesson';

const summary = (id: string, title: string): CourseSummary => ({
  id,
  title,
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
});

const lesson = (id: string, title: string, generated: boolean): Lesson => ({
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

/** 图课程详情；lessons 缺省为空 = 零节点（首批未生长），学习 Tab 落在
 * 声明窗口——过门自检卡（门口勾选）与「补充节点」的主挂载点。 */
const graphDetail = (id: string, title: string, lessons: Lesson[] = []): CourseDetail => ({
  course: { ...summary(id, title), total_lessons: lessons.length },
  enrollment_id: null,
  modules:
    lessons.length === 0
      ? []
      : [{ id: `m-${id}`, title: '学习图', description: '', position: 0, lessons }],
  next_lesson_id: null,
  due_review_count: 0,
  overloaded_lessons: 0,
  graph: {
    goal: '冒烟目标',
    recommended: lessons.slice(0, 1).map((lesson) => lesson.id),
    blocked: [],
    prerequisite_gaps: [],
    ready_count: lessons.length,
    ready_target: 7,
    ready_trigger: 3,
    growth_running: false,
  },
});

const structureView = (blockName: string): StructureView => ({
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
  // 思维导图按主干分组摆块：块要被画出来，主干必须在场。
  spines: [{ name: '主线一', definition: '', key_points: [], instance: '', thin_spine: null, reason: '' }],
  blocks: [
    {
      name: blockName,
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
  block_names: [blockName],
  matrix: [],
  hubs: [],
});

/** 前置地形：两课门口编号同为 G1 / G2（真实编号空间逐课从 G1 起）。 */
const terrainView = (): TerrainView => ({
  learner_basis_assumed: '',
  disclaimer: '',
  doors: [
    { id: 'G1', criterion: '能独立完成项目起步', kind: 'hard', covered_blocks: 1 },
    { id: 'G2', criterion: '能说清核心概念的边界', kind: 'self_check', covered_blocks: 0 },
  ],
});

const structureProjection = (courseId: string, blockName: string): LearningStructureView => ({
  course_id: courseId,
  structure: structureView(blockName),
  terrain: terrainView(),
  // null = 无可自动呈现的新结构（不抢焦点到结构图页签）
  generated_at: null,
  mounts: null,
});

const details: Record<string, CourseDetail> = {
  [COURSE_A]: graphDetail(COURSE_A, TITLE_A),
  [COURSE_B]: graphDetail(COURSE_B, TITLE_B),
};

const reviewCard = (id: string): DueReview =>
  ({
    id,
    source: 'course',
    enrollment_id: null,
    course_id: COURSE_A,
    course_title: TITLE_A,
    module_title: null,
    lesson_title: null,
    question: { activity_id: `act-${id}`, kind: 'single_choice', prompt: 'P?', options: [], matches: [] },
    due_at: 1,
    stability_days: 1,
    difficulty: 5,
    review_count: 1,
    lapse_count: 0,
    r: 0.6,
    edit_pending: false,
    edit_note: null,
  }) as unknown as DueReview;

const lessonTask = (state: string): LearningGenerationTaskView => ({
  key: LESSON_TASK_KEY,
  kind: 'lesson',
  course_id: COURSE_A,
  node_id: 'l1',
  topic: '',
  state,
  step: null,
  detail: null,
  elapsed_secs: null,
  queued_at_ms: null,
  queue_position: null,
});

const declarationResult = (courseId: string, doors: string[]): DeclarationResultView => ({
  course_id: courseId,
  doors,
  blocks: [],
  concepts: [],
  minted: 0,
  reused: 0,
  noop: false,
  warnings: [],
});

// ── HTTP 边界替身 ──────────────────────────────────────────────────────────

/** 手动放行的延期 promise：让一次请求「迟到」到用户切课之后才回来。 */
const deferred = <T,>() => {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
};

const realApi = {
  listCourses: learningApi.listCourses,
  listDueReviews: learningApi.listDueReviews,
  getCourse: learningApi.getCourse,
  listTags: learningApi.listTags,
  checkinToday: learningApi.checkinToday,
  generationTasks: learningApi.generationTasks,
  graphStructure: learningApi.graphStructure,
  basisView: learningApi.basisView,
  quizProgress: learningApi.quizProgress,
  growthVerdict: learningApi.growthVerdict,
  graphHistory: learningApi.graphHistory,
  systemActions: learningApi.systemActions,
  graphConcepts: learningApi.graphConcepts,
  conceptAudit: learningApi.conceptAudit,
  declareBasis: learningApi.declareBasis,
  growGraph: learningApi.growGraph,
  generateLesson: learningApi.generateLesson,
};

afterEach(async () => {
  await unmountIfNeeded();
  for (const [key, value] of Object.entries(realApi)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
  AppMessage.clear();
  // 页面级配置（复习限额 / 学习模型偏好）不跨用例残留。
  configService.setLocal('learning.reviewSessionLimit', undefined);
  configService.setLocal('learning.autogenModel', undefined);
});

/** 挂载期读数的离场缺省：两课各自的结构投影 / 声明读数（未声明、机制开），
 * 注册表快照为空，补批判定拒绝（防自动补批 POST 真发）。可逐项覆写。 */
const stubPageApi = (overrides: Partial<typeof realApi> = {}) => {
  // 详情夹具回到缺省（零节点）：用例内的改写不外溢到后续用例。
  details[COURSE_A] = graphDetail(COURSE_A, TITLE_A);
  details[COURSE_B] = graphDetail(COURSE_B, TITLE_B);
  learningApi.listCourses = async () => [summary(COURSE_A, TITLE_A), summary(COURSE_B, TITLE_B)];
  learningApi.listDueReviews = async () => [];
  learningApi.getCourse = async (id) => details[id] ?? null;
  learningApi.listTags = async () => [];
  learningApi.checkinToday = async () => ({
    review_day: 20261130,
    goal: 40,
    reviewed_count: 0,
    completed: false,
    locked_at: null,
  });
  learningApi.generationTasks = async () => [];
  learningApi.graphStructure = async (id) =>
    structureProjection(id, id === COURSE_A ? BLOCK_A : BLOCK_B);
  learningApi.basisView = async (id) => ({
    course_id: id,
    doors: [],
    blocks: [],
    concepts: [],
    unresolved_concept_ids: [],
    declarations: 0,
    enabled: true,
  });
  learningApi.quizProgress = async () => ({ settled_count: 0, trigger_count: 6, due: false });
  learningApi.growthVerdict = async () => {
    throw new Error('off (test fixture)');
  };
  learningApi.graphHistory = async () => ({ batches: [] });
  learningApi.systemActions = async () => [];
  learningApi.graphConcepts = async () => [];
  learningApi.conceptAudit = async () => ({
    concept_count: 0,
    flagged: [],
    self_refs: [],
    mutual_cycles: [],
  });
  learningApi.declareBasis = async (id, doors) => declarationResult(id, doors);
  learningApi.growGraph = async () => ({ kicked: true });
  learningApi.generateLesson = async () => ({
    task_key: LESSON_TASK_KEY,
    lesson_id: 'l1',
    course_id: COURSE_A,
    state: 'queued',
    poll: '/api/learning/generation-tasks',
  });
  for (const [key, value] of Object.entries(overrides)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
};

// ── 挂载与交互 ─────────────────────────────────────────────────────────────

let navigateTo: (to: string) => void = () => undefined;
let currentPathname = '/';
/** 路由柄：换参即同实例跨课（页面不重挂），并读回当前路径。 */
const RouteProbe: React.FC = () => {
  const navigate = useNavigate();
  const location = useLocation();
  navigateTo = (to) => void navigate(to);
  currentPathname = location.pathname;
  return null;
};

let pageMounts = 0;
/** 页面实例计数：切课不重挂页面是 sf3 的前提——页面若被重挂，迟到闭包的
 * 断言就会空转（旧页面的 setState 打不到新页面）。 */
const PageInstanceProbe: React.FC = () => {
  React.useEffect(() => {
    pageMounts += 1;
  }, []);
  return <LearningPage />;
};

/** 让 lazy 分包、挂载期读数与延期 promise 的后续链都落地。 */
const flush = async (rounds = 6) => {
  for (let index = 0; index < rounds; index += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
};

/** 卸载上一例的页面并清场（订阅 / 定时器随卸载清理）。只动自己的容器：
 * 确认框的 portal 容器是 Arco 自己的独立 React root，由它按 CSSTransition
 * 节拍自行销毁——这里替它清 body 会让它随后移除一个已不在原位的节点。 */
const unmountIfNeeded = async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
};

const mountPage = async (initialEntry = `/learn/${COURSE_A}`) => {
  await unmountIfNeeded();
  const instance = await initTestI18n();
  pageMounts = 0;
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <CloudAuthProvider>
          <MemoryRouter initialEntries={[initialEntry]}>
            <RouteProbe />
            {/* 与 Router.tsx 同形：/learn 与 /learn/:id 两条路由渲染同一个页面
                组件——换参不重挂，页面实例跨课存活（sf3 的前提）。 */}
            <Routes>
              <Route path='/learn' element={<PageInstanceProbe />} />
              <Route path='/learn/:id' element={<PageInstanceProbe />} />
            </Routes>
          </MemoryRouter>
        </CloudAuthProvider>
      </I18nextProvider>
    );
  });
  await flush();
  expect(pageMounts).toBe(1);
};

const switchToCourseB = async () => {
  await act(async () => {
    navigateTo(`/learn/${COURSE_B}`);
  });
  await flush();
};

// sf22 R-c：门口 aria 改判据摘要句（机器 id 退出 aria）——定位句柄随之从
// 门口编号换为判据（夹具 terrain 的固定判据，两课同表）。
const DOOR_CRITERIA: Record<string, string> = {
  G1: '能独立完成项目起步',
  G2: '能说清核心概念的边界',
};

const doorCheckbox = (doorId: string): HTMLInputElement | null =>
  container.querySelector<HTMLInputElement>(
    `input[aria-label$=": ${DOOR_CRITERIA[doorId] ?? doorId}"]`
  );

const click = async (element: Element) => {
  await act(async () => {
    element.dispatchEvent(new win.MouseEvent('click', { bubbles: true }));
    await Promise.resolve();
  });
};

const buttonWithText = (text: string): HTMLButtonElement | null => {
  const buttons = Array.from(container.querySelectorAll('button'));
  return buttons.find((button) => (button.textContent ?? '').includes(text)) ?? null;
};

const clickTab = async (title: string) => {
  const tab = Array.from(container.querySelectorAll('[role="tab"]')).find((element) =>
    (element.textContent ?? '').includes(title)
  );
  expect(tab).toBeDefined();
  await click(tab as Element);
  await flush(2);
};

/** 当前激活页签的正文（不含页签头与头部区）。 */
const activePaneText = (): string =>
  container.querySelector('.arco-tabs-content-item-active')?.textContent ?? '';

/** 确认弹窗（Modal.confirm 经 createRoot 异步渲染 + CSSTransition）：真钟表
 * 走一拍再查 DOM，点主按钮（「确认声明」）。 */
const confirmDeclare = async () => {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 100));
  });
  const modal = win.document.body.querySelector('.arco-modal');
  if (!modal) throw new Error('confirm dialog not found');
  expect(modal.textContent).toContain('确认声明');
  const ok = modal.querySelector('.arco-btn-primary') as HTMLButtonElement | null;
  if (!ok) throw new Error('confirm OK button not found');
  await act(async () => {
    ok.click();
    await new Promise((resolve) => setTimeout(resolve, 100));
  });
};

/** 迟到守卫的共同断言：路由仍在 B 课，渲染面仍是 B 课详情，且页面实例没有
 * 被重挂（重挂会让「迟到闭包打不到页面」空转成立）。 */
const expectStaysOnCourseB = () => {
  expect(pageMounts).toBe(1);
  expect(currentPathname).toBe(`/learn/${COURSE_B}`);
  expect(container.textContent).toContain(TITLE_B);
  expect(container.textContent).not.toContain(TITLE_A);
};

describe('LearningPage 课程级状态隔离（sf3）', () => {
  test('A 课勾选已会声明后切到 B 课：勾选集为空，声明只外发 B 课勾选的门口', async () => {
    const declared: Array<{ courseId: string; doors: string[] }> = [];
    stubPageApi({
      declareBasis: async (courseId, doors) => {
        declared.push({ courseId, doors });
        return declarationResult(courseId, doors);
      },
    });
    await mountPage();
    expect(container.textContent).toContain(TITLE_A);
    const boxA = doorCheckbox('G1');
    expect(boxA).not.toBeNull();
    await click(boxA!);
    expect(doorCheckbox('G1')!.checked).toBe(true);

    await switchToCourseB();
    expect(currentPathname).toBe(`/learn/${COURSE_B}`);
    expect(container.textContent).toContain(TITLE_B);
    // 课程级勾选集随课程走：A 课勾的 G1 不残留为 B 课的已勾选。
    expect(doorCheckbox('G1')!.checked).toBe(false);
    // B 课只勾 G2 → 确认声明 → 只外发 B 课勾的门口（A 课的 G1 不随行）。
    await click(doorCheckbox('G2')!);
    await click(buttonWithText('声明已会（')!);
    await confirmDeclare();
    await flush();
    expect(declared).toEqual([{ courseId: COURSE_B, doors: ['G2'] }]);
  });

  test('B 课结构取数失败：结构图页签不显示 A 课的图', async () => {
    stubPageApi({
      graphStructure: async (id) => {
        if (id === COURSE_B) throw new Error('backend unreachable (test fixture)');
        return structureProjection(id, BLOCK_A);
      },
    });
    await mountPage();
    await clickTab('结构图');
    // 对照：A 课自己的图在场。
    expect(activePaneText()).toContain(BLOCK_A);

    await switchToCourseB();
    expect(container.textContent).toContain(TITLE_B);
    await clickTab('结构图');
    expect(activePaneText()).not.toContain(BLOCK_A);
    expect(container.textContent).not.toContain(BLOCK_A);
    // 失败如实呈现，不拿别的课的图顶上。
    expect(container.textContent).toContain('状态读取失败');
  });
});

describe('LearningPage 迟到 load 守卫（sf3 R-c）', () => {
  test('课时生成轮询在途时切到 B 课（ac1 / Q7）：A 课轮询随切课中止，终态迟到不再刷新也不翻回 A', async () => {
    const tasks = deferred<LearningGenerationTaskView[]>();
    const getCourseCalls: string[] = [];
    stubPageApi({
      generationTasks: () => tasks.promise,
      getCourse: async (id) => {
        getCourseCalls.push(id);
        return details[id] ?? null;
      },
    });
    details[COURSE_A] = graphDetail(COURSE_A, TITLE_A, [lesson('l1', '节点甲', false)]);
    // generateLesson 的模型门：未选模型直接拦截、不会走到轮询。
    configService.setLocal('learning.autogenModel', {
      provider_id: 'provider-1' as ProviderId,
      model: 'model-1',
    });
    await mountPage();
    const generate = buttonWithText('生成内容');
    expect(generate).not.toBeNull();
    await click(generate!);
    await flush(2);

    // 轮询在途时切到 B：useCourseLearning 随 courseId 变更中止 A 课轮询。
    await switchToCourseB();
    expectStaysOnCourseB();
    expect(getCourseCalls).toEqual([COURSE_A, COURSE_B]);
    // 迟到的任务快照落定：A 课轮询已中止，不再触发额外刷新、不预生成、也不翻回 A。
    await act(async () => {
      tasks.resolve([lessonTask('done')]);
    });
    await flush();
    expectStaysOnCourseB();
    expect(getCourseCalls).toEqual([COURSE_A, COURSE_B]);
  });

  test('补充节点完成后的刷新迟到（A 课发起，用户已切到 B）：页面不翻回 A', async () => {
    const grow = deferred<{ kicked: boolean }>();
    stubPageApi({ growGraph: () => grow.promise });
    await mountPage();
    const start = buttonWithText('补充节点');
    expect(start).not.toBeNull();
    await click(start!);
    await flush(2);

    await switchToCourseB();
    expectStaysOnCourseB();
    // 生长回合结束 → onRefresh 携 A 课的 load 迟到。
    await act(async () => {
      grow.resolve({ kicked: true });
    });
    await flush();
    expectStaysOnCourseB();
  });

  test('已会声明完成后的刷新迟到（A 课发起，用户已切到 B）：页面不翻回 A', async () => {
    const declaration = deferred<DeclarationResultView>();
    stubPageApi({ declareBasis: () => declaration.promise });
    await mountPage();
    await click(doorCheckbox('G1')!);
    await click(buttonWithText('声明已会（')!);
    await confirmDeclare();
    await flush(2);

    await switchToCourseB();
    expectStaysOnCourseB();
    // 声明回合结束 → onRefresh 携 A 课的 load 迟到。
    await act(async () => {
      declaration.resolve(declarationResult(COURSE_A, ['G1']));
    });
    await flush();
    expectStaysOnCourseB();
  });

  test('并发重叠：A 课详情先发后到，不覆盖已切换的 B 课', async () => {
    const slowA = deferred<CourseDetail>();
    stubPageApi({
      getCourse: (id) => (id === COURSE_A ? slowA.promise : Promise.resolve(details[id] ?? null)),
    });
    await mountPage();
    // A 课首载在途（全屏加载态）时切到 B。
    await switchToCourseB();
    expectStaysOnCourseB();

    await act(async () => {
      slowA.resolve(details[COURSE_A]);
    });
    await flush();
    expectStaysOnCourseB();
  });

  test('两次首载重叠：先发者落败后不提前结束加载态，也不串课', async () => {
    const slowA = deferred<CourseDetail>();
    const slowB = deferred<CourseDetail>();
    stubPageApi({
      getCourse: (id) => (id === COURSE_A ? slowA.promise : slowB.promise),
    });
    // A、B 两课的首载都在途。
    await mountPage();
    await switchToCourseB();

    await act(async () => {
      slowA.resolve(details[COURSE_A]);
    });
    await flush();
    // A 落败：页面仍停在全屏加载态——既不显示 A，也不闪出空课程列表。
    expect(container.querySelector('.arco-spin')).not.toBeNull();
    expect(container.textContent).not.toContain(TITLE_A);
    expect(container.textContent).not.toContain('还没有课程');

    await act(async () => {
      slowB.resolve(details[COURSE_B]);
    });
    await flush();
    expectStaysOnCourseB();
  });

  test('先发请求迟到的失败不弹错：落败请求与当前页面无关', async () => {
    const slowA = deferred<CourseDetail>();
    stubPageApi({
      getCourse: (id) => (id === COURSE_A ? slowA.promise : Promise.resolve(details[id] ?? null)),
    });
    await mountPage();
    await switchToCourseB();
    expectStaysOnCourseB();
    const toastsBefore = notificationStore.getSnapshot().length;

    await act(async () => {
      slowA.reject(new Error('backend unreachable (test fixture)'));
    });
    await flush();
    expectStaysOnCourseB();
    expect(notificationStore.getSnapshot().length).toBe(toastsBefore);
  });

  test('参数已变的旧 load 先发后到：不覆盖后发结果（复习限额变更）', async () => {
    const slowOld = deferred<DueReview[]>();
    stubPageApi({
      listDueReviews: (limit) => (limit === undefined ? slowOld.promise : Promise.resolve([reviewCard('r1'), reviewCard('r2')])),
    });
    await mountPage('/learn');
    // 旧限额（未设置）的首载在途时变更限额 → load 换代重取。
    await act(async () => {
      configService.setLocal('learning.reviewSessionLimit', 20);
    });
    await flush();
    expect(container.textContent).toContain('当前有 2 张到期卡片');

    await act(async () => {
      slowOld.resolve([reviewCard('r0')]);
    });
    await flush();
    expect(container.textContent).toContain('当前有 2 张到期卡片');
    expect(container.textContent).not.toContain('当前有 1 张到期卡片');
  });
});
