/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 学习页错误态（sf2）：首载失败不得伪装成「还没有课程」。缺陷形态：后端
 * 不可达或断网时 `load()` 失败只弹 toast、四片 state 仍空，列表分支把空数组
 * 渲染成「还没有课程」——用户会以为数据丢失；带 id 进入而 getCourse 失败则
 * 落回课程列表分支（URL 仍是 /learn/:id）。
 * 契约（map §十 R8 裁决）：
 * - 「主片失败 ∧ 本路由目标从未成功」才出错误态：列表路由 = 整页错误卡 +
 *   重试；课程路由 = 课程位错误态 + 重试 + 返回课程列表，不落列表分支。主片 =
 *   路由目标本身（课程列表 / 当前课程详情），错误卡只挂在它失败的那条路由上。
 * - 重试 = 再次 load()；在途不进首载的全屏加载态（它会卸载复习弹窗）。
 * - 逐请求落定：次片失败保留旧值、只 toast；有旧数据时主片重取失败同样只
 *   toast；「成功且为空」之后的失败保留空态。
 * - 错误卡文案走词典（errorMessage 单源映射句），后端原文不上屏（o1）。
 * 挂真实 LearningPage（页面级 seam：路由 → 渲染面 → HTTP 边界），同
 * index.course-switch.test 的装置仪式：jsdom 宿主、HTTP 边界 learningApi 逐用例
 * 打补丁并还原（afterEach 统一）、WebSocket 换哑插座。
 * 课程夹具用传统课程（graph = null → CourseWorkspace），错误态替换的是课程位
 * 本身，用不到学习图工作区的挂载读数。 */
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

import { BackendHttpError, BackendRequestError } from '@/common/adapter/httpBridge';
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
import { learningApi } from './api';
import type { CourseDetail, CourseSummary, DueReview } from './types';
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
// 哑 WebSocket：构造即挂起（永不 open/error），事件订阅链路在测试宿主保持惰性。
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

const initTestI18n = async () => {
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: 'zh-CN',
    fallbackLng: 'zh-CN',
    resources: {
      // 重试钮走通用词典 common.retry（跨页既有写法）。
      'zh-CN': { translation: { learning: learningZh, common: commonZh } },
    },
    interpolation: { escapeValue: false },
  });
  return instance;
};

// ── 人面固定句（独立事实源，词典措辞直书） ─────────────────────────────────

/** 空态句（learning.noCourses）——首载失败时绝不能出现。 */
const EMPTY_HINT = '还没有课程';
/** 传输层故障的词典映射句（learning.networkUnstable，errorMessage 单源）。 */
const NETWORK_HINT = '网络不稳定，请稍后再试';
/** 5xx 的词典映射句（learning.serviceUnavailable）。 */
const SERVICE_HINT = '服务暂时不可用，请稍后再试';
/** 列表路由首载失败的错误卡标题。 */
const PAGE_LOAD_FAILED_TITLE = '学习页加载失败';
/** 课程位错误态标题（learning.courseInfoLoadFailed，o1 既有键）。 */
const COURSE_LOAD_FAILED_TITLE = '课程信息读取失败';
/** 课程位错误态的返回钮：与工作区的「返回课程」区分开。 */
const BACK_TO_LIST = '返回课程列表';
const RETRY = '重试';
/** 传输层原始报文：只进 console，不得上屏（o1「后端原文不上 UI」）。 */
const RAW_TRANSPORT_DETAIL = 'Backend GET /api/learning/courses network (ECONNREFUSED raw secret)';

const networkFailure = () => new BackendRequestError('network', RAW_TRANSPORT_DETAIL);

// ── 夹具 ──────────────────────────────────────────────────────────────────

