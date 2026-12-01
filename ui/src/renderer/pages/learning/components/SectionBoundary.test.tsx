/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 段级错误边界（sf6 R-b）行为契约：
 * - 一段崩溃只降级该段，兄弟段照常（不整页陪葬，G28/G31）；
 * - 重试 = 重挂子树（allo 无 query 缓存，重挂即恢复——上游 #241 aa01363 同形）；
 * - 内容代际变化（resetKey）自动清错，不带着旧错误降级新内容；
 * - 动态 import 失败**不本地吞**：lazy 分片的拒绝 promise 被 React 缓存，
 *   本地重试必然再失败（重试—再失败死循环）——原样上抛给路由级边界，
 *   由它的整页重载通道处置（routeErrorRecovery.ts 判定复用）；
 * - 降级 UI 走词典整句（o1：原始报文不进人面）。
 * 另附接线契约（源码断言，routeErrorRecovery.test 同法）：quiz 表现层
 * （QuizCard / QuizReport）与学习图工作区各包一层；复习弹窗**不包**
 * （R9：ReviewCard 持有作答草稿，边界吞错会丢已答内容）。
 * jsdom 宿主：错误边界只在 commit 阶段工作，SSR 探针不可用。 */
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
import { readFileSync } from 'node:fs';

import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import commonZh from '@/renderer/services/i18n/locales/zh-CN/common.json';
import commonEn from '@/renderer/services/i18n/locales/en-US/common.json';
import { SectionBoundary } from './SectionBoundary';

// ── jsdom 宿主（GateCoverage.declare.test 同仪式，精简版） ──────────────────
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

let root: Root | null = null;
const container = win.document.getElementById('root') as HTMLElement;
// 边界捕获崩溃后会 console.error（o1：原文只进 console）——套件期静音。
const realConsoleError = console.error;
const realConsoleDebug = console.debug;
console.error = () => undefined;
console.debug = () => undefined;

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
});

afterAll(async () => {
  console.error = realConsoleError;
  console.debug = realConsoleDebug;
  for (const [key, value] of Object.entries(previousGlobals)) {
    if (value === undefined) delete globals[key];
    else globals[key] = value;
  }
});

const initTestI18n = async (lng: 'zh-CN' | 'en-US' = 'zh-CN') => {
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng,
    fallbackLng: lng,
    resources: {
      'zh-CN': { translation: { learning: learningZh, common: commonZh } },
      'en-US': { translation: { learning: learningEn, common: commonEn } },
    },
    interpolation: { escapeValue: false },
  });
  return instance;
};

const flush = async (rounds = 4) => {
  for (let index = 0; index < rounds; index += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
};

const mountFresh = async (element: React.ReactNode, lng: 'zh-CN' | 'en-US' = 'zh-CN') => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
  const instance = await initTestI18n(lng);
  root = createRoot(container);
  await act(async () => {
    root!.render(<I18nextProvider i18n={instance}>{element}</I18nextProvider>);
  });
  await flush();
};

