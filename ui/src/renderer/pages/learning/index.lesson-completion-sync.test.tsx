/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 课时完成态同步与切页往返闭环（ac1 / Q3 & Q7）：
 * - 学习图课程（LearningGraphWorkspace）与传统课程（CourseWorkspace）在生成期间
 *   离开课程页（卸载 LearningPage）再返回（重挂新实例）后：
 *   1. 旧页面实例的 pollLessonTask 立即中止（不再僵尸轮询）；
 *   2. 新工作区通过 generationTasks 注册表恢复按钮 loading 态；
 *   3. 收到 WS `completed` 终态帧且确认任务出队后自动调用 `onRefresh()`，
 *      界面 `lesson.generated` 翻真、正文上屏（不再伪装静默失败变回「生成内容」）；
 *   4. 页面未离开时 `pollLessonTask` 落定与 WS `completed` 几乎同时触发，
 *      经在途合并（coalesceInFlight）不并叠发出双套并发请求。
 *
 * 测试缝：真实 LearningPage（路由 → 工作区 → LessonBlock → HTTP/WS 边界），
 * 装置沿用 index.task-gate-resync.test.tsx 仪式（jsdom + ControlledWebSocket）。 */
import * as bunTest from 'bun:test';
const { afterEach, describe, expect, test } = bunTest;
// The pinned bun-types in this checkout predate the afterAll declaration.
const afterAll = (bunTest as unknown as { afterAll: (callback: () => void) => void }).afterAll;
// @ts-expect-error jsdom has no bundled declarations and @types/jsdom is absent.
import { JSDOM } from 'jsdom';
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { createInstance } from 'i18next';
import { I18nextProvider, initReactI18next } from 'react-i18next';
import { MemoryRouter, Route, Routes, useNavigate } from 'react-router-dom';

import { ipcBridge } from '@/common';
import { BackendHttpError } from '@/common/adapter/httpBridge';
import { configService } from '@/common/config/configService';
import type { ProviderId } from '@/common/types/ids';
import commonZh from '@/renderer/services/i18n/locales/zh-CN/common.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage } from '@/renderer/components/notifications';
import '@arco-design/web-react/lib/_util/react-19-adapter';
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { learningApi } from './api';
import type {
  BasisView,
  CourseDetail,
  CourseSummary,
  LearningGenerationTaskView,
  LearningStructureView,
  Lesson,
} from './types';
import LearningPage from './index';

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
    if (type === 'close') this.readyState = ControlledWebSocket.CLOSED;
    for (const listener of this.listeners.get(type) ?? []) listener(event);
  }
}
previousGlobals['WebSocket'] = globals['WebSocket'];
globals['WebSocket'] = ControlledWebSocket;

