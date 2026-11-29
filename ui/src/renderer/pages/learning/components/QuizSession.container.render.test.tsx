/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** QuizSession 容器级呈现测试（u5 修复 R1/R2/R3）。Arco Modal 走 Portal，
 * renderToStaticMarkup 渲染不出内容（零字节）——容器面须 jsdom 宿主
 * （QuizEntryCard.render.test 同仪式）；QuizCard/QuizReport 的 props 面与
 * 阈值钉值留在 QuizSession.render.test（SSR 探针）。覆盖：
 * - R1：loading 相（开测在途）Spin 旁呈现组卷等待文案（zh/en 双语）；
 * - R2：start 409（due 门竞态）→ 容器 onConflict/onClose 双通道各恰一次
 *   （index.tsx 据此 bump quizProgressToken + 卸载），人面 toast =
 *   quizNotDueHint（K 提取自 Conflict 报文）；
 * - R3：异常回合（completed/abandoned）不进作答流——error 相如实呈现
 *   quizRoundNotActive 专用文案 + 重试/关闭按钮（出口 = onClose）。
 * - sf1 R-a：loading 相（组卷在途）可关——关闭即弃权，迟到的 quizStart
 *   回包静默：不弹 toast、不触发 onConflict/onClose（容器面钉 409 路径；
 *   成功 / 网络失败的迟到回包与 StrictMode 双挂载在 useQuizSession.test）；
 *   判分在途仍不可关（请求面单飞）。
 * - sf1 R-d：有作答（已判分或当前题有草稿）关闭先确认；report 相（已
 *   交卷）与无作答直接关；有作答期间挂 beforeunload。
 * 开测/判分/结算数据源经 learningApi 逐用例打补丁并还原（HTTP 边界，
 * useCourseLearning.test 同纪律）；提示经 notificationStore 快照求差观察。
 * 确认框是 Arco 的独立 React root（Modal.confirm）：出场 / 离场按真钟表走。 */
import * as bunTest from 'bun:test';
const { afterEach, describe, expect, test } = bunTest;
// The pinned bun-types in this checkout predate the afterAll declaration
// (same stale-types gap as SpeechInputButton.dictationActivation.test.tsx).
const afterAll = (bunTest as unknown as { afterAll: (callback: () => void) => void }).afterAll;
// @ts-expect-error jsdom has no bundled declarations and @types/jsdom is absent.
import { JSDOM } from 'jsdom';
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { createInstance } from 'i18next';
import { I18nextProvider, initReactI18next } from 'react-i18next';

import commonEn from '@/renderer/services/i18n/locales/en-US/common.json';
import commonZh from '@/renderer/services/i18n/locales/zh-CN/common.json';
import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import { AppMessage, notificationStore } from '@/renderer/components/notifications';
import { BackendHttpError } from '@/common/adapter/httpBridge';
// Arco 2.66 + React 19：`ReactDOM.render` 已移除，确认框（Modal.confirm 的
// 独立 React root）需要 main.tsx 同款 react-19-adapter 引导
// （index.course-switch.test 同款先例）。
import '@arco-design/web-react/lib/_util/react-19-adapter';
import { learningApi } from '../api';
import type { QuizGradeFeedback, QuizRoundView } from '../types';

// ── jsdom 宿主：容器开测/状态机经 effects 驱动，SSR 探针不可用 ─────────────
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
const raf = (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 16) as unknown as number;
globals.requestAnimationFrame = raf;
globals.cancelAnimationFrame = (id: number) => clearTimeout(id);

let root: Root | null = null;
const container = win.document.getElementById('root') as HTMLElement;

afterAll(async () => {
  // 确认框的收尾还要用 window / document：先等它离场，再拆宿主。
  await waitForConfirmToLeave();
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

const initTestI18n = async (locale: 'zh-CN' | 'en-US') => {
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: locale,
    fallbackLng: 'zh-CN',
    resources: {
      // common.* 走通用词典（确认框取消钮用 common.cancel，跨页既有写法）。
      'zh-CN': { translation: { learning: learningZh, common: commonZh } },
      'en-US': { translation: { learning: learningEn, common: commonEn } },
    },
    interpolation: { escapeValue: false },
  });
  return instance;
};

/** 确认框（Modal.confirm）是 Arco 自己的独立 React root，按 CSSTransition
 * 节拍自行销毁：等它离场后才能清 body / 拆宿主，否则它的收尾回调会撞上
 * 已被移走的节点或已还原的 window（index.course-switch.test 同款处置）。
 * 只等不断言——离场与否由各用例自己断言。 */