/** 同一根重渲染（不卸载）：驱动已挂载边界的 props 更新（resetKey 换代）。 */
const rerender = async (element: React.ReactNode) => {
  const instance = await initTestI18n();
  await act(async () => {
    root!.render(<I18nextProvider i18n={instance}>{element}</I18nextProvider>);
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

const buttonWithText = (text: string): HTMLButtonElement | null =>
  Array.from(container.querySelectorAll('button')).find(
    (button) => (button.textContent ?? '').includes(text)
  ) ?? null;

// ── 夹具：可控崩溃的子组件与哨兵兄弟段 ─────────────────────────────────────

const RAW_MESSAGE = 'ECONNRESET raw stack: [gd.terrain.keys] 未知顶层键「type」';
/** 渲染期异常注入：throwWhen 为真即在 render 里抛（错误边界拦的就是渲染期
 * 异常，这正是要测的形态）。 */
let throwWhen = false;
const Boom: React.FC = () => {
  if (throwWhen) throw new Error(RAW_MESSAGE);
  return <span data-testid='boom-ok'>段落内容正常</span>;
};

/** 动态 import 失败形态（routeErrorRecovery.isDynamicImportFailure 的判定
 * 串，取浏览器真实报文）。 */
const DYNAMIC_IMPORT_MESSAGE = 'Failed to fetch dynamically imported module';
let throwDynamicImport = false;
const LazyBoom: React.FC = () => {
  if (throwDynamicImport) throw new TypeError(DYNAMIC_IMPORT_MESSAGE);
  return <span>lazy 分片正常</span>;
};

/** 路由级边界的替身：SectionBoundary 上抛的错在这里被接住（生产上是
 * RouteErrorBoundary 的整页重载通道）。 */
class OuterBoundary extends React.Component<{ children: React.ReactNode }, { error: Error | null }> {
  state: { error: Error | null } = { error: null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  render() {
    if (this.state.error !== null) {
      return <span data-testid='outer-fallback'>路由级边界接住了</span>;
    }
    return this.props.children;
  }
}

describe('SectionBoundary 段级降级（sf6 R-b）', () => {
  test('注入渲染期异常只降级一段：兄弟段照常、原始报文不上屏、词典句在场', async () => {
    throwWhen = true;
    await mountFresh(
      <div>
        <SectionBoundary>
          <Boom />
        </SectionBoundary>
        <span data-testid='section-b'>兄弟段健在</span>
      </div>
    );

    // 崩溃段降级（词典句 + 重试钮），兄弟段照常。
    expect(container.textContent).toContain('这一块暂时显示不了');
    expect(container.querySelector('[data-testid="section-b"]')?.textContent).toContain(
      '兄弟段健在'
    );
    // o1：原始报文不进人面。
    expect(container.textContent).not.toContain('ECONNRESET');
    expect(container.textContent).not.toContain('gd.terrain');
  });

  test('重试 = 重挂子树：子组件恢复后内容重上屏', async () => {
    throwWhen = true;
    await mountFresh(
      <SectionBoundary>
        <Boom />
      </SectionBoundary>
    );
    expect(container.querySelector('[data-testid="boom-ok"]')).toBeNull();

    throwWhen = false;
    await click(buttonWithText('重试')!);

    expect(container.querySelector('[data-testid="boom-ok"]')).not.toBeNull();
    expect(container.textContent).toContain('段落内容正常');
  });

  test('内容代际变化（resetKey）自动清错：换题不带着旧错误降级', async () => {
    throwWhen = true;
    await mountFresh(
      <SectionBoundary resetKey='question-1'>
        <Boom />
      </SectionBoundary>
    );
    expect(container.querySelector('[data-testid="boom-ok"]')).toBeNull();

    // 换代 + 子组件恢复：边界自动重挂新内容，无需用户点重试。
    throwWhen = false;
    await rerender(
      <SectionBoundary resetKey='question-2'>
        <Boom />
      </SectionBoundary>
    );
    expect(container.querySelector('[data-testid="boom-ok"]')).not.toBeNull();
    expect(container.textContent).not.toContain('这一块暂时显示不了');
  });

  test('持久性崩溃时重试不造成死循环：再崩再降级，等下一次用户动作', async () => {
    throwWhen = true;
    await mountFresh(
      <SectionBoundary>
        <Boom />
      </SectionBoundary>
    );
    await click(buttonWithText('重试')!);

    // 仍然崩：降级面回到台上（重试是用户触发的单次动作，不自动循环）。
    expect(container.textContent).toContain('这一块暂时显示不了');
    expect(container.querySelector('[data-testid="boom-ok"]')).toBeNull();
  });

  test('动态 import 失败不由本边界吞：原样再抛给路由级边界（外层接住）', async () => {
    throwDynamicImport = true;
    await mountFresh(
      <OuterBoundary>
        <SectionBoundary>
          <LazyBoom />
        </SectionBoundary>
      </OuterBoundary>
    );

    // 外层（路由级）接住：由它的整页重载通道处置。
    expect(container.querySelector('[data-testid="outer-fallback"]')).not.toBeNull();
    // 段级降级面与重试钮都不出现——本地重试对 lazy 拒绝必然再失败。
    expect(container.textContent).not.toContain('这一块暂时显示不了');
    expect(buttonWithText('重试')).toBeNull();
  });

  test('普通渲染错误不由外层兜：段级降级先于路由级边界', async () => {
    throwWhen = true;
    await mountFresh(
      <OuterBoundary>
        <SectionBoundary>
          <Boom />
        </SectionBoundary>
      </OuterBoundary>
    );

    // 段级边界先接住（词典降级面），外层不动——"一段失败不整页陪葬"。
    expect(container.textContent).toContain('这一块暂时显示不了');
    expect(container.querySelector('[data-testid="outer-fallback"]')).toBeNull();
  });

  test('降级 UI 双语对称（en-US 同一句式）', async () => {
    throwWhen = true;
    await mountFresh(
      <SectionBoundary>
        <Boom />
      </SectionBoundary>,
      'en-US'
    );
    expect(container.textContent).toContain('This section failed to render');
    expect(buttonWithText('Retry')).not.toBeNull();
    expect(container.textContent).not.toContain('ECONNRESET');
  });
});

// ── 接线契约（源码断言；routeErrorRecovery.test 同法） ──────────────────────
const readSource = (path: string): string =>
  readFileSync(new URL(path, import.meta.url), 'utf8');

/** 断言 `open`（JSX 开标签）先于 `inner`（被包组件的 JSX 用点）、`close`
 * （闭标签）后于 `inner`——即 inner 确实落在该对边界标签之内。 */
const expectWrapped = (source: string, open: string, inner: string, close: string) => {
  const openAt = source.indexOf(open);
  const innerAt = source.indexOf(inner, openAt);
  const closeAt = source.indexOf(close, innerAt);
  expect(openAt).toBeGreaterThan(-1);
  expect(innerAt).toBeGreaterThan(openAt);
  expect(closeAt).toBeGreaterThan(innerAt);
};

describe('SectionBoundary 接线契约（R9 划界）', () => {
  test('quiz 表现层被包裹：QuizCard 与 QuizReport 各在 SectionBoundary 内', () => {
    const source = readSource('./QuizSession.tsx');
    expectWrapped(source, '<SectionBoundary', '<QuizCard', '</SectionBoundary>');
    expectWrapped(source, '<SectionBoundary', '<QuizReport', '</SectionBoundary>');
  });

  test('复习弹窗不包边界（ReviewCard 持有作答草稿，吞错会丢已答内容）', () => {
    const source = readSource('./ReviewSession.tsx');
    expect(source).not.toContain('SectionBoundary');
  });

  test('学习图工作区被包裹：index.tsx 的 lazy 工作区在 SectionBoundary 内', () => {
    const source = readSource('../index.tsx');
    expect(source).toContain('<SectionBoundary');
    expectWrapped(source, '<SectionBoundary', '<LearningGraphWorkspace', '</SectionBoundary>');
  });
});