// ── 拦截 ≥1s 长定时器（退避 & 2s 轮询） ───────────────────────────────────
const LONG_TIMER_FLOOR_MS = 1_000;
const realSetTimeout = globalThis.setTimeout;
const realClearTimeout = globalThis.clearTimeout;
const longTimers = new Map<ReturnType<typeof setTimeout>, { armed: boolean; fire: () => void }>();
globals.setTimeout = ((callback: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
  if (typeof delay === 'number' && delay >= LONG_TIMER_FLOOR_MS) {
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
let navigateTo: (to: string) => void = () => undefined;
let keepAliveOff: (() => void) | null = null;

const realApi = {
  listCourses: learningApi.listCourses,
  listDueReviews: learningApi.listDueReviews,
  getCourse: learningApi.getCourse,
  getLesson: learningApi.getLesson,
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
  generateLesson: learningApi.generateLesson,
};

const unmountIfNeeded = async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  keepAliveOff?.();
  keepAliveOff = null;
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
  configService.setLocal('learning.reviewSessionLimit', undefined);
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

const initTestI18n = async () => {
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: 'zh-CN',
    fallbackLng: 'zh-CN',
    resources: {
      'zh-CN': { translation: { learning: learningZh, common: commonZh } },
    },
    interpolation: { escapeValue: false },
  });
  return instance;
};

const deferred = <T,>() => {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
};

// ── 夹具 ──────────────────────────────────────────────────────────────────

const GRAPH_COURSE = 'course-graph-1';
const GRAPH_LESSON = 'lesson-graph-1';
const TRAD_COURSE = 'course-trad-1';
const TRAD_LESSON = 'lesson-trad-1';

const tradSummary = (): CourseSummary => ({
  id: TRAD_COURSE,
  title: '经典流体力学',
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
  course_kind: 'traditional',
  learning_goal: null,
  sampling: null,
  source_plan: null,
});

const tradDetail = (generated: boolean): CourseDetail => ({
  course: tradSummary(),
  enrollment_id: null,
  modules: [
    {
      id: 'm-trad-1',
      title: '第一章',
      description: '',
      position: 0,
      lessons: [lessonFixture(TRAD_LESSON, '黏性流动基础', generated)],
    },
  ],
  next_lesson_id: TRAD_LESSON,
  due_review_count: 0,
  overloaded_lessons: 0,
  graph: null,
});

const slotConflict = (path: string, detail: string): BackendHttpError =>
  new BackendHttpError({
    method: 'POST',
    path,
    status: 409,
    body: { success: false, error: `Conflict: ${detail}`, code: 'CONFLICT' },
  });

const graphSummary = (): CourseSummary => ({
  id: GRAPH_COURSE,
  title: 'SWBLI 进阶课',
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
});

const lessonFixture = (id: string, title: string, generated: boolean): Lesson => ({
  id,
  title,
  summary: generated ? '边界层正文已落库' : '',
  purpose: '理解边界层无滑移条件',
  intent: '',
  scope: '',
  position: 0,
  generated,
  est: 10,
  source: null,
  sources: [],
  status: 'not_started',
  activities: [],
  sections: generated
    ? [
        {
          section_key: 's1',
          kind: 'concept',
          title: '概念：边界层',
          points: '贴壁薄层',
          body_md: '边界层正文已落库',
          degraded: false,
          status: 'ready',
          version: 1,
          position: 0,
        },
      ]
    : [],
});

const graphDetail = (generated: boolean): CourseDetail => ({
  course: graphSummary(),
  enrollment_id: null,
  modules: [
    {
      id: 'm-1',
      title: '学习图',
      description: '',
      position: 0,
      lessons: [lessonFixture(GRAPH_LESSON, '边界层', generated)],
    },
  ],
  next_lesson_id: null,
  due_review_count: 0,
  overloaded_lessons: 0,
  graph: {
    goal: '掌握跨声速激波-边界层干扰',
    recommended: [GRAPH_LESSON],
    blocked: [],
    prerequisite_gaps: [],
    ready_count: 1,
    ready_target: 7,
    ready_trigger: 3,
    growth_running: false,
  },
});

const structureProjection = (): LearningStructureView => ({
  course_id: GRAPH_COURSE,
  structure: {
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
    spines: [{ name: '主线一', definition: '', key_points: [], instance: '', thin_spine: null, reason: '' }],
    blocks: [],
    edges: [],
    gaps: [],
    quality: [],
    groups: [],
    block_names: [],
    matrix: [],
    hubs: [],
  },
  terrain: null,
  generated_at: null,
  mounts: null,
});

const basisViewFixture = (): BasisView => ({
  course_id: GRAPH_COURSE,
  doors: [],
  blocks: [],
  concepts: [],
  unresolved_concept_ids: [],
  declarations: 0,
  enabled: true,
});

const lessonTask = (courseId: string, lessonId: string, state: string): LearningGenerationTaskView => ({
  key: `lesson:${courseId}:${lessonId}`,
  kind: 'lesson',
  course_id: courseId,
  node_id: lessonId,
  topic: '',
  state,
  step: null,
  detail: null,
  elapsed_secs: state === 'running' ? 12 : null,
  queued_at_ms: null,
  queue_position: null,
});

const stubPageApi = (overrides: Partial<typeof realApi> = {}) => {
  learningApi.listCourses = async () => [graphSummary()];
  learningApi.listDueReviews = async () => [];
  learningApi.getCourse = async () => graphDetail(false);
  learningApi.getLesson = async (id) => lessonFixture(id, '边界层', true);
  learningApi.listTags = async () => [];
  learningApi.checkinToday = async () => ({
    review_day: 20261203,
    goal: 40,
    reviewed_count: 0,
    completed: false,
    locked_at: null,
  });
  learningApi.generationTasks = async () => [];
  learningApi.graphStructure = async () => structureProjection();
  learningApi.basisView = async () => basisViewFixture();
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
  learningApi.generateLesson = async (id) => ({
    task_key: `lesson:${GRAPH_COURSE}:${id}`,
    lesson_id: id,
    course_id: GRAPH_COURSE,
    state: 'running',
    poll: '/api/learning/generation-tasks',
  });
  for (const [key, value] of Object.entries(overrides)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
};

const countCalls = (name: keyof typeof realApi): (() => number) => {
  let calls = 0;
  const target = learningApi as unknown as Record<string, (...args: unknown[]) => unknown>;
  const impl = target[name];
  target[name] = (...args: unknown[]) => {
    calls += 1;
    return impl(...args);
  };
  return () => calls;
};

const flush = async (rounds = 6) => {
  for (let index = 0; index < rounds; index += 1) {
    await act(async () => {
      await new Promise((resolve) => realSetTimeout(resolve, 0));
    });
  }
};

const latestSocket = (): ControlledWebSocket => {
  const socket = ControlledWebSocket.instances.at(-1);
  if (!socket) throw new Error('no websocket instance yet');
  return socket;
};

const drainDeliveryGap = async () => {
  const off = ipcBridge.conversation.reconnected.on(() => undefined);
  await act(async () => {
    latestSocket().dispatch('open', {});
  });
  off();
};

const RouteProbe: React.FC = () => {
  const navigate = useNavigate();
  navigateTo = (to) => void navigate(to);
  return null;
};

const mountPage = async (initialEntry = `/learn/${GRAPH_COURSE}`) => {
  await unmountIfNeeded();
  await drainDeliveryGap();
  keepAliveOff = ipcBridge.conversation.reconnected.on(() => undefined);
  const instance = await initTestI18n();
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <CloudAuthProvider>
          <MemoryRouter initialEntries={[initialEntry]}>
            <RouteProbe />
            <Routes>
              <Route path='/learn' element={<LearningPage />} />
              <Route path='/learn/:id' element={<LearningPage />} />
              <Route path='/learn/concepts/:conceptId' element={<div data-testid='concept-detail'>概念详情</div>} />
            </Routes>
          </MemoryRouter>
        </CloudAuthProvider>
      </I18nextProvider>
    );
  });
  await flush();
  await act(async () => {
    latestSocket().dispatch('open', {});
  });
  await flush();
};

