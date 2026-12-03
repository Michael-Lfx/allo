/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 已会声明的提交防御（sf3 R-b）：声明只外发「当前候选门口集内」的勾选。
 * 勾选集是受控 props（工作区持有）——上游状态若残留了不属于本课地形的
 * 门口编号，确认声明时不得随载荷外发；只剩外来编号时无可声明项，确认钮
 * 禁用。经真实确认框（点「声明已会」→ 点「确认声明」）观察 onDeclare 载荷。
 * jsdom 宿主 + Arco 2.66 / React 19 的 react-19-adapter 引导
 * （LessonStudy.activity-delete.test 同仪式）：确认框是 Modal.confirm 的
 * copyRender 面，SSR 探针够不着。 */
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

import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import '@arco-design/web-react/lib/_util/react-19-adapter';
import type { BasisView, StructureView, TerrainView } from '../../types';
import { GateCoverage } from './GateCoverage';

// ── jsdom 宿主（LessonStudy.activity-delete.test 同仪式） ──────────────────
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

let root: Root | null = null;
const container = win.document.getElementById('root') as HTMLElement;

/** 等 Arco 自己销毁确认框（独立 React root，按 CSSTransition 节拍收尾）：
 * 收尾期间它还要用 window / document，必须在本文件的 jsdom 宿主拆除之前
 * 跑完——否则它的收尾回调会在宿主还原后撞上 `window is not defined`。
 * 确认框节点摘除后它的 React root 在下一拍才卸载，所以节点消失后还要再
 * 让出几拍。 */
const waitForConfirmModalsToClose = async () => {
  for (let round = 0; round < 60 && win.document.body.querySelector('.arco-modal'); round += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
  }
  expect(win.document.body.querySelector('.arco-modal')).toBeNull();
  for (let round = 0; round < 10; round += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
  }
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

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container.innerHTML = '';
  // 等 Arco 自行销毁上一例的确认框（独立 React root，按 CSSTransition 节拍
  // 收尾）再交出用例：不代清 body 的原仪式留下「关闭中的确认框」跨例存活，
  // 下一例按 body 现存数取基线时把它计进去、等待期间又被异步销毁——计数差
  // −1、断言假红（合并验证实发 1 次）。等它退场后，「确认框是否出现」仍按
  // 前后计数差断言（断言强度不变，基线归零而已）。
  await waitForConfirmModalsToClose();
});

// ── 夹具 ──────────────────────────────────────────────────────────────────

const terrain: TerrainView = {
  learner_basis_assumed: '',
  disclaimer: '',
  doors: [
    { id: 'G1', criterion: '能独立完成项目起步', kind: 'hard', covered_blocks: 1 },
    { id: 'G2', criterion: '能说清核心概念的边界', kind: 'self_check', covered_blocks: 0 },
  ],
};

const structure: StructureView = {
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
  spines: [],
  blocks: [
    {
      name: '项目起步',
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
  block_names: ['项目起步'],
  matrix: [],
  hubs: [],
};

/** 未声明过、机制开：过门自检卡处于可勾选 / 可声明态。 */
const basis: BasisView = {
  course_id: 'course-b',
  doors: [],
  blocks: [],
  concepts: [],
  unresolved_concept_ids: [],
  declarations: 0,
  enabled: true,
};

/** 挂载过门自检卡；onDeclare 的每次载荷记入 declared。 */
const mountGate = async (checked: string[]): Promise<string[][]> => {
  const declared: string[][] = [];
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: 'zh-CN',
    fallbackLng: 'zh-CN',
    resources: { 'zh-CN': { translation: { learning: learningZh } } },
    interpolation: { escapeValue: false },
  });
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <GateCoverage
          structure={structure}
          terrain={terrain}
          basis={basis}
          checked={checked}
          onCheckedChange={() => undefined}
          onDeclare={(doors) => {
            declared.push(doors);
          }}
        />
      </I18nextProvider>
    );
  });
  return declared;
};

const declareButton = (): HTMLButtonElement | null =>
  Array.from(container.querySelectorAll('button')).find((button) =>
    (button.textContent ?? '').includes('声明已会')
  ) ?? null;

/** 点「声明已会」→ 确认框出现 → 点「确认声明」。 */
const confirmDeclare = async () => {
  const trigger = declareButton();
  if (!trigger) throw new Error('declare button not found');
  await act(async () => {
    trigger.click();
    await new Promise((resolve) => setTimeout(resolve, 100));
  });
  const modal = win.document.body.querySelector('.arco-modal');
  if (!modal) throw new Error('confirm dialog not found');
  const ok = modal.querySelector('.arco-btn-primary') as HTMLButtonElement | null;
  if (!ok) throw new Error('confirm OK button not found');
  await act(async () => {
    ok.click();
    await new Promise((resolve) => setTimeout(resolve, 100));
  });
};

describe('GateCoverage 已会声明的提交防御（sf3 R-b）', () => {
  test('勾选集里的外来门口编号不外发：只提交本课候选门口里勾选的', async () => {
    // G9 不在本课地形里（上游残留的别课编号）；G1、G2 是本课门口，只勾了 G1。
    const declared = await mountGate(['G1', 'G9']);
    expect(declareButton()?.textContent).toContain('声明已会（1）');
    await confirmDeclare();
    expect(declared).toEqual([['G1']]);
  });

  test('只勾了外来门口编号：无可声明项，确认钮禁用', async () => {
    const declared = await mountGate(['G9']);
    const button = declareButton();
    expect(button).not.toBeNull();
    expect(button!.textContent).toContain('声明已会（0）');
    expect(button!.disabled).toBe(true);
    const modalsBefore = win.document.body.querySelectorAll('.arco-modal').length;
    await act(async () => {
      button!.click();
      await new Promise((resolve) => setTimeout(resolve, 100));
    });
    // 禁用钮点不动：没有新的确认框，也没有载荷外发。
    expect(win.document.body.querySelectorAll('.arco-modal').length).toBe(modalsBefore);
    expect(declared).toEqual([]);
  });

  // ac5-1（grill Q26）：夹具里 G2 零覆盖（structure 只有 block-01 标 G1）——
  // 零覆盖门是前提自检参考项：上游残留的勾选不计数、不随声明外发。
  test('勾选集里的零覆盖门口（参考项）不外发：只提交覆盖块的勾选', async () => {
    const declared = await mountGate(['G1', 'G2']);
    expect(declareButton()?.textContent).toContain('声明已会（1）');
    await confirmDeclare();
    expect(declared).toEqual([['G1']]);
  });

  test('只勾了零覆盖门口（参考项）：无可声明项，确认钮禁用', async () => {
    const declared = await mountGate(['G2']);
    const button = declareButton();
    expect(button).not.toBeNull();
    expect(button!.textContent).toContain('声明已会（0）');
    expect(button!.disabled).toBe(true);
    const modalsBefore = win.document.body.querySelectorAll('.arco-modal').length;
    await act(async () => {
      button!.click();
      await new Promise((resolve) => setTimeout(resolve, 100));
    });
    expect(win.document.body.querySelectorAll('.arco-modal').length).toBe(modalsBefore);
    expect(declared).toEqual([]);
  });
});
