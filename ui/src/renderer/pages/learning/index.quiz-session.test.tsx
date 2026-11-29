/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 测验会话意图态对账（sf1 R-c）：开测意图（quizSessionCourseId）只允许在它
 * 所属课程的路由上生效。缺陷形态：首页检测横幅点击「置意图 + 跳课程页」后，
 * 若课程详情加载失败或用户提前离开，意图残留——之后打开任意课程都会对
 * 「旧」课程自动开测并支付组卷成本（变式 LLM 调用）。
 * 对账口径是路由 `id`（不是 detail.course.id）：详情加载失败时 detail 不到
 * 达，按后者对账意图仍残留。
 * 挂真实 LearningPage（页面级 seam：路由 → 横幅 / 工作区 → HTTP 边界），同
 * index.load-failure.test 的装置仪式：jsdom 宿主、HTTP 边界 learningApi 逐
 * 用例打补丁并还原（afterEach 统一）、WebSocket 换哑插座。
 * 课程夹具用传统课程（graph = null → CourseWorkspace）。开测经 learningApi.quizStart
 * 观察：只记「有没有被调用、对哪门课」，回包永不 resolve（本文件不看会话内部）。 */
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

import { BackendRequestError } from '@/common/adapter/httpBridge';
import commonZh from '@/renderer/services/i18n/locales/zh-CN/common.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage } from '@/renderer/components/notifications';
// Arco 2.66 + React 19：`ReactDOM.render` 已移除，组件库需要 main.tsx 同款
// react-19-adapter 引导（index.load-failure.test 同款先例）。
import '@arco-design/web-react/lib/_util/react-19-adapter';
// LearningModelSelector → useEffectiveModelTier → useCloudAuth 需要 Provider；
// 用真实 Provider（其 ipc effects 在测试宿主失败即降级、被 catch），不 mock
// （bun 的 mock.module 进程全局常驻，污染 test:ui 全套件——同波测试纪律）。
import { CloudAuthProvider } from '@/renderer/hooks/context/CloudAuthContext';
import { configService } from '@/common/config/configService';
import { learningApi } from './api';
import type { CourseDetail, CourseSummary, QuizOverviewCourse, QuizRoundView } from './types';
import LearningPage from './index';

// ── jsdom 宿主（index.load-failure.test 同仪式） ──────────────────────────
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
      'zh-CN': { translation: { learning: learningZh, common: commonZh } },
    },
    interpolation: { escapeValue: false },
  });
  return instance;
};

// ── 人面固定句（独立事实源，词典措辞直书） ─────────────────────────────────

/** 检测横幅的到期标记（learning.quizOverviewDueTag）。 */
const DUE_TAG = '已就绪';
/** 测验弹窗标题（learning.quizSessionTitle）：会话容器在场的证据。 */
const QUIZ_MODAL_TITLE = '知识检测';
/** 课程位错误态标题（learning.courseInfoLoadFailed）。 */
const COURSE_LOAD_FAILED_TITLE = '课程信息读取失败';
const BACK_TO_LIST = '返回课程列表';
/** 课程卡片上的进课钮（learning.continue）。 */
const CONTINUE = '继续学习';

// ── 夹具 ──────────────────────────────────────────────────────────────────

const COURSE_A = 'course-a';
const COURSE_B = 'course-b';
const TITLE_A = '课程甲';
const TITLE_B = '课程乙';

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

/** 首页检测横幅的一行：课程 A 已到期。 */
const dueCourseA = (): QuizOverviewCourse => ({
  course_id: COURSE_A,
  title: TITLE_A,
  settled_count: 6,
  trigger_count: 6,
  due: true,
});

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

const networkFailure = () => new BackendRequestError('network', 'backend unreachable (test fixture)');

const realApi = {
  listCourses: learningApi.listCourses,
  listDueReviews: learningApi.listDueReviews,
  getCourse: learningApi.getCourse,
  listTags: learningApi.listTags,
  checkinToday: learningApi.checkinToday,
  generationTasks: learningApi.generationTasks,
  quizOverview: learningApi.quizOverview,
  quizProgress: learningApi.quizProgress,
  quizStart: learningApi.quizStart,
};

/** 开测调用记录：每门课一次一条；回包永不 resolve（本文件只看调用面）。 */
let quizStarts: string[] = [];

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

/** 挂载期读数的离场缺省：两门课程、空到期队列、空标签、注册表快照为空、
 * 横幅无到期课程、课程页检测入口未到期。可逐项覆写。 */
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
  learningApi.quizProgress = async () => ({ settled_count: 0, trigger_count: 6, due: true });
  quizStarts = [];
  learningApi.quizStart = (courseId) => {
    quizStarts.push(courseId);
    return new Promise<QuizRoundView>(() => undefined);
  };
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
/** 页面实例计数：对账是 state 分支，不得重挂页面（重挂会丢复习会话等页面级
 * 状态，也会让「残留意图被页面重挂顺带清掉」空转成立）。 */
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

/** 首页检测横幅里某门课的那一行（课程名 + 到期标记）。 */
const bannerRow = (title: string): HTMLButtonElement | null =>
  Array.from(container.querySelectorAll('button')).find(
    (button) =>
      (button.textContent ?? '').includes(title) && (button.textContent ?? '').includes(DUE_TAG)
  ) ?? null;

