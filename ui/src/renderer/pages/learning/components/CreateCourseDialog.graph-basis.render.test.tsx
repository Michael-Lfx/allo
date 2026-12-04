/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 学习图建课弹窗的基础声明输入口（ac10 Q35=a + Q36）：
 * - 默认收起：目标框下只见一行安静的文字链按钮，无输入框；
 * - 点击展开：露出单行 Input（maxLength=500，带无障碍 label），按钮 aria-expanded=true；
 * - 输入后提交：构造的请求带 trim 后的 learner_basis；
 * - 未触碰直接提交：请求不含 learner_basis（零基础路径不变）；
 * - 双语（zh-CN / en-US）文案对称。 */
import * as bunTest from 'bun:test';
const { afterEach, describe, expect, mock, test } = bunTest;
const afterAll = (bunTest as unknown as { afterAll: (callback: () => void) => void }).afterAll;

mock.module('./LearningModelSelector', () => ({
  default: () => null,
}));
// @ts-expect-error jsdom has no bundled declarations and @types/jsdom is absent.
import { JSDOM } from 'jsdom';
import React, { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { createInstance } from 'i18next';
import { I18nextProvider, initReactI18next } from 'react-i18next';

import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import '@arco-design/web-react/lib/_util/react-19-adapter';
import { buildPlanRequest } from '../coursePlan';
import type { GenerateCourseRequest } from '../types';
import { CreateCourseDialog } from './CreateCourseDialog';

// ── jsdom 宿主 ──────────────────────────────────────────────────────────────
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
  'HTMLTextAreaElement',
  'Element',
  'Node',
  'Event',
  'MouseEvent',
  'InputEvent',
  'localStorage',
  'sessionStorage',
  'getComputedStyle',
  'MutationObserver',
  'ResizeObserver',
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
        : key === 'ResizeObserver'
          ? class ResizeObserver {
              observe() {}
              unobserve() {}
              disconnect() {}
            }
          : (win as unknown as Record<string, unknown>)[key];
}
const raf = (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 16) as unknown as number;
globals.requestAnimationFrame = raf;
globals.cancelAnimationFrame = (id: number) => clearTimeout(id);

let root: Root | null = null;
const container = win.document.getElementById('root') as HTMLElement;

const initTestI18n = async (locale: 'zh-CN' | 'en-US') => {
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

const noop = () => undefined;

function DialogHarness({
  initialDescription = '想系统学会可压缩流动',
  onSubmitted,
}: {
  initialDescription?: string;
  onSubmitted: (req: GenerateCourseRequest) => void;
}) {
  const [description, setDescription] = useState(initialDescription);
  const [graphBasis, setGraphBasis] = useState('');

  const handleConfirmGraphCreation = () => {
    const built = buildPlanRequest(
      {
        tab: 'graph',
        goal: '',
        description,
        knowledgeBaseIds: [],
        domain: '',
        providerId: 'provider-a',
        model: 'model-a',
        graphBasis,
      },
      5
    );
    if (built.kind === 'ready') {
      onSubmitted(built.request);
    }
  };

  return (
    <CreateCourseDialog
      visible
      busy={false}
      knowledgeLoading={false}
      knowledgeBases={[]}
      selectedKnowledgeBaseIds={[]}
      generationDomain=''
      modelChoice={{ provider_id: 'provider-a' as never, model: 'model-a' }}
      creationTab='graph'
      creationDescription={description}
      creationGoal=''
      graphBasis={graphBasis}
      generation={null}
      creationPhase='form'
      onClose={noop}
      onOk={noop}
      onSelectedBaseChange={noop}
      onDomainChange={noop}
      onModelChange={noop}
      onTabChange={noop}
      onDescriptionChange={setDescription}
      onGraphBasisChange={setGraphBasis}
      onConfirmGraphCreation={handleConfirmGraphCreation}
      onGoalChange={noop}
      onRetry={noop}
      onCancel={noop}
      onStartLearning={noop}
    />
  );
}

const mountDialog = async (
  locale: 'zh-CN' | 'en-US',
  onSubmitted: (req: GenerateCourseRequest) => void = noop
) => {
  const instance = await initTestI18n(locale);
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <DialogHarness onSubmitted={onSubmitted} />
      </I18nextProvider>
    );
  });
};

/** 可见性开关宿主（CR-04 回归钉 b）：弹窗 visible 可翻转而组件实例不卸载
 * ——关闭/重开走同一挂载（真实 App 的常驻挂载形状），useEffect 复位臂才
 * 有观察窗口。开关经闭包句柄驱动（不用 DOM 按钮：挂载容器在 afterEach 重置
 * body 后脱离文档，Modal 内容靠 Arco portal 直挂 body 才可见——控制件不能
 * 走同一条查询路径）。 */
let visibilityControls: { close: () => void; reopen: () => void } | null = null;

