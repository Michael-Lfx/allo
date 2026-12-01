/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 任务门重同步 + 重连重取（sf4）。缺陷形态：
 * - 任务门（注册表在途面 ∪ 会话级在途）只在课程 id 变化、结构读数终态与两处
 *   显式调用时重算。课时生成的终态帧、`ws.reconnected`、吃到 409 之后都不重算
 *   ——课时生成在跑时离开再返回，挂载时记为忙、按钮转圈；任务失败 / 取消后
 *   无人重算，一直转圈到重挂。
 * - `ws.reconnected` 是桥层合成本地事件（服务端不重放帧），学习域只有生长 Pill
 *   订阅；页面 `load()`、任务门、结构 / basis 读数都不重取，断线期间的变更
 *   一直缺失到下次无关刷新。
 * 挂真实 LearningPage（页面级 seam：路由 → 渲染面 → HTTP 边界 + WS 边界），
 * 同 index.course-switch.test 的装置仪式：jsdom 宿主、HTTP 边界 learningApi 逐
 * 用例打补丁并还原（afterEach 统一）。
 * WS 边界用**可控**哑 WebSocket（同 httpBridge.test 的 ResilienceFakeWebSocket）：
 * 真 ipcBridge 在订阅时建连，用例驱动 open / close / message。重连退避（≥1s 的
 * setTimeout）不真等——收进队列由用例手动放行，抖动场景不必等秒级退避。 */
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
import { MemoryRouter, Route, Routes } from 'react-router-dom';

import { ipcBridge } from '@/common';
import { BackendHttpError } from '@/common/adapter/httpBridge';
import commonZh from '@/renderer/services/i18n/locales/zh-CN/common.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage, notificationStore } from '@/renderer/components/notifications';
// Arco 2.66 + React 19：`ReactDOM.render` 已移除，组件库需要 main.tsx 同款
// react-19-adapter 引导（LessonStudy.activity-delete.test 同款先例）。
import '@arco-design/web-react/lib/_util/react-19-adapter';
// LearningModelSelector → useEffectiveModelTier → useCloudAuth 需要 Provider；
// 用真实 Provider（其 ipc effects 在测试宿主失败即降级、被 catch），不 mock
// （bun 的 mock.module 进程全局常驻，污染 test:ui 全套件——同波测试纪律）。
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { configService } from '@/common/config/configService';
import type { ProviderId } from '@/common/types/ids';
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

// ── jsdom 宿主（index.course-switch.test 同仪式） ──────────────────────────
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

// ── 可控哑 WebSocket（httpBridge.test 的 ResilienceFakeWebSocket 同款） ──────
// 真 ipcBridge 在首个订阅时 `new WebSocket()`；实例入列，用例驱动 open / close /
// message——`ws.reconnected` 由桥层在「有投递缺口的 socket 重新 open」时本地合成
// （发射器的 emit 是空操作，只能走插座事件）。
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

// ── 重连退避不真等 ─────────────────────────────────────────────────────────
// 桥层 `scheduleWsReconnect` 用 ≥1s 的 setTimeout 排重连（1s → 2s → 4s…）。抖动
// 场景一例内要断线多次，真等秒级退避既慢又漂。长定时器（≥1s）仍然真排（句柄
// 真实、clearTimeout 照常可用），只是多记一份供用例**提前放行**；放行过的之后
// 到点自然触发时是空操作——不真等，也不重复。
const BACKOFF_FLOOR_MS = 1_000;
const realSetTimeout = globalThis.setTimeout;
const realClearTimeout = globalThis.clearTimeout;
const longTimers = new Map<ReturnType<typeof setTimeout>, { armed: boolean; fire: () => void }>();
globals.setTimeout = ((callback: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
  if (typeof delay === 'number' && delay >= BACKOFF_FLOOR_MS) {
    const entry = { armed: true, fire: () => undefined };
    entry.fire = () => {
      if (!entry.armed) return;
      entry.armed = false;
      callback(...args);
    };
    const handle = realSetTimeout(entry.fire, delay);
    longTimers.set(handle, entry);
    return handle;
  }
  return realSetTimeout(callback, delay, ...args);
}) as unknown as typeof setTimeout;
globals.clearTimeout = ((handle: ReturnType<typeof setTimeout> | undefined) => {
  longTimers.delete(handle as ReturnType<typeof setTimeout>);
  realClearTimeout(handle);
}) as unknown as typeof clearTimeout;

