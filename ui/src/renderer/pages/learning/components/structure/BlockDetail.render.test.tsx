/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 块详情机器标识清尾（sf22 R-c，R11 裁决：door id 改摘要句）：
 * - slug 行删除（`:105` 的硬编码字面量行）——slug 是机器标识，不再上屏；
 * - door_refs 裸 id Tag 改入门检查判据摘要句（terrain 门口判据映射）；
 * - terrain 缺席 / id 失配（旧快照）→ 裸 id 原样可见降级（en-US 红线：
 *   未知码不吞值）。
 * 静态渲染（renderToStaticMarkup），i18n 双语各一臂。 */
import { describe, expect, test } from 'bun:test';
import { createInstance } from 'i18next';
import React from 'react';
import { I18nextProvider, initReactI18next } from 'react-i18next';
import { renderToStaticMarkup } from 'react-dom/server';

import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';
import type { BlockView, StructureView, TerrainView } from '../../types';
import { BlockDetail } from './BlockDetail';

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

const DOOR_CRITERION = '能独立泡出一杯手冲咖啡';

const terrain = (doors: Array<{ id: string; criterion: string }>): TerrainView => ({
  learner_basis_assumed: '',
  disclaimer: '',
  doors: doors.map((door) => ({
    id: door.id,
    criterion: door.criterion,
    kind: 'hard' as const,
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

const renderDetail = async (
  locale: 'zh-CN' | 'en-US',
  props: { structure: StructureView; terrain: TerrainView | null }
): Promise<string> => {
  const instance = await initTestI18n(locale);
  const block: BlockView = props.structure.blocks[0];
  return renderToStaticMarkup(
    <I18nextProvider i18n={instance}>
      <BlockDetail block={block} structure={props.structure} terrain={props.terrain} onClose={() => undefined} />
    </I18nextProvider>
  );
};

describe('BlockDetail 机器标识清尾（sf22 R-c）', () => {
  test('slug 行删除：机器 slug 不再上屏（zh）', async () => {
    const html = await renderDetail('zh-CN', {
      structure: structure(),
      terrain: terrain([{ id: 'G1', criterion: DOOR_CRITERION }]),
    });
    expect(html).not.toContain('slug');
    expect(html).not.toContain('block-01');
  });

  test('door id 改判据摘要句：裸 id 不直出，判据上屏（zh）', async () => {
    const html = await renderDetail('zh-CN', {
      structure: structure(),
      terrain: terrain([{ id: 'G1', criterion: DOOR_CRITERION }]),
    });
    expect(html).toContain(DOOR_CRITERION);
    expect(html).not.toContain('>G1<');
    expect(html).toContain('对应的入门检查');
  });

  test('en 同口径：判据摘要上屏，slug 与裸 id 退场', async () => {
    const html = await renderDetail('en-US', {
      structure: structure(),
      terrain: terrain([{ id: 'G1', criterion: DOOR_CRITERION }]),
    });
    expect(html).not.toContain('slug');
    expect(html).not.toContain('block-01');
    expect(html).not.toContain('>G1<');
    expect(html).toContain(DOOR_CRITERION);
  });

  test('降级臂：terrain 无此门口（旧快照失配）→ 裸 id 原样可见，不吞值', async () => {
    const html = await renderDetail('zh-CN', {
      structure: structure(['G9']),
      terrain: terrain([{ id: 'G1', criterion: DOOR_CRITERION }]),
    });
    expect(html).toContain('>G9<');
  });
});