const click = async (element: Element) => {
  await act(async () => {
    element.dispatchEvent(new win.MouseEvent('click', { bubbles: true }));
    await Promise.resolve();
  });
  await flush();
};

const buttonWithText = (text: string): HTMLButtonElement | null => {
  const buttons = Array.from(container.querySelectorAll('button'));
  return buttons.find((button) => (button.textContent ?? '').includes(text)) ?? null;
};

const sendLessonFrame = async (phase: string, lessonId: string) => {
  await act(async () => {
    latestSocket().dispatch('message', {
      data: JSON.stringify({
        name: 'learning.lesson-generation',
        data: { phase, lesson_id: lessonId },
      }),
    });
    await Promise.resolve();
  });
  await flush(4);
};

const wait = async (ms: number) => {
  await act(async () => {
    await new Promise((resolve) => realSetTimeout(resolve, ms));
  });
  await flush(3);
};

const dropSocket = async () => {
  const before = new Set(longTimers.keys());
  await act(async () => {
    latestSocket().dispatch('close', { code: 1006, reason: 'network lost' });
  });
  const scheduled = [...longTimers.keys()].filter((handle) => !before.has(handle));
  if (scheduled.length === 0) throw new Error('close did not schedule a reconnect backoff');
  return scheduled;
};

const resumeSocket = async (scheduled: ReturnType<typeof setTimeout>[]) => {
  await act(async () => {
    for (const handle of scheduled) longTimers.get(handle)?.fire();
  });
  const socket = ControlledWebSocket.instances.at(-1);
  if (!socket) throw new Error('reconnect backoff did not create a fresh socket');
  await act(async () => {
    socket.dispatch('open', {});
  });
  await flush();
};

const armModelChoice = () => {
  configService.setLocal('learning.autogenModel', {
    provider_id: 'provider-1' as ProviderId,
    model: 'model-1',
  });
};