const COURSE_A = 'course-a';
const COURSE_B = 'course-b';
const TITLE_A = '课程甲';
const TITLE_B = '课程乙';
/** 列表页副标题：列表分支在场的证据之一（课程位错误态不得出现）。 */
const LIST_SUBTITLE = learningZh.subtitle;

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
  course_kind: 'traditional',
  learning_goal: null,
  sampling: null,
  source_plan: null,
});

/** 传统课程详情（零课时）：走 CourseWorkspace。 */
const traditionalDetail = (id: string, title: string): CourseDetail => ({
  course: summary(id, title),
  enrollment_id: null,
  modules: [],
  next_lesson_id: null,
  due_review_count: 0,
  overloaded_lessons: 0,
  graph: null,
});

const details: Record<string, CourseDetail> = {
  [COURSE_A]: traditionalDetail(COURSE_A, TITLE_A),
  [COURSE_B]: traditionalDetail(COURSE_B, TITLE_B),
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

// ── HTTP 边界替身 ──────────────────────────────────────────────────────────

/** 手动放行的延期 promise：让一次请求停在路上，观察在途期间的渲染面。 */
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
  quizOverview: learningApi.quizOverview,
  quizProgress: learningApi.quizProgress,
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
  AppMessage.clear();
  // 页面级配置（复习限额）不跨用例残留。
  configService.setLocal('learning.reviewSessionLimit', undefined);
});

/** 挂载期读数的离场缺省：两门课程、空到期队列、空标签、注册表快照为空。
 * 可逐项覆写。 */
const stubPageApi = (overrides: Partial<typeof realApi> = {}) => {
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
  learningApi.quizOverview = async () => [];
  learningApi.quizProgress = async () => ({ settled_count: 0, trigger_count: 6, due: false });
  for (const [key, value] of Object.entries(overrides)) {
    (learningApi as unknown as Record<string, unknown>)[key] = value;
  }
};

// ── 挂载与交互 ─────────────────────────────────────────────────────────────

let navigateTo: (to: string) => void = () => undefined;
let currentPathname = '/';
/** 路由柄：换参即同实例跨路由，并读回当前路径。 */
const RouteProbe: React.FC = () => {
  const navigate = useNavigate();
  const location = useLocation();
  navigateTo = (to) => void navigate(to);
  currentPathname = location.pathname;
  return null;
};

let pageMounts = 0;
/** 页面实例计数：错误态与重试都不得重挂页面（重挂会丢复习会话等页面级状态）。 */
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

const mountPage = async (initialEntry: string) => {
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
                组件——换路由不重挂，页面实例跨路由存活。 */}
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

/** 错误卡（Arco Result，挂在 role=alert 的错误页容器里）内的全部可见文字；
 * 没有错误卡时为 null。限定到 Result：工作区里的常驻 Alert 同样是
 * role=alert，不混为一谈。 */
const errorCardText = (): string | null =>
  container.querySelector('[role="alert"] .arco-result')?.textContent ?? null;

/** 当前在场的 toast 文案（errorMessage 单源映射句）。只数 active 记录：
 * afterEach 的 clear() 让上一例的 toast 进入 120ms 的退场期，退场中的记录
 * 仍留在快照里，按整张快照数会在相邻用例间偶发多出一条。 */
const toastTexts = () =>
  notificationStore
    .getSnapshot()
    .filter((record) => record.status === 'active')
    .map((record) => String(record.content));

/** 变更复习限额 → load 换代重取（页面既有的重取入口之一）。 */
const triggerRefetch = async () => {
  await act(async () => {
    configService.setLocal('learning.reviewSessionLimit', 20);
  });
  await flush();
};