function DialogVisibilityHarness() {
  const [visible, setVisible] = useState(true);
  const [graphBasis, setGraphBasis] = useState('');
  visibilityControls = {
    close: () => setVisible(false),
    reopen: () => setVisible(true),
  };
  return (
    <CreateCourseDialog
      visible={visible}
      busy={false}
      knowledgeLoading={false}
      knowledgeBases={[]}
      selectedKnowledgeBaseIds={[]}
      generationDomain=''
      modelChoice={{ provider_id: 'provider-a' as never, model: 'model-a' }}
      creationTab='graph'
      creationDescription='想系统学会可压缩流动'
      creationGoal=''
      graphBasis={graphBasis}
      generation={null}
      creationPhase='form'
      onClose={() => setVisible(false)}
      onOk={noop}
      onSelectedBaseChange={noop}
      onDomainChange={noop}
      onModelChange={noop}
      onTabChange={noop}
      onDescriptionChange={noop}
      onGraphBasisChange={setGraphBasis}
      onConfirmGraphCreation={noop}
      onGoalChange={noop}
      onRetry={noop}
      onCancel={noop}
      onStartLearning={noop}
    />
  );
}

const mountVisibilityDialog = async (locale: 'zh-CN' | 'en-US') => {
  const instance = await initTestI18n(locale);
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <I18nextProvider i18n={instance}>
        <DialogVisibilityHarness />
      </I18nextProvider>
    );
  });
};

const setNativeInputValue = (input: HTMLInputElement, value: string) => {
  const propsKey = Object.keys(input).find((key) => key.startsWith('__reactProps'));
  expect(propsKey).toBeDefined();
  const props = (input as unknown as Record<string, { onChange?: (event: unknown) => void }>)[
    propsKey!
  ];
  const setter = Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype, 'value')?.set;
  setter?.call(input, value);
  props?.onChange?.({ target: input, currentTarget: input });
};

// 轮询等待（Arco Modal 关闭/重开的 portal 重挂载走 rAF/定时器动画，act 单次
// 冲刷不保证内容回场——全文件串跑时尤为明显）。谓词满足即返回，超时抛错。
const waitFor = async (predicate: () => boolean, timeoutMs = 2000) => {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) {
      throw new Error('waitFor timed out');
    }
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 16));
    });
  }
};

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  win.document.body.innerHTML = '<div id="root"></div>';
});

afterAll(() => {
  for (const [key, value] of Object.entries(previousGlobals)) {
    if (value === undefined) {
      delete globals[key];
    } else {
      globals[key] = value;
    }
  }
  dom.window.close();
});

const ZH_LINK = '已经学过一些？（可选）';
const EN_LINK = 'Already know some of this? (optional)';
const ZH_PLACEHOLDER = '一句话就行，例如：工科本科，学过流体力学，没学过可压缩流动';
const EN_PLACEHOLDER =
  'One sentence is enough — e.g. engineering undergrad, took fluid mechanics, no compressible flow';