describe('LearningGraphWorkspace 切页往返完成态同步（ac1 / Q3 & Q7）', () => {
  test('生成中离开概念详情页再返回，收到 WS completed 后自动刷新详情、课时翻真并清理旧轮询', async () => {
    let generated = false;
    let snapshot: LearningGenerationTaskView[] = [];
    stubPageApi({
      getCourse: async () => graphDetail(generated),
      getLesson: async (id) => lessonFixture(id, '边界层', generated),
      generationTasks: async () => snapshot,
      generateLesson: async (id) => {
        snapshot = [lessonTask(GRAPH_COURSE, id, 'running')];
        return {
          task_key: `lesson:${GRAPH_COURSE}:${id}`,
          lesson_id: id,
          course_id: GRAPH_COURSE,
          state: 'running',
          poll: '/api/learning/generation-tasks',
        };
      },
    });
    armModelChoice();
    await mountPage(`/learn/${GRAPH_COURSE}`);

    // 1. 发起课时生成，进入 2s 轮询休眠。
    const timersBefore = new Set(longTimers.keys());
    await click(buttonWithText('生成内容')!);
    const pollTimers = [...longTimers.keys()].filter((handle) => !timersBefore.has(handle));
    expect(pollTimers.length).toBe(1);

    // 2. 切去概念详情页（卸载旧 LearningPage）：旧轮询立刻中止。
    await act(async () => {
      navigateTo('/learn/concepts/c-boundary-layer');
    });
    await flush(3);
    expect(container.textContent).toContain('概念详情');
    const registryReadsWhileAway = countCalls('generationTasks');
    const remainingPollTimers = pollTimers.filter((handle) => longTimers.has(handle));
    expect(remainingPollTimers.length).toBe(0);
    for (const handle of remainingPollTimers) longTimers.get(handle)?.fire();
    await flush(2);
    expect(registryReadsWhileAway()).toBe(0);

    // 3. 返回课程页（重挂新 LearningPage + LearningGraphWorkspace）：通过注册表恢复转圈。
    await act(async () => {
      navigateTo(`/learn/${GRAPH_COURSE}`);
    });
    await flush();
    expect(buttonWithText('生成内容')?.classList.contains('arco-btn-loading')).toBe(true);
    const detailReadsBeforeCompleted = countCalls('getCourse');

    // 4. 后台落库并出队，推 WS completed 帧。
    generated = true;
    snapshot = [];
    await sendLessonFrame('completed', GRAPH_LESSON);

    // 新工作区必须调用 onRefresh() 重拉课程详情，界面从「生成内容」翻成已生成正文。
    expect(detailReadsBeforeCompleted()).toBe(1);
    expect(buttonWithText('生成内容')).toBeNull();
    expect(buttonWithText('生成课时内容')).toBeNull();
    expect(container.textContent).toContain('概念：边界层');
  });

  test('WS completed 早于注册表落定（首读仍 running）：隔拍再核确认出队后才刷新详情', async () => {
    let generated = true;
    let snapshot: LearningGenerationTaskView[] = [lessonTask(GRAPH_COURSE, GRAPH_LESSON, 'running')];
    stubPageApi({
      getCourse: async () => graphDetail(generated),
      getLesson: async (id) => lessonFixture(id, '边界层', generated),
      generationTasks: async () => snapshot,
    });
    // 首载时课时仍未生成、任务在跑。
    generated = false;
    await mountPage(`/learn/${GRAPH_COURSE}`);
    expect(buttonWithText('生成内容')?.classList.contains('arco-btn-loading')).toBe(true);
    const detailReads = countCalls('getCourse');

    // WS completed 到达时快照尚未出队：暂不刷新。
    generated = true;
    await sendLessonFrame('completed', GRAPH_LESSON);
    expect(detailReads()).toBe(0);

    // 注册表落定出队 → 下一拍（500ms）再核确认出队并刷新详情。
    snapshot = [];
    await wait(700);
    expect(detailReads()).toBe(1);
    expect(buttonWithText('生成内容')).toBeNull();
    expect(container.textContent).toContain('概念：边界层');
  });

  test('未切页场景：WS completed 与 pollLessonTask 落定几乎同时触发时经在途合并，不并叠双套请求', async () => {
    let generated = false;
    let mounted = false;
    const pollGate = deferred<LearningGenerationTaskView[]>();
    const courseGates: Array<ReturnType<typeof deferred<CourseDetail>>> = [];
    let pollCalls = 0;

    stubPageApi({
      getCourse: () => {
        if (!mounted) return Promise.resolve(graphDetail(false));
        const gate = deferred<CourseDetail>();
        courseGates.push(gate);
        return gate.promise;
      },
      getLesson: async (id) => lessonFixture(id, '边界层', generated),
      generationTasks: () => {
        if (!mounted) return Promise.resolve([]);
        pollCalls += 1;
        // 第 1 次是 pollLessonTask 发起的轮询，卡在 pollGate；
        // 第 2 次是 WS completed 触发的 refreshRegistryBusy，直接返回已出队。
        if (pollCalls === 1) return pollGate.promise;
        return Promise.resolve([]);
      },
    });
    armModelChoice();
    await mountPage(`/learn/${GRAPH_COURSE}`);
    mounted = true;
    const detailReads = countCalls('getCourse');

    // 点击生成：pollLessonTask 停在 pollGate。
    await click(buttonWithText('生成内容')!);
    expect(pollCalls).toBe(1);
    expect(detailReads()).toBe(0);

    // 后端落库，WS completed 先触发 onRefresh()（第 1 次 getCourse 进入在途）；
    // 在途期间 pollLessonTask 也拿到 done 并调 load()：不得并发起第 2 个在途 getCourse。
    generated = true;
    await sendLessonFrame('completed', GRAPH_LESSON);
    expect(detailReads()).toBe(1);

    await act(async () => {
      pollGate.resolve([lessonTask(GRAPH_COURSE, GRAPH_LESSON, 'done')]);
    });
    await flush(4);
    expect(detailReads()).toBe(1);

    // 放行在途请求与收尾重取：页面 cleanly 翻到已生成内容。
    await act(async () => {
      courseGates[0].resolve(graphDetail(true));
    });
    await flush(4);
    if (courseGates[1]) {
      await act(async () => {
        courseGates[1].resolve(graphDetail(true));
      });
      await flush(4);
    }
    expect(buttonWithText('生成内容')).toBeNull();
    expect(container.textContent).toContain('概念：边界层');
  });
});

