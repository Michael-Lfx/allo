/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 过门自检卡渲染（o4 B1/B2）：门口 Tag 出判据摘要句，机器 id 退到 aria 与
 * Tooltip，不再直出；已声明门口行只报数量，不再拼接 id 串；确认弹窗不再
 * 内插门口 id 列表（源面契约断言）。中英文案都从字典取。 */
import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { createInstance } from 'i18next';
import React from 'react';
import { I18nextProvider, initReactI18next } from 'react-i18next';
import { renderToStaticMarkup } from 'react-dom/server';

import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import type { BasisView, StructureView, TerrainView } from '../../types';
import { criterionSummary, GateCoverage, learnerBasisDeclared } from './GateCoverage';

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

const LONG_CRITERION_ZH = '能独立完成从零搭建并运行一个完整项目的全部操作';
const LONG_CRITERION_EN = 'Can set up and run a complete project from scratch without help';

const terrain = (doors: Partial<{ id: string; criterion: string; kind: 'hard' | 'self_check' }>[] = []): TerrainView => ({
  learner_basis_assumed: '',
  disclaimer: '',
  doors: doors.map((door, index) => ({
    id: door.id ?? `G${index + 1}`,
    criterion: door.criterion ?? LONG_CRITERION_ZH,
    kind: door.kind ?? 'hard',
    covered_blocks: 1,
  })),
});

const structure = (doorRefs: string[] = ['G1']): StructureView => ({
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
      door_refs: doorRefs,
    },
  ],
  edges: [],
  gaps: [],
  quality: [],
  groups: [],
  block_names: ['项目起步'],
  matrix: [],
  hubs: [],
});

const basis = (overrides: Partial<BasisView> = {}): BasisView => ({
  course_id: 'course-a',
  doors: [],
  blocks: [],
  concepts: [],
  unresolved_concept_ids: [],
  declarations: 0,
  enabled: true,
  ...overrides,
});

const renderCard = async (
  locale: 'zh-CN' | 'en-US',
  props: {
    terrain: TerrainView;
    structure: StructureView;
    basis?: BasisView | null;
    checked?: string[];
    interactive?: boolean;
    declaring?: boolean;
    cancelling?: boolean;
    onCancel?: () => void;
  }
): Promise<string> => {
  const instance = await initTestI18n(locale);
  return renderToStaticMarkup(
    <I18nextProvider i18n={instance}>
      <GateCoverage
        structure={props.structure}
        terrain={props.terrain}
        basis={props.basis ?? null}
        checked={props.checked ?? []}
        onCheckedChange={props.interactive ? () => undefined : undefined}
        onDeclare={props.interactive ? () => undefined : undefined}
        declaring={props.declaring}
        cancelling={props.cancelling}
        onCancel={props.onCancel}
      />
    </I18nextProvider>
  );
};

/** SSR 面的 checkbox input 标签清单（断言可勾选 / 禁用 / 勾选态用）。 */
const checkboxInputs = (html: string): string[] =>
  (html.match(/<input[^>]*>/g) ?? []).filter((tag) => tag.includes('type="checkbox"'));