const waitForConfirmToLeave = async () => {
  for (let round = 0; round < 60 && confirmDialog() !== null; round += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
  }
};

/** 在场的确认框（Modal.confirm 走简洁模式，带 arco-modal-simple 类——与测验
 * 弹窗本体结构性区分，不依赖语言）；没有则 null。 */
const confirmDialog = (): Element | null =>
  win.document.body.querySelector('.arco-modal.arco-modal-simple');

/** 测验弹窗本体（非简洁模式的那个 Modal，语言无关）；没有则 null。 */
const sessionDialog = (): Element | null =>
  win.document.body.querySelector('.arco-modal:not(.arco-modal-simple)');

/** 用例间复位：Modal 内容 Portal 到 document.body，须整树卸载防串场 */
const reset = async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  await waitForConfirmToLeave();
  container.innerHTML = '';
  win.document.body.innerHTML = '';
};

/** HTTP 边界替身：逐用例传入，afterEach 统一还原。 */
type QuizApiPatch = Partial<
  Pick<typeof learningApi, 'quizStart' | 'quizGrade' | 'quizComplete'>
>;

// ── 人面固定句（独立事实源，词典措辞直书） ─────────────────────────────────

/** 关闭确认框标题（learning.quizAbandonConfirmTitle，sf1 R-d）。 */
const ABANDON_CONFIRM_TITLE = '要放弃本次作答吗？';

// ── 夹具 ──────────────────────────────────────────────────────────────────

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

const notDue = () =>
  new BackendHttpError({
    method: 'POST',
    path: '/api/learning/courses/course-1/quiz/start',
    status: 409,
    body: { error: 'quiz not due: 4/6 settlements since last quiz' },
  });

const activeRound = (): QuizRoundView => ({
  round_id: 'round-1',
  course_id: 'course-1',
  status: 'active',
  settled_count: 6,
  trigger_count: 6,
  budget: 15,
  questions: [
    {
      activity_id: 'act-1',
      kind: 'fill_in_blank',
      prompt: '无理数是什么？',
      options: [],
      matches: [],
      node_id: 'node-1',
      node_name: '实数系',
      difficulty: 2,
    },
  ],
});

/** 挂载会话容器：patch = 本用例的 HTTP 边界替身，spies = index.tsx 接线的
 * 替身（onConflict bump 令牌 / onClose 卸载）。 */
const mountSession = async (
  locale: 'zh-CN' | 'en-US',
  patch: QuizApiPatch,
  spies: { onConflict?: () => void; onClose?: () => void } = {}
) => {
  await reset();
  Object.assign(learningApi, patch);
  const instance = await initTestI18n(locale);
  if (!root) root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <QuizSession
          courseId='course-1'
          onConflict={spies.onConflict ?? (() => undefined)}
          onFinished={() => undefined}
          onClose={spies.onClose ?? (() => undefined)}
        />
      </I18nextProvider>
    );
  });
  await flushMicrotasks();
};

/** flush 开测 promise 链（挂载 effect → start → api → emit → setState） */
const flushMicrotasks = async () => {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
};

const click = async (element: Element) => {
  await act(async () => {
    element.dispatchEvent(new win.MouseEvent('click', { bubbles: true }));
    await Promise.resolve();
  });
};

const flush = async (rounds = 4) => {
  for (let index = 0; index < rounds; index += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
};

/** 测验弹窗本体的关闭钮（叉号；ESC 与它同走 Modal onCancel）。 */
const closeButton = (): Element | null =>
  sessionDialog()?.querySelector('.arco-modal-close-icon') ?? null;

/** 测验弹窗本体内按可见文字找按钮（不认确认框的钮）。 */
const sessionButton = (text: string): HTMLButtonElement | null =>
  Array.from(sessionDialog()?.querySelectorAll<HTMLButtonElement>('button') ?? []).find(
    (button) => (button.textContent ?? '').includes(text)
  ) ?? null;

/** 确认框里的钮：'ok' | 'cancel'（Arco 确认框 footer 的主钮 / 次钮）。 */
const confirmButton = (which: 'ok' | 'cancel'): HTMLButtonElement | null => {
  const footer = confirmDialog()?.querySelector('.arco-modal-footer');
  if (!footer) return null;
  const buttons = Array.from(footer.querySelectorAll<HTMLButtonElement>('button'));
  return (
    (which === 'ok'
      ? buttons.find((button) => button.classList.contains('arco-btn-primary'))
      : buttons.find((button) => !button.classList.contains('arco-btn-primary'))) ?? null
  );
};

/** 当前题（fill_in_blank）输入域里打进草稿。jsdom 30 + React 19 does not
 * route a native input event through the same onChange path as WebView2
 * （VideoHomeComposer.inputFlow.test 同款先例）：原生 setter 写值后直接调该
 * input 的 onChange prop——走的是 ActivityInput 对外的公共 props 面，
 * 不碰组件内部状态。 */
const typeDraft = async (text: string) => {
  const input = sessionDialog()?.querySelector<HTMLInputElement>('input.arco-input') ?? null;
  expect(input).not.toBeNull();
  const propsKey = Object.keys(input!).find((key) => key.startsWith('__reactProps'));
  expect(propsKey).toBeDefined();
  const props = (input as unknown as Record<string, { onChange?: (event: unknown) => void }>)[
    propsKey!
  ];
  const setter = Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype, 'value')?.set;
  await act(async () => {
    setter?.call(input, text);
    props?.onChange?.({ target: input, currentTarget: input });
    await Promise.resolve();
  });
};