let root: Root | null = null;
const container = win.document.getElementById('root') as HTMLElement;

afterAll(async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  for (const handle of longTimers.keys()) realClearTimeout(handle);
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

// ── 夹具 ──────────────────────────────────────────────────────────────────

const COURSE = 'course-a';
const TITLE = '课程甲';
const BLOCK = '甲课专属块';
/** 本课唯一节点（未生成）：学习 Tab 主推荐卡与课时块各有一枚「生成内容」入口。 */
const LESSON = 'l1';

const summary = (): CourseSummary => ({
  id: COURSE,
  title: TITLE,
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

const graphDetail = (lessons: Lesson[] = [lesson(LESSON, '节点甲', false)]): CourseDetail => ({
  course: { ...summary(), total_lessons: lessons.length },
  enrollment_id: null,
  modules: [{ id: 'm-1', title: '学习图', description: '', position: 0, lessons }],
  next_lesson_id: null,
  due_review_count: 0,
  overloaded_lessons: 0,
  graph: {
    goal: '冒烟目标',
    recommended: lessons.slice(0, 1).map((item) => item.id),
    blocked: [],
    prerequisite_gaps: [],
    ready_count: lessons.length,
    ready_target: 7,
    ready_trigger: 3,
    growth_running: false,
  },
});

const structureProjection = (withMounts = false): LearningStructureView => ({
  course_id: COURSE,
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
    blocks: [
      {
        name: BLOCK,
        slug: 'block-01',
        spine: '主线一',
        stage: 'basic',
        note: '',
        layer: 0,
        no_prereq: true,
        door_refs: [],
      },
    ],
    edges: [],
    gaps: [],
    quality: [],
    groups: [],
    block_names: [BLOCK],
    matrix: [],
    hubs: [],
  },
  terrain: null,
  // null = 无可自动呈现的新结构（不抢焦点到结构图页签）
  generated_at: null,
  mounts: withMounts
    ? {
        stale: false,
        entries: [],
        index: [],
        states: [],
        observations: [],
        mounted_count: 0,
        outside_count: 0,
        not_evaluated_count: 0,
      }
    : null,
});

/** 注册表任务行：kind 取后端机器名（lesson / structure / structure_mount /
 * structure_repair）。 */
const taskRow = (kind: string, state: string, nodeId: string | null = null): LearningGenerationTaskView => ({
  key: `${kind}:${COURSE}${nodeId === null ? '' : `:${nodeId}`}`,
  kind,
  course_id: COURSE,
  node_id: nodeId,
  topic: '',
  state,
  step: null,
  detail: null,
  elapsed_secs: state === 'running' ? 42 : null,
  queued_at_ms: null,
  queue_position: null,
});

/** 槽冲突 409（d6/d7：`isGenerationConflict` 认「(409) + already running +
 * 键片段」）。detail 即后端错误句。 */
const slotConflict = (path: string, detail: string): BackendHttpError =>
  new BackendHttpError({
    method: 'POST',
    path,
    status: 409,
    body: { success: false, error: `Conflict: ${detail}`, code: 'CONFLICT' },
  });

// ── HTTP 边界替身 ──────────────────────────────────────────────────────────

/** 手动放行的延期 promise：让一次请求「迟到」。 */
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
  mountStructure: learningApi.mountStructure,
  repairStructure: learningApi.repairStructure,
  regenerateGraphStructure: learningApi.regenerateGraphStructure,
};

afterEach(async () => {
  await unmountIfNeeded();
  for (const [key, value] of Object.entries(realApi)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
  AppMessage.clear();
  configService.setLocal('learning.reviewSessionLimit', undefined);
  configService.setLocal('learning.autogenModel', undefined);
});

const basisViewFixture = (): BasisView => ({
  course_id: COURSE,
  doors: [],
  blocks: [],
  concepts: [],
  unresolved_concept_ids: [],
  declarations: 0,
  enabled: true,
});

/** 挂载期读数的离场缺省：一课一节点（未生成）的图课程，结构投影在场、注册表
 * 快照为空、补批判定拒绝（防自动补批 POST 真发）。可逐项覆写。 */
const stubPageApi = (overrides: Partial<typeof realApi> = {}) => {
  learningApi.listCourses = async () => [summary()];
  learningApi.listDueReviews = async () => [];
  learningApi.getCourse = async () => graphDetail();
  learningApi.listTags = async () => [];
  learningApi.checkinToday = async () => ({
    review_day: 20261130,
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
  learningApi.declareBasis = async () => {
    throw new Error('not used (test fixture)');
  };
  learningApi.growGraph = async () => ({ kicked: true });
  learningApi.generateLesson = async () => ({
    task_key: `lesson:${COURSE}:${LESSON}`,
    lesson_id: LESSON,
    course_id: COURSE,
    state: 'queued',
    poll: '/api/learning/generation-tasks',
  });
  learningApi.mountStructure = async () => {
    throw new Error('not used (test fixture)');
  };
  learningApi.repairStructure = async () => {
    throw new Error('not used (test fixture)');
  };
  learningApi.regenerateGraphStructure = async () => {
    throw new Error('not used (test fixture)');
  };
  for (const [key, value] of Object.entries(overrides)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
};

/** 给已装的替身计数：挂载后取基线，断言只看动作之后的增量。 */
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

// ── 挂载与 WS 驱动 ─────────────────────────────────────────────────────────

/** 让 lazy 分包、挂载期读数与延期 promise 的后续链都落地。 */
const flush = async (rounds = 6) => {
  for (let index = 0; index < rounds; index += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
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

const latestSocket = (): ControlledWebSocket => {
  const socket = ControlledWebSocket.instances.at(-1);
  if (!socket) throw new Error('no websocket instance yet');
  return socket;
};

/** 清掉桥层遗留的投递缺口旗（上一例断线留下的 `wsHadDeliveryGap`）：挂一个哑
 * 订阅建连并 open 一次，让可能挂着的 `ws.reconnected` 只打到哑订阅上，页面挂载
 * 后的首个 open 才是干净的「首连」。 */
const drainDeliveryGap = async () => {
  const off = ipcBridge.conversation.reconnected.on(() => undefined);
  await act(async () => {
    latestSocket().dispatch('open', {});
  });
  off();
};

/** 保活订阅（装置自用）：桥层只在还有订阅者时排重连（`scheduleWsReconnect`
 * 见零订阅即返回）。页面在某些分支（如首载失败的错误卡）可能自己不订阅任何
 * WS 事件——装置挂一个哑订阅，保证「断线 → 重连」这条路对用例始终可用；顺带
 * 数 `ws.reconnected` 送达次数（用例据此自检重连事件确实发出来了）。 */
let keepAliveOff: (() => void) | null = null;
let reconnectEvents = 0;
const deliveredReconnects = (): number => reconnectEvents;

const mountPage = async (initialEntry = `/learn/${COURSE}`) => {
  await unmountIfNeeded();
  await drainDeliveryGap();
  reconnectEvents = 0;
  keepAliveOff = ipcBridge.conversation.reconnected.on(() => {
    reconnectEvents += 1;
  });
  const instance = await initTestI18n();
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <CloudAuthProvider>
          <MemoryRouter initialEntries={[initialEntry]}>
            <Routes>
              <Route path='/learn' element={<LearningPage />} />
              <Route path='/learn/:id' element={<LearningPage />} />
            </Routes>
          </MemoryRouter>
        </CloudAuthProvider>
      </I18nextProvider>
    );
  });
  await flush();
  // 首连（无缺口 → 不发 ws.reconnected）：此后挂载期读数已落定，计数从这里起。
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

const clickTab = async (title: string) => {
  const tab = Array.from(container.querySelectorAll('[role="tab"]')).find((element) =>
    (element.textContent ?? '').includes(title)
  );
  expect(tab).toBeDefined();
  await click(tab as Element);
};

/** 当前激活页签的正文（不含页签头与头部区）。 */
const activePaneText = (): string =>
  container.querySelector('.arco-tabs-content-item-active')?.textContent ?? '';

const errorCardText = (): string | null =>
  container.querySelector('[role="alert"] .arco-result')?.textContent ?? null;

/** 主推荐卡的「生成内容」钮（课时块的入口文案是「生成课时内容」，不含本串）。 */
const generateLoading = (): boolean =>
  buttonWithText('生成内容')?.classList.contains('arco-btn-loading') ?? false;

/** 服务端推一帧到当前插座（事件名 / 载荷同 httpBridge 的消息信封）。 */
const sendFrame = async (name: string, data: unknown) => {
  await act(async () => {
    latestSocket().dispatch('message', { data: JSON.stringify({ name, data }) });
    await Promise.resolve();
  });
  await flush(3);
};

const sendLessonFrame = (phase: string, lessonId?: string) =>
  sendFrame('learning.lesson-generation', { phase, lesson_id: lessonId });

/** 断线：当前插座 close（code 1006，同网络丢失）→ 桥层记投递缺口、排重连退避。
 * 返回这次排下的退避定时器句柄（见 resumeSocket）。 */
const dropSocket = async () => {
  const before = new Set(longTimers.keys());
  await act(async () => {
    latestSocket().dispatch('close', { code: 1006, reason: 'network lost' });
  });
  const scheduled = [...longTimers.keys()].filter((handle) => !before.has(handle));
  if (scheduled.length === 0) throw new Error('close did not schedule a reconnect backoff');
  return scheduled;
};

/** 重连：放行断线时排下的退避 → 桥层重建插座 → open。桥层只在「有投递缺口的
 * socket 重新 open」时本地合成 `ws.reconnected`。 */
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

/** 一次完整的「断线 → 重连成功」（= 一个 `ws.reconnected`）。 */
const reconnect = async () => {
  const scheduled = await dropSocket();
  await resumeSocket(scheduled);
};

describe('LearningPage 任务门重同步：课时通道终态帧（sf4 R-a）', () => {
  test('课时任务终态帧（failed）：任务门重算，「生成内容」不再转圈', async () => {
    let snapshot: LearningGenerationTaskView[] = [taskRow('lesson', 'running', LESSON)];
    stubPageApi({ generationTasks: async () => snapshot });
    await mountPage();
    // 卡死路径的前半段：课时生成在跑时离开再返回——挂载时记为忙，按钮转圈。
    expect(generateLoading()).toBe(true);
    const registryReads = countCalls('generationTasks');

    // 任务到终态：注册表行已落定（终态只由快照落定，帧只是通知）。
    snapshot = [];
    await sendLessonFrame('failed', LESSON);

    expect(registryReads()).toBe(1);
    expect(generateLoading()).toBe(false);
  });

  test('课时任务终态帧（cancelled）同样重算：按钮不再转圈', async () => {
    let snapshot: LearningGenerationTaskView[] = [taskRow('lesson', 'running', LESSON)];
    stubPageApi({ generationTasks: async () => snapshot });
    await mountPage();
    expect(generateLoading()).toBe(true);
    const registryReads = countCalls('generationTasks');

    snapshot = [];
    await sendLessonFrame('cancelled', LESSON);

    expect(registryReads()).toBe(1);
    expect(generateLoading()).toBe(false);
  });

  /** 真钟等待（再核节拍 500ms 是真实定时器，不并入退避队列）。 */
  const wait = async (ms: number) => {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, ms));
    });
    await flush(2);
  };

  test('终态帧先于注册表落定（紧随帧的快照仍报在途）：隔拍再核，落定后按钮停转', async () => {
    // 后端先广播终态帧、后写注册表终态行（lesson.rs：emit 在 run 内，finish 在
    // run 返回之后）——紧随帧的那次快照可能仍是落定前的 running。只重算一次
    // 就此收手 = 读数停在「在途」，按钮照样转圈到重挂。
    let snapshot: LearningGenerationTaskView[] = [taskRow('lesson', 'running', LESSON)];
    let reads = 0;
    stubPageApi({
      generationTasks: async () => {
        reads += 1;
        return snapshot;
      },
    });
    await mountPage();
    expect(generateLoading()).toBe(true);
    const before = reads;

    await sendLessonFrame('failed', LESSON);
    // 紧随帧的那次重算读到落定前的快照：仍转圈——此刻不能收手。
    expect(reads).toBe(before + 1);
    expect(generateLoading()).toBe(true);

    // 注册表落定 → 下一拍再核读到终态。
    snapshot = [];
    await wait(700);
    expect(reads).toBe(before + 2);
    expect(generateLoading()).toBe(false);
  });

  test('再核有限次：快照一直报在途（真有新一轮在跑）就按上限停手，不无限请求', async () => {
    // 终态帧属于刚结束的那一轮；若同一课时随即又开一轮，快照如实报在途——
    // 再核不能把它磨成「空闲」，也不能无限轮询。
    stubPageApi({ generationTasks: async () => [taskRow('lesson', 'running', LESSON)] });
    await mountPage();
    expect(generateLoading()).toBe(true);
    const registryReads = countCalls('generationTasks');

    await sendLessonFrame('failed', LESSON);
    expect(generateLoading()).toBe(true);
    // 紧随帧 1 次 + 再核 3 次（每拍 500ms）；之后不再请求。
    await wait(1_900);
    expect(registryReads()).toBe(1 + 3);
    await wait(1_100);
    expect(registryReads()).toBe(1 + 3);
    expect(generateLoading()).toBe(true);
  });

  test('别的课时的终态帧不触发重算：只认本课节点', async () => {
    // 课时帧不带 course_id，只有 lesson_id——按本课节点集归属过滤。别的课在
    // 跑生成（预生成 / 别的页签）时每帧终态都来重算一次，纯属多余请求。
    stubPageApi({ generationTasks: async () => [taskRow('lesson', 'running', LESSON)] });
    await mountPage();
    expect(generateLoading()).toBe(true);
    const registryReads = countCalls('generationTasks');

    await sendLessonFrame('failed', 'lesson-of-another-course');

    expect(registryReads()).toBe(0);
    expect(generateLoading()).toBe(true);
  });
});

describe('LearningPage 重连重取（sf4 R-b）', () => {
  test('重连成功后主数据面重取：页面 load() 四片、注册表、结构投影、basis 读数各一次', async () => {
    stubPageApi();
    await mountPage();
    const pageReads = (['listCourses', 'listDueReviews', 'getCourse', 'listTags'] as const).map(
      (name) => [name, countCalls(name)] as const
    );
    const registryReads = countCalls('generationTasks');
    const structureReads = countCalls('graphStructure');
    const basisReads = countCalls('basisView');

    await reconnect();

    // 装置自检：桥层确实合成了一个 ws.reconnected。
    expect(deliveredReconnects()).toBe(1);
    // 服务端不重放断线期间的帧：各读数面只能靠重取追上。
    expect(Object.fromEntries(pageReads.map(([name, reads]) => [name, reads()]))).toEqual({
      listCourses: 1,
      listDueReviews: 1,
      getCourse: 1,
      listTags: 1,
    });
    expect(registryReads()).toBe(1);
    expect(structureReads()).toBe(1);
    expect(basisReads()).toBe(1);
  });

  test('断线期间课时任务到终态（终态帧丢失）：重连后任务门跟上，「生成内容」不再转圈', async () => {
    let snapshot: LearningGenerationTaskView[] = [taskRow('lesson', 'running', LESSON)];
    stubPageApi({ generationTasks: async () => snapshot });
    await mountPage();
    expect(generateLoading()).toBe(true);

    // 断线；任务在断线期间落定——终态帧不重放，页面一无所知。
    const scheduled = await dropSocket();
    snapshot = [];
    // 重连成功 → 重取。
    await resumeSocket(scheduled);

    expect(generateLoading()).toBe(false);
  });

  test('首载失败出了错误卡：重连重取成功后错误卡退场，课程照常渲染', async () => {
    let reachable = false;
    stubPageApi({
      getCourse: async () => {
        if (!reachable) throw new Error('backend unreachable (test fixture)');
        return graphDetail();
      },
    });
    await mountPage();
    expect(errorCardText()).toContain('课程信息读取失败');
    expect(container.textContent).not.toContain(TITLE);

    // 后端恢复 + 重连成功 → 重取成功 → 错误卡消失（sf2 错误态的正常出口）。
    reachable = true;
    await reconnect();

    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(TITLE);
  });
});

describe('LearningPage 重连抖动的在途合并（sf4 R-b）', () => {
  /** 挂载期读数即回、挂载后的读数进延期闸门（逐次放行）。 */
  const gatesAfterMount = <T,>(produce: () => T): { stub: () => Promise<T>; gates: Array<ReturnType<typeof deferred<T>>>; release: () => void } => {
    let mounted = false;
    const gates: Array<ReturnType<typeof deferred<T>>> = [];
    return {
      stub: () => {
        if (!mounted) return Promise.resolve(produce());
        const gate = deferred<T>();
        gates.push(gate);
        return gate.promise;
      },
      gates,
      release: () => {
        mounted = true;
      },
    };
  };

  const settle = async <T,>(gate: ReturnType<typeof deferred<T>>, value: T) => {
    await act(async () => {
      gate.resolve(value);
    });
    await flush();
  };

  test('页面重取在途时再次重连：不另起请求，在途落定后收尾补恰一次', async () => {
    const detail = gatesAfterMount(() => graphDetail());
    stubPageApi({ getCourse: detail.stub });
    await mountPage();
    detail.release();
    const detailReads = countCalls('getCourse');

    await reconnect();
    expect(detailReads()).toBe(1);
    // 抖动：在途期间又断又连两次——合并进在途那一次。
    await reconnect();
    await reconnect();
    expect(deliveredReconnects()).toBe(3);
    expect(detailReads()).toBe(1);

    // 在途读数可能早于后面的重连：落定后收尾补恰一次，读数才追上最后一个事件。
    await settle(detail.gates[0], graphDetail());
    expect(detailReads()).toBe(2);
    await settle(detail.gates[1], graphDetail());
    expect(detailReads()).toBe(2);
  });

  test('注册表重算在途时再次重连：不另起请求，收尾补恰一次', async () => {
    const snapshot = gatesAfterMount((): LearningGenerationTaskView[] => []);
    stubPageApi({ generationTasks: snapshot.stub });
    await mountPage();
    snapshot.release();
    const registryReads = countCalls('generationTasks');

    await reconnect();
    expect(registryReads()).toBe(1);
    await reconnect();
    await reconnect();
    expect(deliveredReconnects()).toBe(3);
    expect(registryReads()).toBe(1);

    await settle(snapshot.gates[0], []);
    expect(registryReads()).toBe(2);
    await settle(snapshot.gates[1], []);
    expect(registryReads()).toBe(2);
  });

  test('结构投影 / basis 读数在途时再次重连：不另起请求，收尾补恰一次', async () => {
    const structure = gatesAfterMount(() => structureProjection());
    const basis = gatesAfterMount(() => basisViewFixture());
    stubPageApi({ graphStructure: structure.stub, basisView: basis.stub });
    await mountPage();
    structure.release();
    basis.release();
    const structureReads = countCalls('graphStructure');
    const basisReads = countCalls('basisView');

    await reconnect();
    await reconnect();
    expect(deliveredReconnects()).toBe(2);
    expect(structureReads()).toBe(1);
    expect(basisReads()).toBe(1);

    await settle(structure.gates[0], structureProjection());
    await settle(basis.gates[0], basisViewFixture());
    expect(structureReads()).toBe(2);
    expect(basisReads()).toBe(2);
    await settle(structure.gates[1], structureProjection());
    await settle(basis.gates[1], basisViewFixture());
    expect(structureReads()).toBe(2);
    expect(basisReads()).toBe(2);
  });
});

describe('LearningPage 任务门重同步：任一 409 之后（sf4 R-a）', () => {
  /** 选上学习页的模型偏好：过 generateLesson 的模型门，请求才会真发。 */
  const armModelChoice = () => {
    configService.setLocal('learning.autogenModel', {
      provider_id: 'provider-1' as ProviderId,
      model: 'model-1',
    });
  };

  const loading = (text: string): boolean =>
    buttonWithText(text)?.classList.contains('arco-btn-loading') ?? false;

  test('课时生成吃到 409（任务其实在跑）：任务门重算，「生成内容」跟到在途态', async () => {
    // 挂载时注册表里没有这一行（任务是在别的页签 / 断线窗口里开的），按钮可
    // 点；点了被后端 409 挡回——真相是任务在跑，任务门该跟上，而不是留着
    // 一枚可点的按钮等人再点一次。
    let snapshot: LearningGenerationTaskView[] = [];
    stubPageApi({
      generationTasks: async () => snapshot,
      generateLesson: async () => {
        throw slotConflict(
          '/api/learning/lessons/l1/generate',
          'generation task already running: lesson:course-a:l1'
        );
      },
    });
    armModelChoice();
    await mountPage();
    expect(loading('生成内容')).toBe(false);
    const registryReads = countCalls('generationTasks');

    snapshot = [taskRow('lesson', 'running', LESSON)];
    await click(buttonWithText('生成内容')!);

    expect(registryReads()).toBe(1);
    expect(loading('生成内容')).toBe(true);
  });

  test('课时生成非 409 失败：不重算任务门（守卫）', async () => {
    stubPageApi({
      generateLesson: async () => {
        throw new Error('backend unreachable (test fixture)');
      },
    });
    armModelChoice();
    await mountPage();
    const registryReads = countCalls('generationTasks');

    await click(buttonWithText('生成内容')!);

    expect(registryReads()).toBe(0);
    expect(loading('生成内容')).toBe(false);
  });

  for (const action of [
    {
      label: '挂载',
      api: 'mountStructure',
      button: '重新检查',
      kind: 'structure_mount',
      slotKey: 'learning-mount-course-a',
      path: '/api/learning/courses/course-a/graph/structure/mount',
    },
    {
      label: '修补',
      api: 'repairStructure',
      button: '运行修补',
      kind: 'structure_repair',
      slotKey: 'learning-repair-course-a',
      path: '/api/learning/courses/course-a/graph/structure/repair',
    },
  ] as const) {
    test(`${action.label}吃到 409（另一端在跑）：任务门重算，${action.label}钮跟到在途态`, async () => {
      let snapshot: LearningGenerationTaskView[] = [];
      stubPageApi({
        graphStructure: async () => structureProjection(true),
        generationTasks: async () => snapshot,
        [action.api]: async () => {
          throw slotConflict(
            action.path,
            `course generation for this source is already running ("${action.slotKey}")`
          );
        },
      });
      await mountPage();
      await clickTab('结构图');
      expect(loading(action.button)).toBe(false);
      const registryReads = countCalls('generationTasks');

      snapshot = [taskRow(action.kind, 'running')];
      await click(buttonWithText(action.button)!);

      expect(registryReads()).toBe(1);
      expect(loading(action.button)).toBe(true);
    });
  }

  test('结构生成吃到 409（另一端在跑）：任务门重算，顶条徽章回到「生成中」', async () => {
    let snapshot: LearningGenerationTaskView[] = [];
    stubPageApi({
      // 结构缺失 → 头部保留首次「生成知识结构」入口。
      graphStructure: async () => ({ ...structureProjection(), structure: null }),
      generationTasks: async () => snapshot,
      regenerateGraphStructure: async () => {
        throw slotConflict(
          '/api/learning/courses/course-a/graph/structure/regenerate',
          'generation task already running: structure:course-a'
        );
      },
    });
    await mountPage();
    expect(container.textContent).not.toContain('生成中');
    expect(loading('生成知识结构')).toBe(false);
    const registryReads = countCalls('generationTasks');

    snapshot = [taskRow('structure', 'running')];
    await click(buttonWithText('生成知识结构')!);

    expect(registryReads()).toBe(1);
    expect(container.textContent).toContain('生成中');
  });
});

describe('LearningPage 任务门重同步：会话动作落定后的重算（sf4 并入 sf6）', () => {
  const loading = (text: string): boolean =>
    buttonWithText(text)?.classList.contains('arco-btn-loading') ?? false;

  /** 课程生成通道的裸帧派发（不经 act——本用例在 click 的 act 栈内从 api
   *  stub 里调它；挂载 / 修补回合没有 lesson_id 载荷，走 course 通道）。 */
  const dispatchCourseFrame = (event: string) => {
    latestSocket().dispatch(
      'message',
      {
        data: JSON.stringify({
          name: 'learning.course-generation',
          data: { course_id: COURSE, phase: event, event },
        }),
      }
    );
  };

  for (const action of [
    {
      label: '挂载',
      api: 'mountStructure',
      button: '重新检查',
      frame: 'structure_mount_completed',
    },
    {
      label: '修补',
      api: 'repairStructure',
      button: '运行修补',
      frame: 'structure_repair_completed',
    },
  ] as const) {
    test(`${action.label}成功但终态帧先于 HTTP 响应：落定清标记后重算任务门，${action.label}钮不卡转圈`, async () => {
      // 病灶（sf4 合并验证带回，临时测试证实）：终态帧先于 HTTP 响应到达，
      // 帧触发的任务门重算读到**未清的会话在途标记**（isInFlight），把
      // registryBusy.<mount|repair> 钉在「在途」；HTTP finally 清掉标记后
      // 无人再算——注册表读数停在「在途」，按钮转圈到重挂。
      let snapshot: LearningGenerationTaskView[] = [];
      stubPageApi({
        graphStructure: async () => structureProjection(true),
        generationTasks: async () => snapshot,
        [action.api]: async () => {
          dispatchCourseFrame(action.frame);
        },
      });
      await mountPage();
      await clickTab('结构图');
      expect(loading(action.button)).toBe(false);
      const registryReads = countCalls('generationTasks');

      snapshot = [];
      await click(buttonWithText(action.button)!);

      // finally 清标记后必须重算（declareBasis 同款收尾）：读数跟上、钮停转。
      expect(registryReads()).toBeGreaterThanOrEqual(2);
      expect(loading(action.button)).toBe(false);
    });
  }
});