describe('LearningPage 列表首载失败错误态（sf2 R-a）', () => {
  test('对照：请求成功时正常渲染课程列表', async () => {
    stubPageApi();
    await mountPage('/learn');
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).toContain(TITLE_B);
    expect(errorCardText()).toBeNull();
  });

  test('课程列表首取失败（从未成功）：整页显示错误态与重试钮，不显示「还没有课程」空态', async () => {
    stubPageApi({
      listCourses: async () => {
        throw networkFailure();
      },
    });
    await mountPage('/learn');
    // 错误卡 = 词典标题 + 单源映射句；原始报文不上屏。
    expect(errorCardText()).toContain(PAGE_LOAD_FAILED_TITLE);
    expect(errorCardText()).toContain(NETWORK_HINT);
    expect(container.textContent).not.toContain(RAW_TRANSPORT_DETAIL);
    expect(container.textContent).not.toContain(EMPTY_HINT);
    expect(buttonWithText(RETRY)).not.toBeNull();
    // 错误卡是常驻提示，不再叠一条同文 toast。
    expect(toastTexts()).toEqual([]);
    // state 分支而非重挂：页面实例不变。
    expect(pageMounts).toBe(1);
  });

  test('点重试、请求成功：错误卡退场，课程列表正常渲染', async () => {
    let attempts = 0;
    stubPageApi({
      listCourses: async () => {
        attempts += 1;
        if (attempts === 1) throw networkFailure();
        return [summary(COURSE_A, TITLE_A), summary(COURSE_B, TITLE_B)];
      },
    });
    await mountPage('/learn');
    expect(errorCardText()).toContain(PAGE_LOAD_FAILED_TITLE);
    await click(buttonWithText(RETRY)!);
    await flush();
    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).toContain(TITLE_B);
    expect(container.textContent).not.toContain(EMPTY_HINT);
    expect(pageMounts).toBe(1);
  });

  test('重试在途：错误卡留在原位（不闪全屏加载态、不闪空态），重试钮进入加载态', async () => {
    const pending = deferred<CourseSummary[]>();
    let attempts = 0;
    stubPageApi({
      listCourses: () => {
        attempts += 1;
        if (attempts === 1) return Promise.reject(networkFailure());
        return pending.promise;
      },
    });
    await mountPage('/learn');
    const retry = buttonWithText(RETRY)!;
    await click(retry);
    await flush(2);
    expect(attempts).toBe(2);
    // 请求在途：仍是错误卡——没有全屏 Spin、没有「还没有课程」。
    expect(errorCardText()).toContain(PAGE_LOAD_FAILED_TITLE);
    expect(container.querySelector('.arco-spin')).toBeNull();
    expect(container.textContent).not.toContain(EMPTY_HINT);
    expect(retry.classList.contains('arco-btn-loading')).toBe(true);

    await act(async () => {
      pending.resolve([summary(COURSE_A, TITLE_A), summary(COURSE_B, TITLE_B)]);
    });
    await flush();
    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(TITLE_A);
    expect(pageMounts).toBe(1);
  });

  test('重试再次失败：错误卡保留并换成新的映射句，仍不出空态', async () => {
    let attempts = 0;
    stubPageApi({
      listCourses: async () => {
        attempts += 1;
        if (attempts === 1) throw networkFailure();
        throw new BackendHttpError({
          method: 'GET',
          path: '/api/learning/courses',
          status: 503,
          body: { error: 'raw backend detail', code: 'X' },
        });
      },
    });
    await mountPage('/learn');
    expect(errorCardText()).toContain(NETWORK_HINT);
    await click(buttonWithText(RETRY)!);
    await flush();
    expect(attempts).toBe(2);
    expect(errorCardText()).toContain(PAGE_LOAD_FAILED_TITLE);
    expect(errorCardText()).not.toContain(NETWORK_HINT);
    expect(errorCardText()).toContain(SERVICE_HINT);
    expect(container.textContent).not.toContain(RAW_TRANSPORT_DETAIL);
    expect(container.textContent).not.toContain('raw backend detail');
    expect(container.textContent).not.toContain(EMPTY_HINT);
  });

  test('请求在同步段就抛出（从未成功）：同样出错误态，不出空态', async () => {
    // HTTP 边界的任何失败形态都不得让空数组变成「还没有课程」——错误态的判据
    // 是「失败 ∧ 从未成功」，不依赖失败以哪种形式冒出来。
    stubPageApi({
      listCourses: (() => {
        throw networkFailure();
      }) as unknown as typeof learningApi.listCourses,
    });
    await mountPage('/learn');
    expect(errorCardText()).toContain(PAGE_LOAD_FAILED_TITLE);
    expect(errorCardText()).toContain(NETWORK_HINT);
    expect(container.textContent).not.toContain(EMPTY_HINT);
  });
});