/** 动作期间新弹出的提示（按 key 与动作前快照求差） */
const shownDuring = async (action: () => Promise<void>) => {
  const before = new Set(notificationStore.getSnapshot().map((record) => record.key));
  await action();
  return notificationStore
    .getSnapshot()
    .filter((record) => !before.has(record.key))
    .map((record) => ({ level: record.level, content: record.content }));
};

// 组件引用在 jsdom 宿主就绪后取（import 提升不影响：模块图无 DOM 顶层依赖）。
import { QuizSession } from './QuizSession';

const realApi: QuizApiPatch = {
  quizStart: learningApi.quizStart,
  quizGrade: learningApi.quizGrade,
  quizComplete: learningApi.quizComplete,
};

afterEach(async () => {
  await reset();
  Object.assign(learningApi, realApi);
  AppMessage.clear();
});

describe('QuizSession 容器（u5 R1/R2/R3）', () => {
  test('R1：loading 相（开测在途）Spin 旁呈现组卷等待文案，注明「正在组卷」', async () => {
    await mountSession('zh-CN', {
      quizStart: () => new Promise<QuizRoundView>(() => undefined),
    });
    const markup = win.document.body.innerHTML;
    expect(markup).toContain('arco-spin');
    expect(markup).toContain('正在组卷，请稍候…');
  });

  test('R1：en-US loading 相同走词典（零中文回落）', async () => {
    await mountSession('en-US', {
      quizStart: () => new Promise<QuizRoundView>(() => undefined),
    });
    const markup = win.document.body.innerHTML;
    expect(markup).toContain('Preparing your quiz, please wait…');
    expect(markup).not.toContain('正在组卷');
  });

  test('R2：start 409 → onConflict/onClose 各恰一次（进度刷新 + 关闭通道），toast = quizNotDueHint', async () => {
    let conflicts = 0;
    let closes = 0;
    await shownDuring(async () => {
      await mountSession(
        'zh-CN',
        {
          quizStart: async () => {
            throw notDue();
          },
        },
        { onConflict: () => (conflicts += 1), onClose: () => (closes += 1) }
      );
    });
    // 容器接线替身（index.tsx：onConflict bump 令牌 / onClose 卸载）
    expect(conflicts).toBe(1);
    expect(closes).toBe(1);
    // 人面：K 提取自 Conflict 报文填 {{trigger}} 槽，原始报文不上屏
    const toasts = notificationStore.getSnapshot();
    const contents = toasts.map((record) => String(record.content));
    expect(contents).toContain('尚未到期，满 6 次学新结算后开放检测');
    expect(contents.some((content) => content.includes('quiz not due'))).toBe(false);
  });

  test('R3：异常回合（abandoned）不进作答流——error 相如实呈现专用文案 + 重试/关闭', async () => {
    await mountSession('zh-CN', {
      quizStart: async () => ({
        round_id: 'round-1',
        course_id: 'course-1',
        status: 'abandoned',
        settled_count: 6,
        trigger_count: 6,
        budget: 15,
        questions: [],
      }),
    });
    const markup = win.document.body.innerHTML;
    // 如实呈现：专用文案（引导回课程页）在 error 相，作答流不可达
    expect(markup).toContain('该轮检测已结束或已被新一轮取代');
    expect(markup).not.toContain('提交答案');
    // 出口：重试 + 关闭（onClose 语义回课程页）
    expect(markup).toContain('重试');
    expect(markup).toContain('关闭');
  });
});