describe('GateCoverage render (o4)', () => {
  test('门口 Tag 出判据摘要句：机器 id 不再直出（zh）', async () => {
    const html = await renderCard('zh-CN', {
      terrain: terrain([{ id: 'G1', criterion: LONG_CRITERION_ZH }]),
      structure: structure(['G1']),
      interactive: true,
    });
    expect(html).toContain('能独立完成从零搭建并运行一个完整项目的全…');
    expect(html).not.toContain('>G1<');
    expect(html).toContain('硬前置');
    // sf22 R-c：aria 同步摘要句口径——机器 id 连诊断通道一起退场，判据全句
    // 进 aria（可访问性面读人话）。
    expect(html).toContain('aria-label');
    expect(html).toContain(LONG_CRITERION_ZH);
    expect(html).not.toContain(': G1');
  });

  test('en 同口径：判据摘要上屏，id 不直出', async () => {
    const html = await renderCard('en-US', {
      terrain: terrain([{ id: 'G1', criterion: LONG_CRITERION_EN }]),
      structure: structure(['G1']),
      interactive: true,
    });
    expect(html).toContain('Can set up and run a…');
    expect(html).not.toContain('>G1<');
  });

  test('sf22 R-c：门口 Tooltip 改摘要句——源面不再以裸 id 作 Tooltip 内容', () => {
    const source = readFileSync(new URL('./GateCoverage.tsx', import.meta.url), 'utf8');
    expect(source).not.toContain('content={door.id}');
  });

  test('已声明门口行只报数量：不再拼接 id 串（zh）', async () => {
    const html = await renderCard('zh-CN', {
      terrain: terrain([{ id: 'G1' }, { id: 'G2' }]),
      structure: structure(['G1']),
      basis: basis({
        doors: ['G1', 'G2'],
        concepts: [
          { concept_id: 'c1', canonical: '概念一', source: 'basis-declaration', declaration_count: 1 },
          { concept_id: 'c2', canonical: '概念二', source: 'basis-declaration', declaration_count: 1 },
          { concept_id: 'c3', canonical: '概念三', source: 'basis-declaration', declaration_count: 1 },
        ],
        declarations: 1,
      }),
    });
    expect(html).toContain('已声明 2 项入门检查（覆盖 3 个概念）');
    expect(html).not.toContain('已声明门口');
    expect(html).not.toContain('G1、G2');
    expect(html).not.toContain('>G1<');
  });

  test('en 已声明行同口径', async () => {
    const html = await renderCard('en-US', {
      terrain: terrain([{ id: 'G1' }]),
      structure: structure(['G1']),
      basis: basis({
        doors: ['G1'],
        concepts: [
          { concept_id: 'c1', canonical: 'c1', source: 'basis-declaration', declaration_count: 1 },
        ],
        declarations: 1,
      }),
    });
    expect(html).toContain('1 entry checks declared (covering 1 concepts)');
  });

  test('criterionSummary：超长截断加省略号，码点安全，短句原样', () => {
    expect(criterionSummary('短句')).toBe('短句');
    expect(criterionSummary(LONG_CRITERION_ZH)).toBe('能独立完成从零搭建并运行一个完整项目的全…');
    expect(criterionSummary(LONG_CRITERION_ZH).length).toBeLessThanOrEqual(21);
    // 代理对不被劈开：emoji 不会被截成半个码点。
    const emoji = '😀'.repeat(25);
    const summary = criterionSummary(emoji);
    expect(summary.endsWith('…')).toBe(true);
    expect(Array.from(summary.slice(0, -1)).every((ch) => ch === '😀')).toBe(true);
  });

  test('源面契约：确认弹窗与已声明行不再 join 门口 id', () => {
    const source = readFileSync(new URL('./GateCoverage.tsx', import.meta.url), 'utf8');
    expect(source).not.toContain('pendingSelection.join');
    expect(source).not.toContain('basis.doors.join');
  });
});