/** 从课程列表打开某门课（卡片上的「继续学习」）。 */
const openCourse = async (title: string) => {
  const card = Array.from(container.querySelectorAll('.arco-card')).find((element) =>
    (element.textContent ?? '').includes(title)
  );
  expect(card).toBeDefined();
  const open = Array.from(card!.querySelectorAll('button')).find(
    (button) => button.textContent === CONTINUE
  );
  expect(open).toBeDefined();
  await click(open!);
  await flush();
};

const buttonWithText = (text: string): HTMLButtonElement | null => {
  const buttons = Array.from(container.querySelectorAll('button'));
  return buttons.find((button) => (button.textContent ?? '').includes(text)) ?? null;
};

/** 测验会话容器在场的证据：弹窗标题（Portal 到 document.body）。 */
const quizModalOpen = (): boolean =>
  Array.from(win.document.body.querySelectorAll('.arco-modal-title')).some(
    (element) => element.textContent === QUIZ_MODAL_TITLE
  );

/** 课程位错误卡（role=alert 容器里的 Arco Result）内的可见文字；没有则 null。 */
const errorCardText = (): string | null =>
  container.querySelector('[role="alert"] .arco-result')?.textContent ?? null;

describe('LearningPage 测验意图态对账（sf1 R-c）', () => {
  test('横幅点击后详情还在路上就离开（提前离开）：意图不残留——之后打开别的课程不对旧课程开测，回到原课程也不自动开测', async () => {
    const slowA = deferred<CourseDetail>();
    stubPageApi({
      quizOverview: async () => [dueCourseA()],
      getCourse: (id) => (id === COURSE_A ? slowA.promise : Promise.resolve(details[id] ?? null)),
    });
    await mountPage('/learn');
    // 横幅行点击 = 对课程 A 的开测意图 + 跳课程页。
    await click(bannerRow(TITLE_A)!);
    await flush();
    expect(currentPathname).toBe(`/learn/${COURSE_A}`);
    // 详情在途：会话还没挂载（工作区分支未到）。
    expect(quizStarts).toEqual([]);

    // 用户不等了，回到列表。
    await act(async () => {
      navigateTo('/learn');
    });
    await flush();
    expect(currentPathname).toBe('/learn');
    await act(async () => {
      slowA.resolve(details[COURSE_A]);
    });
    await flush();

    // 缺陷形态：打开课程 B，残留的意图让「课程 A」的检测在 B 的页面上自动开测。
    await openCourse(TITLE_B);
    expect(currentPathname).toBe(`/learn/${COURSE_B}`);
    expect(container.textContent).toContain(TITLE_B);
    expect(quizStarts).toEqual([]);
    expect(quizModalOpen()).toBe(false);

    // 是清位而不是藏起来：回到课程 A 也不自动开测。
    await act(async () => {
      navigateTo(`/learn/${COURSE_A}`);
    });
    await flush();
    expect(container.textContent).toContain(TITLE_A);
    expect(quizStarts).toEqual([]);
    expect(quizModalOpen()).toBe(false);
    expect(pageMounts).toBe(1);

    // 对照：课程页内「开始检测」照常打开本课会话（对账不误伤正常入口）。
    await click(buttonWithText('开始检测')!);
    await flush();
    expect(quizStarts).toEqual([COURSE_A]);
    expect(quizModalOpen()).toBe(true);
  });

  test('横幅点击后课程详情加载失败（出错误卡）：意图不残留——返回列表再打开别的课程不对旧课程开测', async () => {
    stubPageApi({
      quizOverview: async () => [dueCourseA()],
      getCourse: async (id) => {
        if (id === COURSE_A) throw networkFailure();
        return details[id] ?? null;
      },
    });
    await mountPage('/learn');
    await click(bannerRow(TITLE_A)!);
    await flush();
    // sf2 的课程位错误态：意图课程 === 路由课程，意图此刻是合法的，但错误页
    // 不挂会话。
    expect(currentPathname).toBe(`/learn/${COURSE_A}`);
    expect(errorCardText()).toContain(COURSE_LOAD_FAILED_TITLE);
    expect(quizStarts).toEqual([]);

    // 离开错误页 → 意图随之作废。
    await click(buttonWithText(BACK_TO_LIST)!);
    await flush();
    expect(currentPathname).toBe('/learn');

    await openCourse(TITLE_B);
    expect(currentPathname).toBe(`/learn/${COURSE_B}`);
    expect(quizStarts).toEqual([]);
    expect(quizModalOpen()).toBe(false);
    expect(pageMounts).toBe(1);
  });

  test('对照：横幅点击 → 课程详情到达 → 对该课程开测（到站路径不被对账误伤）', async () => {
    const slowA = deferred<CourseDetail>();
    stubPageApi({
      quizOverview: async () => [dueCourseA()],
      getCourse: (id) => (id === COURSE_A ? slowA.promise : Promise.resolve(details[id] ?? null)),
    });
    await mountPage('/learn');
    await click(bannerRow(TITLE_A)!);
    await flush(2);
    expect(currentPathname).toBe(`/learn/${COURSE_A}`);
    // 详情未到：先不挂会话。
    expect(quizStarts).toEqual([]);
    expect(quizModalOpen()).toBe(false);

    await act(async () => {
      slowA.resolve(details[COURSE_A]);
    });
    await flush();
    // 详情到达：对意图课程（也是路由课程）开测，会话容器挂载。
    expect(quizStarts).toEqual([COURSE_A]);
    expect(quizModalOpen()).toBe(true);
    expect(pageMounts).toBe(1);
  });
});
