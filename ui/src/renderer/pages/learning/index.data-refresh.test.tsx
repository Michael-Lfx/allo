/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 写点显式刷新令牌（sf6 R-a / R-c）。缺陷形态：
 * - XpPanel / QuizOverviewBanner 只在挂载与 visibilitychange 时自拉：复习
 *   会话关闭后今日 XP 不更新；删课后检测横幅仍列已删课程。
 * - visibilitychange 触发的重取失败置 null 清场（XpPanel.tsx 一带）——
 *   有旧值不清场（sf6 R-c，B9 同族）。
 * - 题目管理页签常驻，复习弹窗里的归档/跳过/删除不重拉它的表格。
 * 令牌语义（票面订正节）：**只在写点显式 bump**——复习会话关闭、课程
 * 增删/改名、题目管理写点；`load()` 成功即自增会造成每张复习卡重拉常驻
 * 组件（重拉风暴），本文件按「写点 bump」钉行为。
 * 挂真实 LearningPage（页面级 seam），同 index.task-gate-resync.test 的
 * 装置仪式：jsdom 宿主、HTTP 边界 learningApi 逐用例打补丁并还原、可控
 * 哑 WebSocket 只为让桥层订阅干净建连（本文件不驱动重连）。 */
import * as bunTest from 'bun:test';
const { afterEach, describe, expect, test } = bunTest;
// The pinned bun-types in this checkout predate the afterAll declaration
// (same stale-types gap as index.task-gate-resync.test.tsx).
const afterAll = (bunTest as unknown as { afterAll: (callback: () => void) => void }).afterAll;
// @ts-expect-error jsdom has no bundled declarations and @types/jsdom is absent.
import { JSDOM } from 'jsdom';
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { createInstance } from 'i18next';
import { I18nextProvider, initReactI18next } from 'react-i18next';
import { MemoryRouter, Route, Routes } from 'react-router-dom';

import commonZh from '@/renderer/services/i18n/locales/zh-CN/common.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage, notificationStore } from '@/renderer/components/notifications';
// Arco 2.66 + React 19：`ReactDOM.render` 已移除，组件库需要 main.tsx 同款
// react-19-adapter 引导（index.task-gate-resync.test 同款先例）。
import '@arco-design/web-react/lib/_util/react-19-adapter';
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { configService } from '@/common/config/configService';
import { learningApi } from './api';
import type {
  CourseSummary,
  DueReview,
  QuestionEntry,
  QuizOverviewCourse,
  XpCalendar,
  XpReading,
} from './types';
import LearningPage from './index';

// ── jsdom 宿主（index.task-gate-resync.test 同仪式）；pretendToBeVisual 让
// document.visibilityState 如实报 'visible'（XpPanel 的重取门要读它）。 ────
const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', {
  url: 'http://localhost/',
  pretendToBeVisual: true,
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

// ── 可控哑 WebSocket（同 index.task-gate-resync.test）：只为让桥层的
// ws.reconnected 订阅干净建连；本文件不驱动断线 / 重连。 ──────────────────────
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

const xpReading = (todayXp: number): XpReading => ({
  review_day: 20261130,
  today_xp: todayXp,
  goal: 40,
  goal_achieved: false,
  settled_nodes: 0,
  total_nodes: 1,
  remaining_est: 10,
  eta_days: null,
  pace_xp: 0,
});

const xpCalendar = (): XpCalendar => ({ weeks: 12, tz_offset: 480, days: [] });

const dueReview = (): DueReview => ({
  id: 'review-1',
  source: 'course',
  enrollment_id: null,
  course_id: COURSE,
  course_title: TITLE,
  module_title: null,
  lesson_title: null,
  question: {
    activity_id: null,
    kind: 'fill_in_blank',
    prompt: '1 + 1 = ____',
    options: [],
    matches: [],
  },
  due_at: 0,
  stability_days: 30,
  difficulty: 5,
  review_count: 3,
  lapse_count: 0,
  r: 0.9,
  edit_pending: false,
  edit_note: null,
});

/** 复习次数 / 稳定天数都达标的题目条目（utils.isReviewUnderdeveloped 阈值
 * 之上）→ 归档不追问、直接执行。 */
const questionEntry = (): QuestionEntry => ({
  source: 'custom',
  question_id: 'q-1',
  review_item_id: 'review-item-1',
  state: 'due',
  course_id: null,
  course_title: null,
  question_kind: 'fill_in_blank',
  prompt: '问题甲',
  options: [],
  answer: null,
  distractors: [],
  explanation: null,
  due_at: null,
  overdue: false,
  stability_days: 30,
  difficulty: 5,
  review_count: 5,
  lapse_count: 0,
  last_reviewed_at: null,
  updated_at: 0,
  tags: [],
  edit_pending: false,
  edit_note: null,
});