describe('LearningPage 课程位错误态（sf2 R-b）', () => {
  /** 课程位错误态的共同断言：标题 + 映射句 + 两个钮，原始报文不上屏。 */
  const expectCourseSlotError = () => {
    expect(errorCardText()).toContain(COURSE_LOAD_FAILED_TITLE);
    expect(errorCardText()).toContain(NETWORK_HINT);
    expect(container.textContent).not.toContain(RAW_TRANSPORT_DETAIL);
    expect(buttonWithText(RETRY)).not.toBeNull();
    expect(buttonWithText(BACK_TO_LIST)).not.toBeNull();
    // 不落列表分支：列表页副标题与课程卡片都不在场。
    expect(container.textContent).not.toContain(LIST_SUBTITLE);
    expect(container.textContent).not.toContain(TITLE_B);
    // 错误卡是常驻提示，不叠 toast。
    expect(toastTexts()).toEqual([]);
    expect(pageMounts).toBe(1);
  };

  test('带 id 进入而课程详情取数失败：课程位显示错误态与「返回课程列表」，不落课程列表', async () => {
    stubPageApi({ getCourse: async () => {
      throw networkFailure();
    } });
    await mountPage(`/learn/${COURSE_A}`);
    expectCourseSlotError();
    expect(container.textContent).not.toContain(TITLE_A);
    expect(currentPathname).toBe(`/learn/${COURSE_A}`);
  });

  test('点「返回课程列表」回到列表：课程列表正常显示', async () => {
    stubPageApi({ getCourse: async () => {
      throw networkFailure();
    } });
    await mountPage(`/learn/${COURSE_A}`);
    expectCourseSlotError();
    await click(buttonWithText(BACK_TO_LIST)!);
    await flush();
    expect(currentPathname).toBe('/learn');
    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(LIST_SUBTITLE);
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).toContain(TITLE_B);
    expect(pageMounts).toBe(1);
  });

  test('课程位错误态点重试成功：课程工作区正常渲染', async () => {
    const pending = deferred<CourseDetail>();
    let attempts = 0;
    stubPageApi({
      getCourse: () => {
        attempts += 1;
        if (attempts === 1) return Promise.reject(networkFailure());
        return pending.promise;
      },
    });
    await mountPage(`/learn/${COURSE_A}`);
    const retry = buttonWithText(RETRY)!;
    await click(retry);
    await flush(2);
    // 在途：仍是课程位错误卡，重试钮加载态，不闪列表。
    expect(errorCardText()).toContain(COURSE_LOAD_FAILED_TITLE);
    expect(retry.classList.contains('arco-btn-loading')).toBe(true);
    expect(container.textContent).not.toContain(LIST_SUBTITLE);

    await act(async () => {
      pending.resolve(details[COURSE_A]);
    });
    await flush();
    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).not.toContain(LIST_SUBTITLE);
    expect(buttonWithText('返回课程')).not.toBeNull();
    expect(pageMounts).toBe(1);
  });

  test('从课程 A 切到课程 B 而 B 的详情取数失败：课程位显示错误态，不停留在 A 也不落列表', async () => {
    stubPageApi({
      getCourse: async (id) => {
        if (id === COURSE_B) throw networkFailure();
        return details[id] ?? null;
      },
    });
    await mountPage(`/learn/${COURSE_A}`);
    expect(container.textContent).toContain(TITLE_A);
    expect(errorCardText()).toBeNull();

    await act(async () => {
      navigateTo(`/learn/${COURSE_B}`);
    });
    await flush();
    expect(currentPathname).toBe(`/learn/${COURSE_B}`);
    expectCourseSlotError();
    // URL 已是 B：不能拿 A 的详情顶着显示。
    expect(container.textContent).not.toContain(TITLE_A);
  });

  test('复习会话开着时切到取数失败的课程：课程位出错误态，复习弹窗不被卸掉', async () => {
    stubPageApi({
      // 横幅的重取传课程 id 数组；课程复习会话传单个课程 id（字符串）。
      listDueReviews: async (_limit, courseId) =>
        typeof courseId === 'string' ? [reviewCard('r1')] : [],
      getCourse: async (id) => {
        if (id === COURSE_B) throw networkFailure();
        return details[id] ?? null;
      },
    });
    await mountPage('/learn');
    const review = Array.from(container.querySelectorAll('button')).find(
      (button) => button.textContent === '复习课程'
    )!;
    await click(review);
    await flush();
    const reviewModal = () => win.document.body.querySelector('.arco-modal');
    expect(reviewModal()).not.toBeNull();

    await act(async () => {
      navigateTo(`/learn/${COURSE_B}`);
    });
    await flush();
    expect(errorCardText()).toContain(COURSE_LOAD_FAILED_TITLE);
    expect(reviewModal()).not.toBeNull();
  });
});