describe('GateCoverage 零覆盖门口的前提自检参考项（ac5-1，grill Q26）', () => {
  /** 一门覆盖两块、一门零覆盖的地形 + 结构（G1 标两块，G2 不标任何块）。 */
  const twoBlockStructure = (): StructureView => {
    const base = structure(['G1']);
    base.blocks.push({ ...base.blocks[0], name: '受力分析', slug: 'block-02' });
    base.block_names = ['项目起步', '受力分析'];
    return base;
  };

  test('零覆盖门不可勾选：渲染前提自检参考项标题与说明句，不勾选项只剩一个（zh）', async () => {
    const html = await renderCard('zh-CN', {
      terrain: terrain([
        { id: 'G1', criterion: '能独立完成项目起步' },
        { id: 'G2', criterion: '能分解三维受力矢量' },
      ]),
      structure: twoBlockStructure(),
      interactive: true,
    });
    // 参考项标题 + 人话说明句上屏；旧「暂无对应知识组」退场。
    expect(html).toContain('前提自检参考项');
    expect(html).toContain('入门前的自检项，不属于本课内容，也不在已会声明范围内。');
    expect(html).not.toContain('暂无对应知识组');
    // 两个门口行各有一个 checkbox；可勾选（无 disabled）的只剩覆盖块的 G1。
    const inputs = checkboxInputs(html);
    expect(inputs.length).toBe(2);
    expect(inputs.filter((tag) => !tag.includes('disabled')).length).toBe(1);
    // 参考项 checkbox 恒禁用且未勾选，aria 读判据并说明不可勾选。
    const referenceInput = inputs.find((tag) =>
      tag.includes('前提自检参考项，不可勾选: 能分解三维受力矢量')
    );
    expect(referenceInput).toBeDefined();
    expect(referenceInput!).toContain('disabled');
    expect(referenceInput!).not.toContain('checked');
    // 覆盖门照旧报覆盖块数。
    expect(html).toContain('覆盖 2 块：项目起步、受力分析');
  });

  test('en 同口径：Prerequisite self-check 标题与说明句，参考项不可勾选', async () => {
    const html = await renderCard('en-US', {
      terrain: terrain([
        { id: 'G1', criterion: 'Can set up a project from scratch' },
        { id: 'G2', criterion: 'Can resolve a 3D force vector' },
      ]),
      structure: twoBlockStructure(),
      interactive: true,
    });
    expect(html).toContain('Prerequisite self-check');
    expect(html).toContain(
      'A self-check before you start — not part of this course and not part of the declared-known set.'
    );
    expect(html).not.toContain('No knowledge groups mapped yet');
    const inputs = checkboxInputs(html);
    expect(inputs.filter((tag) => !tag.includes('disabled')).length).toBe(1);
    expect(
      inputs.find((tag) => tag.includes('Prerequisite self-check, not selectable: Can resolve a 3D force vector'))
    ).toBeDefined();
  });

  test('防御：上游把零覆盖门传进 checked——按钮计数不含它，参考项 checkbox 不显勾选态', async () => {
    const html = await renderCard('zh-CN', {
      terrain: terrain([
        { id: 'G1', criterion: '能独立完成项目起步' },
        { id: 'G2', criterion: '能分解三维受力矢量' },
      ]),
      structure: twoBlockStructure(),
      checked: ['G1', 'G2'],
      interactive: true,
    });
    expect(html).toContain('声明已会（1）');
    const inputs = checkboxInputs(html);
    const referenceInput = inputs.find((tag) =>
      tag.includes('前提自检参考项，不可勾选: 能分解三维受力矢量')
    );
    expect(referenceInput).toBeDefined();
    expect(referenceInput!).toContain('disabled');
    expect(referenceInput!).not.toContain('checked');
    // G1 照常显勾选态。
    const coveredInput = inputs.find((tag) =>
      tag.includes('勾选你已经掌握的内容: 能独立完成项目起步')
    );
    expect(coveredInput).toBeDefined();
    expect(coveredInput!).toContain('checked');
  });

  test('冻结视图：零覆盖门渲染参考项、不出「未声明」灰标；已声明门照旧出已声明标', async () => {
    const html = await renderCard('zh-CN', {
      terrain: terrain([
        { id: 'G1', criterion: '能独立完成项目起步' },
        { id: 'G2', criterion: '能分解三维受力矢量' },
      ]),
      structure: twoBlockStructure(),
      basis: basis({
        doors: ['G1'],
        concepts: [
          { concept_id: 'c1', canonical: '概念一', source: 'basis-declaration', declaration_count: 1 },
        ],
        declarations: 1,
      }),
    });
    // 参考项照常上屏；「未声明」灰标不再出现（它不在可声明集合里）。
    expect(html).toContain('前提自检参考项');
    expect(html).toContain('入门前的自检项，不属于本课内容，也不在已会声明范围内。');
    expect(html).not.toContain('未声明');
    const inputs = checkboxInputs(html);
    // 冻结视图全是禁用 checkbox：已声明门显勾选态，参考项恒不显。
    expect(inputs.length).toBe(2);
    expect(inputs.every((tag) => tag.includes('disabled'))).toBe(true);
    const referenceInput = inputs.find((tag) =>
      tag.includes('前提自检参考项，不可勾选: 能分解三维受力矢量')
    );
    expect(referenceInput).toBeDefined();
    expect(referenceInput!).not.toContain('checked');
    const declaredInput = inputs.find((tag) =>
      tag.includes('勾选你已经掌握的内容: 能独立完成项目起步')
    );
    expect(declaredInput).toBeDefined();
    expect(declaredInput!).toContain('checked');
  });

  test('Q35 指路句：参考项在场 + 回执未声明（空 / 占位）→ 提示线渲染（zh）', async () => {
    const zhHint = '这些你已经会？建课时在「已经学过一些？」里填上学过什么，起点会抬高。';
    for (const receipt of ['', '纯零基础（未声明）']) {
      const html = await renderCard('zh-CN', {
        terrain: {
          ...terrain([
            { id: 'G1', criterion: '能独立完成项目起步' },
            { id: 'G2', criterion: '能分解三维受力矢量' },
          ]),
          learner_basis_assumed: receipt,
        },
        structure: twoBlockStructure(),
        interactive: true,
      });
      expect(html).toContain(zhHint);
    }
    // 判据函数本身：占位 / 空 / 缺席 = 未声明；真实声明 = 已声明。
    expect(learnerBasisDeclared('')).toBe(false);
    expect(learnerBasisDeclared('  ')).toBe(false);
    expect(learnerBasisDeclared(undefined)).toBe(false);
    expect(learnerBasisDeclared('纯零基础（未声明）')).toBe(false);
    expect(learnerBasisDeclared('微积分与矢量运算已熟练')).toBe(true);
  });

  test('Q35 指路句：回执带真实基础声明 → 不渲染（参考项已落在声明地板上）', async () => {
    const html = await renderCard('zh-CN', {
      terrain: {
        ...terrain([
          { id: 'G1', criterion: '能独立完成项目起步' },
          { id: 'G2', criterion: '能分解三维受力矢量' },
        ]),
        learner_basis_assumed: '微积分与矢量运算已熟练',
      },
      structure: twoBlockStructure(),
      interactive: true,
    });
    expect(html).not.toContain('建课时在「已经学过一些？」里填上学过什么');
    // 参考项本身照常渲染（它仍不在可声明集合里）。
    expect(html).toContain('前提自检参考项');
  });

  test('Q35 指路句：冻结视图与无参考项场景不渲染', async () => {
    const frozenHtml = await renderCard('zh-CN', {
      terrain: {
        ...terrain([
          { id: 'G1', criterion: '能独立完成项目起步' },
          { id: 'G2', criterion: '能分解三维受力矢量' },
        ]),
        learner_basis_assumed: '纯零基础（未声明）',
      },
      structure: twoBlockStructure(),
      basis: basis({
        doors: ['G1'],
        concepts: [
          { concept_id: 'c1', canonical: '概念一', source: 'basis-declaration', declaration_count: 1 },
        ],
        declarations: 1,
      }),
    });
    expect(frozenHtml).not.toContain('建课时在「已经学过一些？」里填上学过什么');
    const noReferenceHtml = await renderCard('zh-CN', {
      terrain: terrain([{ id: 'G1', criterion: '能独立完成项目起步' }]),
      structure: structure(['G1']),
      interactive: true,
    });
    expect(noReferenceHtml).not.toContain('建课时在「已经学过一些？」里填上学过什么');
  });

  test('Q35 指路句：en 同口径（回执占位 → 提示线上屏）', async () => {
    const html = await renderCard('en-US', {
      terrain: {
        ...terrain([
          { id: 'G1', criterion: 'Can set up a project from scratch' },
          { id: 'G2', criterion: 'Can resolve a 3D force vector' },
        ]),
        learner_basis_assumed: '纯零基础（未声明）',
      },
      structure: twoBlockStructure(),
      interactive: true,
    });
    // SSR 把撇号 / 双引号转义成实体（&#x27; / &quot;）——按出屏形态断言。
    expect(html).toContain(
      'Already know these? Fill in what you&#x27;ve learned under &quot;Already know some of this?&quot; when you create the course — the starting point will rise.'
    );
  });
});