describe('QuizSession 容器出口（sf1 R-a：组卷可关、判分在途不可关）', () => {
  test('loading 相（组卷在途）点关闭钮：窗口关闭（onClose 恰一次），不等组卷回包', async () => {
    let closes = 0;
    await mountSession(
      'zh-CN',
      { quizStart: () => new Promise<QuizRoundView>(() => undefined) },
      { onClose: () => (closes += 1) }
    );
    // 缺陷形态：组卷 = 最多 15 节点串行的变式 LLM 调用，期间 busy 恒真——
    // 关闭钮 / ESC / 遮罩全无效，用户被困在「正在组卷」里。
    expect(win.document.body.innerHTML).toContain('正在组卷，请稍候…');
    const close = closeButton();
    expect(close).not.toBeNull();
    await click(close!);
    expect(closes).toBe(1);
  });

  test('判分在途点关闭钮：不关窗（R-a 只放开组卷在途，判分请求面仍单飞）', async () => {
    let closes = 0;
    const grade = deferred<QuizGradeFeedback>();
    await mountSession(
      'zh-CN',
      { quizStart: async () => activeRound(), quizGrade: () => grade.promise },
      { onClose: () => (closes += 1) }
    );
    await typeDraft('不能写成两整数之比的数');
    await click(sessionButton('提交答案')!);
    await flushMicrotasks();
    // 判分在途：提交钮进入加载态（busy）
    expect(sessionButton('提交答案')?.classList.contains('arco-btn-loading')).toBe(true);
    await click(closeButton()!);
    expect(closes).toBe(0);
    expect(sessionDialog()).not.toBeNull();
    // 放行判分，让会话回到稳定态（反馈落位）
    await act(async () => {
      grade.resolve({
        activity_id: 'act-1',
        correct: true,
        answer: '无理数',
        explanation: '',
        evidence: null,
      });
    });
    await flush();
  });

  test('关闭后迟到的 quizStart 回包（409）：不弹「未到期」toast、不触发 onConflict / onClose', async () => {
    let conflicts = 0;
    let closes = 0;
    const start = deferred<QuizRoundView>();
    await mountSession(
      'zh-CN',
      { quizStart: () => start.promise },
      { onConflict: () => (conflicts += 1), onClose: () => (closes += 1) }
    );
    // 组卷在途关闭（弃权）——此后那次 quizStart 仍会在路上 resolve。
    await click(closeButton()!);
    expect(closes).toBe(1);
    const toasts = await shownDuring(async () => {
      await act(async () => {
        start.reject(notDue());
      });
      await flush();
    });
    // 缺陷形态：关窗后弹「尚未到期」toast + bump 令牌 + 再次请求关闭。
    expect(toasts).toEqual([]);
    expect(conflicts).toBe(0);
    expect(closes).toBe(1);
  });
});