describe('LearningPage 逐请求落定（sf2 R-b：分不清哪一片失败）', () => {
  test('课程详情取数成功而到期队列取数失败：课程照常渲染，只 toast', async () => {
    stubPageApi({
      listDueReviews: async () => {
        throw networkFailure();
      },
    });
    await mountPage(`/learn/${COURSE_A}`);
    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).not.toContain(LIST_SUBTITLE);
    expect(toastTexts()).toEqual([NETWORK_HINT]);
  });

  test('课程列表取数成功而到期队列取数失败（首载）：课程列表照常渲染，只 toast', async () => {
    stubPageApi({
      listDueReviews: async () => {
        throw networkFailure();
      },
    });
    await mountPage('/learn');
    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).toContain(TITLE_B);
    expect(container.textContent).not.toContain(EMPTY_HINT);
    expect(toastTexts()).toEqual([NETWORK_HINT]);
  });

  test('课程路由上课程列表取数失败（次片）：课程照常渲染，只 toast', async () => {
    stubPageApi({
      listCourses: async () => {
        throw networkFailure();
      },
    });
    await mountPage(`/learn/${COURSE_A}`);
    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(TITLE_A);
    expect(toastTexts()).toEqual([NETWORK_HINT]);
  });

  test('列表首载失败后经历史导航进入课程：错误卡退场，课程照常渲染', async () => {
    stubPageApi({
      listCourses: async () => {
        throw networkFailure();
      },
    });
    await mountPage('/learn');
    expect(errorCardText()).toContain(PAGE_LOAD_FAILED_TITLE);
    // 错误卡只挂在列表路由上：课程详情取得到就照常进课（列表片失败只 toast）。
    await act(async () => {
      navigateTo(`/learn/${COURSE_A}`);
    });
    await flush();
    expect(currentPathname).toBe(`/learn/${COURSE_A}`);
    expect(errorCardText()).toBeNull();
    expect(container.textContent).toContain(TITLE_A);
    expect(toastTexts()).toEqual([NETWORK_HINT]);
  });
});