describe('CourseWorkspace（传统课）切页往返完成态同步与任务门（ac1 / Q3 & Q7）', () => {
  test('生成中切页离开再返回：经注册表恢复转圈，收到 WS completed 后自动刷新并翻成已生成正文', async () => {
    let generated = false;
    let snapshot: LearningGenerationTaskView[] = [];
    stubPageApi({
      listCourses: async () => [tradSummary()],
      getCourse: async () => tradDetail(generated),
      getLesson: async (id) => lessonFixture(id, '黏性流动基础', generated),
      generationTasks: async () => snapshot,
      generateLesson: async (id) => {
        snapshot = [lessonTask(TRAD_COURSE, id, 'running')];
        return {
          task_key: `lesson:${TRAD_COURSE}:${id}`,
          lesson_id: id,
          course_id: TRAD_COURSE,
          state: 'running',
          poll: '/api/learning/generation-tasks',
        };
      },
    });
    armModelChoice();
    await mountPage(`/learn/${TRAD_COURSE}`);

    // 1. 发起课时生成，进入 2s 轮询。
    const timersBefore = new Set(longTimers.keys());
    await click(buttonWithText('生成课时内容')!);
    const pollTimers = [...longTimers.keys()].filter((handle) => !timersBefore.has(handle));
    expect(pollTimers.length).toBe(1);

    // 2. 切页卸载，旧轮询中止。
    await act(async () => {
      navigateTo('/learn/concepts/c-viscosity');
    });
    await flush(3);
    expect(pollTimers.filter((handle) => longTimers.has(handle)).length).toBe(0);

    // 3. 返回传统课程页：通过注册表恢复「生成课时内容」按钮 loading 态。
    await act(async () => {
      navigateTo(`/learn/${TRAD_COURSE}`);
    });
    await flush();
    expect(buttonWithText('生成课时内容')?.classList.contains('arco-btn-loading')).toBe(true);
    const detailReads = countCalls('getCourse');

    // 4. 后台落库出队，收到 WS completed 帧 → 自动刷新课程详情并渲染正文。
    generated = true;
    snapshot = [];
    await sendLessonFrame('completed', TRAD_LESSON);

    expect(detailReads()).toBe(1);
    expect(buttonWithText('生成课时内容')).toBeNull();
    expect(container.textContent).toContain('概念：边界层');
  });

  test('WS completed 早于注册表落定（首读仍 running）：隔拍再核确认出队后才刷新详情', async () => {
    let generated = false;
    let snapshot: LearningGenerationTaskView[] = [lessonTask(TRAD_COURSE, TRAD_LESSON, 'running')];
    stubPageApi({
      listCourses: async () => [tradSummary()],
      getCourse: async () => tradDetail(generated),
      getLesson: async (id) => lessonFixture(id, '黏性流动基础', generated),
      generationTasks: async () => snapshot,
    });
    await mountPage(`/learn/${TRAD_COURSE}`);
    expect(buttonWithText('生成课时内容')?.classList.contains('arco-btn-loading')).toBe(true);
    const detailReads = countCalls('getCourse');

    generated = true;
    await sendLessonFrame('completed', TRAD_LESSON);
    expect(detailReads()).toBe(0);

    snapshot = [];
    await wait(700);
    expect(detailReads()).toBe(1);
    expect(buttonWithText('生成课时内容')).toBeNull();
    expect(container.textContent).toContain('概念：边界层');
  });

  for (const phase of ['failed', 'cancelled'] as const) {
    test(`WS ${phase} 终态帧：传统课工作区重算任务门停转，不无故重拉课程详情`, async () => {
      let snapshot: LearningGenerationTaskView[] = [lessonTask(TRAD_COURSE, TRAD_LESSON, 'running')];
      stubPageApi({
        listCourses: async () => [tradSummary()],
        getCourse: async () => tradDetail(false),
        generationTasks: async () => snapshot,
      });
      await mountPage(`/learn/${TRAD_COURSE}`);
      expect(buttonWithText('生成课时内容')?.classList.contains('arco-btn-loading')).toBe(true);
      const registryReads = countCalls('generationTasks');
      const detailReads = countCalls('getCourse');

      snapshot = [];
      await sendLessonFrame(phase, TRAD_LESSON);

      expect(registryReads()).toBe(1);
      expect(detailReads()).toBe(0);
      expect(buttonWithText('生成课时内容')?.classList.contains('arco-btn-loading')).toBe(false);
    });
  }

  test('断线期间传统课时任务失败（终态帧丢失）：重连后任务门重算、按钮停转', async () => {
    let snapshot: LearningGenerationTaskView[] = [lessonTask(TRAD_COURSE, TRAD_LESSON, 'running')];
    stubPageApi({
      listCourses: async () => [tradSummary()],
      getCourse: async () => tradDetail(false),
      generationTasks: async () => snapshot,
    });
    await mountPage(`/learn/${TRAD_COURSE}`);
    expect(buttonWithText('生成课时内容')?.classList.contains('arco-btn-loading')).toBe(true);
    const registryReads = countCalls('generationTasks');

    const scheduled = await dropSocket();
    snapshot = [];
    await resumeSocket(scheduled);

    expect(registryReads()).toBe(1);
    expect(buttonWithText('生成课时内容')?.classList.contains('arco-btn-loading')).toBe(false);
  });

  test('传统课时生成吃到 409（任务其实在跑）：经 taskGateResyncToken 重算任务门，按钮跟到在途态', async () => {
    let snapshot: LearningGenerationTaskView[] = [];
    stubPageApi({
      listCourses: async () => [tradSummary()],
      getCourse: async () => tradDetail(false),
      generationTasks: async () => snapshot,
      generateLesson: async () => {
        throw slotConflict(
          `/api/learning/lessons/${TRAD_LESSON}/generate`,
          `generation task already running: lesson:${TRAD_COURSE}:${TRAD_LESSON}`
        );
      },
    });
    armModelChoice();
    await mountPage(`/learn/${TRAD_COURSE}`);
    expect(buttonWithText('生成课时内容')?.classList.contains('arco-btn-loading')).toBe(false);
    const registryReads = countCalls('generationTasks');

    snapshot = [lessonTask(TRAD_COURSE, TRAD_LESSON, 'running')];
    await click(buttonWithText('生成课时内容')!);

    expect(registryReads()).toBe(1);
    expect(buttonWithText('生成课时内容')?.classList.contains('arco-btn-loading')).toBe(true);
  });
});