describe('QuizSession 容器关闭确认（sf1 R-d：有作答先确认）', () => {
  const gradedFeedback: QuizGradeFeedback = {
    activity_id: 'act-1',
    correct: true,
    answer: '无理数',
    explanation: '',
    evidence: null,
  };

  /** 开测进作答相：单题 fill_in_blank，判分即回。 */
  const mountAnswering = async (
    patch: QuizApiPatch = {},
    spies: { onClose?: () => void } = {}
  ) => {
    await mountSession(
      'zh-CN',
      { quizStart: async () => activeRound(), quizGrade: async () => gradedFeedback, ...patch },
      spies
    );
    expect(sessionButton('提交答案')).not.toBeNull();
  };

  /** 作答并判分（graded 相）：草稿 → 提交 → 反馈落位。 */
  const answerAndGrade = async () => {
    await typeDraft('不能写成两整数之比的数');
    await click(sessionButton('提交答案')!);
    await flush();
    expect(sessionButton('下一题')).not.toBeNull();
  };

  /** 等确认框出场（Modal.confirm 是独立 React root，按真钟表走一拍）。 */
  const waitForConfirm = async () => {
    for (let round = 0; round < 20 && confirmDialog() === null; round += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 50));
      });
    }
    expect(confirmDialog()).not.toBeNull();
  };

  test('已判分（graded 相）点关闭：先弹确认，确认后才关窗；取消则留在会话', async () => {
    let closes = 0;
    await mountAnswering({}, { onClose: () => (closes += 1) });
    await answerAndGrade();
    // 缺陷形态：作答只在客户端内存，ESC / 叉号即关，没有确认。
    await click(closeButton()!);
    await waitForConfirm();
    expect(confirmDialog()?.textContent).toContain(ABANDON_CONFIRM_TITLE);
    expect(closes).toBe(0);
    // 取消：留在会话，作答与反馈都在
    await click(confirmButton('cancel')!);
    await waitForConfirmToLeave();
    expect(confirmDialog()).toBeNull();
    expect(closes).toBe(0);
    expect(sessionButton('下一题')).not.toBeNull();
    // 再关一次并确认：关窗恰一次
    await click(closeButton()!);
    await waitForConfirm();
    await click(confirmButton('ok')!);
    await waitForConfirmToLeave();
    expect(closes).toBe(1);
  });

  test('report 相（已交卷）点关闭：不弹确认，直接关窗', async () => {
    let closes = 0;
    await mountAnswering(
      {
        quizComplete: async () => ({
          round_id: 'round-1',
          course_id: 'course-1',
          earned_xp: 6,
          covered: [],
        }),
      },
      { onClose: () => (closes += 1) }
    );
    await answerAndGrade();
    await click(sessionButton('下一题')!);
    await flush();
    await click(sessionButton('交卷结算')!);
    await flush();
    expect(sessionButton('完成')).not.toBeNull();
    // 已交卷：作答已结算，关闭零损失——不得弹「放弃」。
    await click(closeButton()!);
    expect(closes).toBe(1);
    // 确认框是独立 React root、异步出场：走一拍再确认它没出现。
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 150));
    });
    expect(confirmDialog()).toBeNull();
    expect(closes).toBe(1);
  });

  test('第一题填了草稿还没判分（收集器为空）点关闭：同样先确认，不静默丢草稿', async () => {
    let closes = 0;
    await mountAnswering({}, { onClose: () => (closes += 1) });
    await typeDraft('还没提交的草稿');
    await click(closeButton()!);
    await waitForConfirm();
    expect(confirmDialog()?.textContent).toContain(ABANDON_CONFIRM_TITLE);
    expect(closes).toBe(0);
    await click(confirmButton('ok')!);
    await waitForConfirmToLeave();
    expect(closes).toBe(1);
  });

  test('空白作答相（没填也没答）点关闭：直接关窗，不弹确认', async () => {
    let closes = 0;
    await mountAnswering({}, { onClose: () => (closes += 1) });
    // 纯空白草稿不算作答（与提交门同口径）
    await typeDraft('   ');
    await click(closeButton()!);
    expect(closes).toBe(1);
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 150));
    });
    expect(confirmDialog()).toBeNull();
  });

  test('en-US：确认框同走词典（零中文回落），取消钮用 common.cancel', async () => {
    let closes = 0;
    await mountSession(
      'en-US',
      { quizStart: async () => activeRound(), quizGrade: async () => gradedFeedback },
      { onClose: () => (closes += 1) }
    );
    await typeDraft('an unsaved draft');
    await click(closeButton()!);
    await waitForConfirm();
    const text = confirmDialog()?.textContent ?? '';
    expect(text).toContain('Leave this quiz?');
    expect(text).toContain(
      "This round hasn't been submitted. If you close now, your answers won't be kept."
    );
    expect(text).toContain('Discard and close');
    expect(text).toContain(commonEn.cancel);
    expect(text).not.toMatch(/[\u4e00-\u9fff]/);
    expect(closes).toBe(0);
    // 收尾：取消确认框，会话不动。
    await click(confirmButton('cancel')!);
    await waitForConfirmToLeave();
    expect(closes).toBe(0);
  });

  test('离场护栏：有未交卷作答时拦 beforeunload；无作答与交卷后（report 相）不拦', async () => {
    const unload = async (): Promise<boolean> => {
      const event = new win.Event('beforeunload', { cancelable: true });
      win.dispatchEvent(event);
      return event.defaultPrevented;
    };
    await mountAnswering({
      quizComplete: async () => ({
        round_id: 'round-1',
        course_id: 'course-1',
        earned_xp: 6,
        covered: [],
      }),
    });
    // 空白作答相：没有可丢的东西，不拦。
    expect(await unload()).toBe(false);
    // 填了草稿：拦。
    await typeDraft('还没提交的草稿');
    expect(await unload()).toBe(true);
    // 判分后推进到待交卷：仍未交卷，拦。
    await click(sessionButton('提交答案')!);
    await flush();
    await click(sessionButton('下一题')!);
    await flush();
    expect(sessionButton('交卷结算')).not.toBeNull();
    expect(await unload()).toBe(true);
    // 交卷结算进 report 相：作答已结算，不拦。
    await click(sessionButton('交卷结算')!);
    await flush();
    expect(sessionButton('完成')).not.toBeNull();
    expect(await unload()).toBe(false);
  });
});