describe('LearningPage 有旧数据时重取失败不清场（sf2 R-c / R8）', () => {
  test('课程列表成功且为空，之后重取失败：保留空态，不翻成错误态', async () => {
    let attempts = 0;
    stubPageApi({
      listCourses: async () => {
        attempts += 1;
        if (attempts === 1) return [];
        throw networkFailure();
      },
    });
    await mountPage('/learn');
    expect(container.textContent).toContain(EMPTY_HINT);
    expect(errorCardText()).toBeNull();

    await triggerRefetch();
    expect(attempts).toBe(2);
    expect(container.textContent).toContain(EMPTY_HINT);
    expect(errorCardText()).toBeNull();
    expect(toastTexts()).toEqual([NETWORK_HINT]);
  });

  test('已有课程列表时重取失败：保留旧课程，只 toast', async () => {
    let attempts = 0;
    stubPageApi({
      listCourses: async () => {
        attempts += 1;
        if (attempts === 1) return [summary(COURSE_A, TITLE_A), summary(COURSE_B, TITLE_B)];
        throw networkFailure();
      },
    });
    await mountPage('/learn');
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).toContain(TITLE_B);

    await triggerRefetch();
    expect(attempts).toBe(2);
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).toContain(TITLE_B);
    expect(container.textContent).not.toContain(EMPTY_HINT);
    expect(errorCardText()).toBeNull();
    expect(toastTexts()).toEqual([NETWORK_HINT]);
  });

  test('同一课程已有详情时重取失败：保留课程，只 toast', async () => {
    let attempts = 0;
    stubPageApi({
      getCourse: async () => {
        attempts += 1;
        if (attempts === 1) return details[COURSE_A];
        throw networkFailure();
      },
    });
    await mountPage(`/learn/${COURSE_A}`);
    expect(container.textContent).toContain(TITLE_A);
    expect(errorCardText()).toBeNull();

    await triggerRefetch();
    expect(attempts).toBe(2);
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).not.toContain(LIST_SUBTITLE);
    expect(errorCardText()).toBeNull();
    expect(toastTexts()).toEqual([NETWORK_HINT]);
  });
});

describe('LearningPage 空态只在列表取到之后渲染（sf2 R-a）', () => {
  /** 课程位错误态（详情与列表都没取到）点「返回课程列表」，列表首取停在
   * 路上——观察在途窗口里列表页的渲染面。 */
  const goBackFromCourseErrorWithListPending = async () => {
    const pending = deferred<CourseSummary[]>();
    let listAttempts = 0;
    stubPageApi({
      listCourses: () => {
        listAttempts += 1;
        return listAttempts === 1 ? Promise.reject(networkFailure()) : pending.promise;
      },
      getCourse: async () => {
        throw networkFailure();
      },
    });
    await mountPage(`/learn/${COURSE_A}`);
    expect(errorCardText()).toContain(COURSE_LOAD_FAILED_TITLE);
    await click(buttonWithText(BACK_TO_LIST)!);
    await flush(2);
    expect(currentPathname).toBe('/learn');
    expect(listAttempts).toBe(2);
    // 列表页壳在场，但列表还没取到：绝不能把空数组说成「还没有课程」。
    expect(container.textContent).toContain(LIST_SUBTITLE);
    expect(container.textContent).not.toContain(EMPTY_HINT);
    return pending;
  };

  test('在途窗口不出空态；列表取到后正常渲染课程', async () => {
    const pending = await goBackFromCourseErrorWithListPending();
    await act(async () => {
      pending.resolve([summary(COURSE_A, TITLE_A), summary(COURSE_B, TITLE_B)]);
    });
    await flush();
    expect(container.textContent).toContain(TITLE_A);
    expect(container.textContent).toContain(TITLE_B);
    expect(container.textContent).not.toContain(EMPTY_HINT);
  });

  test('在途窗口不出空态；列表又失败则出整页错误卡', async () => {
    const pending = await goBackFromCourseErrorWithListPending();
    await act(async () => {
      pending.reject(networkFailure());
    });
    await flush();
    expect(errorCardText()).toContain(PAGE_LOAD_FAILED_TITLE);
    expect(container.textContent).not.toContain(EMPTY_HINT);
  });
});