const quizOverviewRow = (): QuizOverviewCourse => ({
  course_id: COURSE,
  title: TITLE,
  settled_count: 6,
  trigger_count: 6,
  due: true,
});

// ── HTTP 边界替身 ──────────────────────────────────────────────────────────

const realApi = {
  listCourses: learningApi.listCourses,
  listDueReviews: learningApi.listDueReviews,
  getCourse: learningApi.getCourse,
  listTags: learningApi.listTags,
  checkinToday: learningApi.checkinToday,
  getXpReading: learningApi.getXpReading,
  getXpCalendar: learningApi.getXpCalendar,
  quizOverview: learningApi.quizOverview,
  listQuestions: learningApi.listQuestions,
  archiveCustomQuestion: learningApi.archiveCustomQuestion,
  deleteCourse: learningApi.deleteCourse,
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

/** 列表页首载与常驻读数面的离场缺省；可逐项覆写。 */
const stubListPageApi = (overrides: Partial<typeof realApi> = {}) => {
  learningApi.listCourses = async () => [summary()];
  learningApi.listDueReviews = async () => [];
  learningApi.getCourse = async () => {
    throw new Error('list route does not fetch detail (test fixture)');
  };
  learningApi.listTags = async () => [];
  learningApi.checkinToday = async () => ({
    review_day: 20261130,
    goal: 40,
    reviewed_count: 0,
    completed: false,
    locked_at: null,
  });
  learningApi.getXpReading = async () => xpReading(0);
  learningApi.getXpCalendar = async () => xpCalendar();
  learningApi.quizOverview = async () => [];
  learningApi.listQuestions = async () => [];
  learningApi.archiveCustomQuestion = async () => {
    throw new Error('not used (test fixture)');
  };
  learningApi.deleteCourse = async () => {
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

// ── 挂载与驱动 ─────────────────────────────────────────────────────────────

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
  container.innerHTML = '';
};

/** 干净首连：桥层首个订阅建连后 open 一次（无投递缺口 → 不发重连事件）。 */
const drainDeliveryGap = async () => {
  const socket = ControlledWebSocket.instances.at(-1);
  if (!socket) throw new Error('no websocket instance yet');
  await act(async () => {
    socket.dispatch('open', {});
  });
};

const mountListPage = async () => {
  await unmountIfNeeded();
  const instance = await initTestI18n();
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <CloudAuthProvider>
          <MemoryRouter initialEntries={['/learn']}>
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
  await drainDeliveryGap();
  await flush();
};

const click = async (element: Element) => {
  await act(async () => {
    element.dispatchEvent(new win.MouseEvent('click', { bubbles: true }));
    await Promise.resolve();
  });
  await flush();
};

/** 轮询等元素出现（弹层按 CSSTransition / lazy 分包节拍异步上屏，紧随动作
 *  的单次 flush 可能赶不上）。 */
const waitFor = async (probe: () => Element | null): Promise<Element> => {
  for (let round = 0; round < 40 && probe() === null; round += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
  }
  const element = probe();
  expect(element).not.toBeNull();
  return element as Element;
};

const buttonWithText = (text: string): HTMLButtonElement | null => {
  const buttons = Array.from(container.querySelectorAll('button'));
  return buttons.find((button) => (button.textContent ?? '').includes(text)) ?? null;
};

/** 当前激活页签里的按钮（题目管理表格的操作钮与课程卡的钮同文案时用它）。 */
const buttonInActivePane = (text: string): HTMLButtonElement | null => {
  const pane = container.querySelector('.arco-tabs-content-item-active');
  if (!pane) return null;
  const buttons = Array.from(pane.querySelectorAll('button'));
  return buttons.find((button) => (button.textContent ?? '').includes(text)) ?? null;
};

const clickTab = async (title: string) => {
  const tab = Array.from(container.querySelectorAll('[role="tab"]')).find((element) =>
    (element.textContent ?? '').includes(title)
  );
  expect(tab).toBeDefined();
  await click(tab as Element);
};

/** 复习弹窗本体（Arco Modal 的 portal 容器不在 #root 里，查 body）。 */
const sessionDialog = (): Element | null => win.document.body.querySelector('.arco-modal');

/** 弹窗关闭钮（叉号；同走 Modal onCancel → 页面的 onClose 收尾）。 */
const sessionCloseIcon = (): Element | null =>
  sessionDialog()?.querySelector('.arco-modal-close-icon') ?? null;

/** 确认框 footer 的主钮（删除课程的最终确认等）。 */
const confirmOkButton = (): HTMLButtonElement | null => {
  const footer = sessionDialog()?.querySelector('.arco-modal-footer');
  if (!footer) return null;
  const buttons = Array.from(footer.querySelectorAll<HTMLButtonElement>('button'));
  return buttons.find((button) => button.classList.contains('arco-btn-primary')) ?? null;
};

/** 动作期间新弹出的提示（按 key 与动作前快照求差）。 */
const newToastsDuring = async (action: () => Promise<void>) => {
  const before = new Set(notificationStore.getSnapshot().map((record) => record.key));
  await action();
  return notificationStore.getSnapshot().filter((record) => !before.has(record.key));
};

const visibilitychange = async () => {
  await act(async () => {
    win.document.dispatchEvent(new win.Event('visibilitychange'));
    await Promise.resolve();
  });
  await flush();
};

// ── 用例 ───────────────────────────────────────────────────────────────────

describe('学习页写点显式刷新令牌（sf6 R-a）', () => {
  test('复习会话关闭后今日 XP 重取更新', async () => {
    let reading = xpReading(5);
    stubListPageApi({
      listDueReviews: async () => [dueReview()],
      getXpReading: async () => reading,
    });
    await mountListPage();
    // 复习横幅默认展开（无持久化偏好）：XP 面板挂载即拉一次。
    expect(container.textContent).toContain('5/40');

    // 复习结算发生在会话期间（后端入账）；这里以关闭后的重取读数为准。
    reading = xpReading(12);
    await click(buttonWithText('开始复习')!);
    await waitFor(() => sessionCloseIcon());
    await click(sessionCloseIcon()!);

    // 关闭是写点：令牌 bump → XpPanel 重拉 → 今日 XP 跟上。
    expect(container.textContent).toContain('12/40');
  });

  test('删课后检测横幅不再列已删课程', async () => {
    let overview = [quizOverviewRow()];
    let courseList = [summary()];
    stubListPageApi({
      listCourses: async () => courseList,
      quizOverview: async () => overview,
      deleteCourse: async () => undefined,
    });
    await mountListPage();
    // 检测横幅列出该课（due 行）。
    expect(container.textContent).toContain(TITLE);

    // 删课（写点）：卡片删除钮 → 确认框主钮。
    overview = [];
    courseList = [];
    await click(buttonWithText('删除')!);
    await waitFor(() => confirmOkButton());
    await click(confirmOkButton()!);

    // 删课是写点：令牌 bump → 横幅重拉 → 已删课程退场（现在仍列旧课名）。
    expect(container.textContent).not.toContain(TITLE);
  });

  test('题目管理页签常驻：复习会话关闭后题表重拉', async () => {
    let questions = [questionEntry()];
    stubListPageApi({
      listDueReviews: async () => [dueReview()],
      listQuestions: async () => questions,
    });
    await mountListPage();
    await clickTab('问题管理');
    const questionReads = countCalls('listQuestions');
    expect(questionReads()).toBe(0);

    // 复习会话里归档/跳过/删除会改题表；关闭会话时题目管理应重拉跟上。
    questions = [];
    await click(buttonWithText('开始复习')!);
    await waitFor(() => sessionCloseIcon());
    await click(sessionCloseIcon()!);

    expect(questionReads()).toBe(1);
    expect(container.textContent).toContain('暂无');
  });
});

describe('XP 重取失败保留旧值（sf6 R-c）', () => {
  test('visibilitychange 触发的失败重取不清场：保留旧读数 + 轻提示', async () => {
    let reachable = true;
    stubListPageApi({ getXpReading: async () => xpReading(5) });
    await mountListPage();
    expect(container.textContent).toContain('5/40');

    stubListPageApi({
      getXpReading: async () => {
        if (!reachable) throw new Error('backend unreachable (test fixture)');
        return xpReading(5);
      },
    });
    reachable = false;
    const toasts = await newToastsDuring(visibilitychange);

    // 有旧值不清场：读数仍是 5/40（现在置 null → 回落打卡计数），进度尺行
    // （只在 reading 非空时渲染）也仍在——两条同验「读数对象没被清」。
    expect(container.textContent).toContain('5/40');
    expect(container.textContent).toContain('已结算 0/1 节点');
    // 轻提示恰一条（词典句，非阻塞；现在失败静默 → 0 条）。
    expect(toasts.length).toBe(1);
  });
});

describe('题目管理写点单次拉取（sf6 订正节：删冗余一跳）', () => {
  test('归档后本表恰一次重拉，页面读数面照常刷新', async () => {
    let questions = [questionEntry()];
    stubListPageApi({
      listQuestions: async () => questions,
      archiveCustomQuestion: async () => undefined,
    });
    await mountListPage();
    await clickTab('问题管理');
    const questionReads = countCalls('listQuestions');
    const dueReads = countCalls('listDueReviews');
    expect(questionReads()).toBe(0);

    questions = [];
    await click(buttonInActivePane('归档')!);

    // 本表恰一次（消费方删掉写点里的冗余自拉，令牌只触发一次）。
    expect(questionReads()).toBe(1);
    // 页面读数面照常刷新（复习横幅的到期队列要跟上归档）。
    expect(dueReads()).toBe(1);
    expect(container.textContent).toContain('暂无');
  });
});
