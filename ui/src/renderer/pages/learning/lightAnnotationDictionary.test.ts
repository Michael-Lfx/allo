/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** 轻注词典契约（sf22 R-b / R-c）：时长读数一律带「约 …（估）」轻注——
 * 估算本质如实披露（报告 G21）；内部词 est 不再越线上屏（sf21 A 类禁词
 * 自查）；FSRS 不支持算法的提示改人话句，裸算法码退出词典模板（进
 * Tooltip 诊断面）。双语词典对称断言（红线 2：零回落、零缺席）。 */
import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';

import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';

const leaf = (dict: unknown, key: string): string => {
  const value = (dict as Record<string, unknown>)[key];
  return typeof value === 'string' ? value : '';
};

describe('时长轻注词典契约（sf22 R-b）', () => {
  test('节点时长：约 {{min}} 分钟（估），双语对称', () => {
    expect(leaf(learningZh, 'learningGraphNodeMinutes')).toBe('约 {{min}} 分钟（估）');
    expect(leaf(learningEn, 'learningGraphNodeMinutes')).toBe('About {{min}} min (approx.)');
  });

  test('XP 剩余读数：预计还需约 N 分钟，内部词 est 不再上屏', () => {
    expect(leaf(learningZh, 'xpGaugeRemaining')).toBe('预计还需约 {{count}} 分钟');
    expect(leaf(learningEn, 'xpGaugeRemaining')).toBe('About {{count}} minutes left');
    expect(leaf(learningZh, 'xpGaugeRemaining')).not.toContain('est');
    expect(leaf(learningEn, 'xpGaugeRemaining')).not.toContain('est');
  });
});

describe('算法码下屏词典契约（sf22 R-c）', () => {
  test('不支持算法提示：人话句，裸算法码不进词典模板（双语对称）', () => {
    const zhValue = leaf(learningZh.settings, 'fsrsParametersUnsupportedAlgo');
    const enValue = leaf(learningEn.settings, 'fsrsParametersUnsupportedAlgo');
    expect(zhValue).toBe('自定义参数来自不支持的算法版本，已回退 FSRS 默认参数。');
    expect(enValue).toBe(
      'These parameters come from an unsupported algorithm version; the FSRS defaults are in effect.'
    );
    expect(zhValue).not.toContain('{{algo}}');
    expect(enValue).not.toContain('{{algo}}');
  });

  test('源面契约：裸算法码收进 Tooltip（诊断面），不再内插上屏', () => {
    const source = readFileSync(
      new URL('../settings/LearningSettings.tsx', import.meta.url),
      'utf8'
    );
    // 算法码退到 Tooltip（悬停诊断可查，值不吞）；词典调用不再内插 {{algo}}。
    expect(source).toContain('Tooltip content={unsupportedAlgo}');
    expect(source).not.toContain('algo: unsupportedAlgo');
  });
});