describe('CreateCourseDialog 学习图基础声明文字链（ac10 Q35=a + Q36）', () => {
  test('默认收起：文字链按钮可见（aria-expanded=false），单行输入框不在场', async () => {
    await mountDialog('zh-CN');

    const buttons = Array.from(win.document.body.querySelectorAll('button'));
    const linkBtn = buttons.find((b) => b.textContent?.trim() === ZH_LINK);
    expect(linkBtn).toBeDefined();
    expect(linkBtn?.getAttribute('aria-expanded')).toBe('false');

    const basisInput = win.document.body.querySelector(
      `input[placeholder="${ZH_PLACEHOLDER}"]`
    );
    expect(basisInput).toBeNull();
  });

  test('点击文字链展开：按钮 aria-expanded=true，露出带无障碍标签的单行输入框', async () => {
    await mountDialog('zh-CN');

    const linkBtn = Array.from(win.document.body.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === ZH_LINK
    ) as HTMLButtonElement;
    expect(linkBtn).toBeDefined();

    await act(async () => {
      linkBtn.click();
    });

    expect(linkBtn.getAttribute('aria-expanded')).toBe('true');
    const basisInput = win.document.body.querySelector(
      `input[placeholder="${ZH_PLACEHOLDER}"]`
    ) as HTMLInputElement | null;
    expect(basisInput).not.toBeNull();
    expect(basisInput?.tagName).toBe('INPUT');
    expect(basisInput?.getAttribute('aria-label')).toBe(ZH_LINK);
    expect(basisInput?.getAttribute('maxlength')).toBe('500');
  });

  test('输入基础声明后提交：请求包含 trim 后的 learner_basis', async () => {
    const submitted: GenerateCourseRequest[] = [];
    await mountDialog('zh-CN', (req) => submitted.push(req));

    const linkBtn = Array.from(win.document.body.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === ZH_LINK
    ) as HTMLButtonElement;
    await act(async () => {
      linkBtn.click();
    });

    const basisInput = win.document.body.querySelector(
      `input[placeholder="${ZH_PLACEHOLDER}"]`
    ) as HTMLInputElement;
    await act(async () => {
      setNativeInputValue(basisInput, '  工科本科，学过流体力学  ');
    });

    const submitBtn = Array.from(win.document.body.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === learningZh.learningGraphCreateSubmit
    ) as HTMLButtonElement;
    expect(submitBtn).toBeDefined();

    await act(async () => {
      submitBtn.click();
    });

    expect(submitted).toHaveLength(1);
    expect(submitted[0].learner_basis).toBe('工科本科，学过流体力学');
  });

  test('未触碰文字链直接提交：请求不含 learner_basis 键（零基础路径不变）', async () => {
    const submitted: GenerateCourseRequest[] = [];
    await mountDialog('zh-CN', (req) => submitted.push(req));

    const submitBtn = Array.from(win.document.body.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === learningZh.learningGraphCreateSubmit
    ) as HTMLButtonElement;
    expect(submitBtn).toBeDefined();

    await act(async () => {
      submitBtn.click();
    });

    expect(submitted).toHaveLength(1);
    expect('learner_basis' in submitted[0]).toBe(false);
  });

  test('en-US 双语呈现：文字链、aria-label 与占位文案对称', async () => {
    await mountDialog('en-US');

    const linkBtn = Array.from(win.document.body.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === EN_LINK
    ) as HTMLButtonElement | undefined;
    expect(linkBtn).toBeDefined();
    expect(linkBtn?.getAttribute('aria-expanded')).toBe('false');

    await act(async () => {
      linkBtn!.click();
    });

    expect(linkBtn?.getAttribute('aria-expanded')).toBe('true');
    const basisInput = win.document.body.querySelector(
      `input[placeholder="${EN_PLACEHOLDER}"]`
    ) as HTMLInputElement | null;
    expect(basisInput).not.toBeNull();
    expect(basisInput?.getAttribute('aria-label')).toBe(EN_LINK);
  });

  // ── CR-04 回归钉：票面声明的两条 UI 不变量 ──────────────────────────────

  test('再点收起再展开：已输入文字原样保留，绝不丢弃（handleToggleBasis 只在空白时清空）', async () => {
    await mountDialog('zh-CN');

    const linkBtn = Array.from(win.document.body.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === ZH_LINK
    ) as HTMLButtonElement;
    expect(linkBtn).toBeDefined();

    // 展开 → 输入非空白文本。
    await act(async () => {
      linkBtn.click();
    });
    const basisInput = win.document.body.querySelector(
      `input[placeholder="${ZH_PLACEHOLDER}"]`
    ) as HTMLInputElement;
    expect(basisInput).not.toBeNull();
    await act(async () => {
      setNativeInputValue(basisInput, '工科本科，学过流体力学');
    });

    // 再点收起：输入框退场。
    await act(async () => {
      linkBtn.click();
    });
    expect(linkBtn.getAttribute('aria-expanded')).toBe('false');
    expect(
      win.document.body.querySelector(`input[placeholder="${ZH_PLACEHOLDER}"]`)
    ).toBeNull();

    // 再展开：已输入文字仍在（收起臂不得清掉非空白值）。
    await act(async () => {
      linkBtn.click();
    });
    expect(linkBtn.getAttribute('aria-expanded')).toBe('true');
    const reexpandedInput = win.document.body.querySelector(
      `input[placeholder="${ZH_PLACEHOLDER}"]`
    ) as HTMLInputElement | null;
    expect(reexpandedInput).not.toBeNull();
    expect(reexpandedInput?.value).toBe('工科本科，学过流体力学');
  });

  test('值为空时关闭再重开弹窗：输入框复位为收起态（useEffect 复位臂）', async () => {
    await mountVisibilityDialog('zh-CN');

    const findLink = () =>
      Array.from(win.document.body.querySelectorAll('button')).find(
        (b) => b.textContent?.trim() === ZH_LINK
      ) as HTMLButtonElement | undefined;

    // 展开（值保持为空）。
    await act(async () => {
      findLink()!.click();
    });
    expect(findLink()?.getAttribute('aria-expanded')).toBe('true');

    // 关闭弹窗（组件实例不卸载，闭包句柄驱动 visible）→ 复位臂把收起态落回。
    await act(async () => {
      visibilityControls!.close();
    });
    await act(async () => {
      visibilityControls!.reopen();
    });
    // portal 重挂载是异步动画：等文字链按钮回场再断言。
    await waitFor(() => findLink()?.getAttribute('aria-expanded') !== undefined);

    // 重开：输入框不在场，文字链回到收起态。
    expect(findLink()?.getAttribute('aria-expanded')).toBe('false');
    expect(
      win.document.body.querySelector(`input[placeholder="${ZH_PLACEHOLDER}"]`)
    ).toBeNull();
  });
});