describe('GateCoverage 声明进行中的取消钮（sf10 R-c）', () => {
  test('声明进行中（declaring）出现取消钮：复用按任务键取消端点的文案（zh）', async () => {
    const html = await renderCard('zh-CN', {
      terrain: terrain([{ id: 'G1' }]),
      structure: structure(['G1']),
      interactive: true,
      declaring: true,
      onCancel: () => undefined,
    });
    expect(html).toContain(learningZh.genCancel);
    // 取消钮不是声明钮的替代品：声明钮仍在（转圈）。
    expect(html).toContain('声明已会（0）');
  });

  test('非声明态不渲染取消钮', async () => {
    const html = await renderCard('zh-CN', {
      terrain: terrain([{ id: 'G1' }]),
      structure: structure(['G1']),
      interactive: true,
      onCancel: () => undefined,
    });
    expect(html).not.toContain(learningZh.genCancel);
  });

  test('取消请求在途（cancelling）时取消钮转圈', async () => {
    const html = await renderCard('zh-CN', {
      terrain: terrain([{ id: 'G1' }]),
      structure: structure(['G1']),
      interactive: true,
      declaring: true,
      cancelling: true,
      onCancel: () => undefined,
    });
    expect(html).toContain(learningZh.genCancel);
    // 声明钮与取消钮都在转圈：loading 图标恰两处。
    expect(html.split('arco-icon-loading').length - 1).toBe(2);
  });

  test('en 同口径：取消钮出 Cancel', async () => {
    const html = await renderCard('en-US', {
      terrain: terrain([{ id: 'G1' }]),
      structure: structure(['G1']),
      interactive: true,
      declaring: true,
      onCancel: () => undefined,
    });
    expect(html).toContain(learningEn.genCancel);
  });
});
