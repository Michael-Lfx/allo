/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

/** sf21 全词典词表闸：递归遍历 zh-CN / en-US learning.json 的全部叶子字符
 * 串值（含 settings 嵌套段与数组元素）× 禁用词表——A 类残余越线键直接红，
 * 不再有「其他 key 归邻票」的 19 键固定清单盲区（settingsCopyPlain.test.ts
 * 仍守它自己的 o5 辖区键，本闸是其上位闸）。
 *
 * 闸的三条设计要点（票面订正节）：
 * 1. 只扫值，键名豁免——键名是机器标识，不上屏；
 * 2. {{...}} 插值占位先剥除再匹配——占位名（{{fallback}} / {{mounted}} /
 *    {{rest}}）是变量名不是文案，且 {{rest}} 含 est 子串，不剥必误报；
 * 3. est 用词边界整词匹配；「门口」两字闸而非单字「门」——「入门」「多门
 *    课程」是合法词。
 *
 * 白名单只收有裁决依据的条目（每条附理由），不收无界豁免：
 * - R5（map §十）：「生长」产品隐喻保留、「结算」族记为允许词（按键白名
 *   单，只豁免 R5 圈定的键）；
 * - 检测 / 补充节点 / 入门 / 多门本就不在禁用表，列在此处守闸自身——有人
 *   把它们误加进禁用表时 ALLOWED_WORDS 校验即红。
 */
import { describe, expect, test } from 'bun:test';

import learningEn from '@/renderer/services/i18n/locales/en-US/learning.json';
import learningZh from '@/renderer/services/i18n/locales/zh-CN/learning.json';

type LocaleJson = Record<string, unknown>;

interface ForbiddenRule {
  /** 展示名（失败信息里可读）。 */
  word: string;
  pattern: RegExp;
}

/** zh 禁用词（子串匹配；票面订正节 A 类词表 + 零命中防线词）。「重挂」「账本」
 * 是订正节邻词——随 A 类一并清零，入闸防回归（前者对 en mount 家族，后者对
 * en ledger）。 */
const ZH_FORBIDDEN: ReadonlyArray<ForbiddenRule> = [
  { word: '留痕', pattern: /留痕/ },
  { word: '回合', pattern: /回合/ },
  { word: '挂载', pattern: /挂载/ },
  { word: '补挂', pattern: /补挂/ },
  { word: '重挂', pattern: /重挂/ },
  { word: '兜底', pattern: /兜底/ },
  { word: '锚点', pattern: /锚点/ },
  { word: '自报', pattern: /自报/ },
  { word: '安排面', pattern: /安排面/ },
  { word: '环境开关', pattern: /环境开关/ },
  { word: '铸名', pattern: /铸名/ },
  { word: '补批', pattern: /补批/ },
  { word: '入账', pattern: /入账/ },
  { word: '罚金', pattern: /罚金/ },
  { word: '对账', pattern: /对账/ },
  { word: '采样', pattern: /采样/ },
  { word: '过闸', pattern: /过闸/ },
  { word: '出队', pattern: /出队/ },
  // 两字闸：「入门」「多门课程」合法，不闸单字「门」。
  { word: '门口', pattern: /门口/ },
  { word: '账本', pattern: /账本/ },
  // 词边界：{{rest}} 含 est 子串——占位符已先剥除，这里再兜一层。
  { word: 'est', pattern: /\best\b/ },
];

/** en 禁用词（词边界整词匹配）。 */
const EN_FORBIDDEN: ReadonlyArray<ForbiddenRule> = [
  { word: 'fallback', pattern: /\bfallback\b/i },
  { word: 'anchor', pattern: /\banchor\b/i },
  { word: 'mount', pattern: /\bmount(?:ed|ing|s)?\b/i },
  { word: 'settle/settlement', pattern: /\bsett(?:le[ds]?|lement(?:s)?)\b/i },
  { word: 'mint', pattern: /\bmint(?:s|ed|ing)?\b/i },
  { word: 'ledger', pattern: /\bledger\b/i },
  // 精确 sampling，不闸 sample/sampled（存量低频词不在 A 类）。
  { word: 'sampling', pattern: /\bsampling\b/i },
  { word: 'px', pattern: /\bpx\b/i },
  { word: 'est', pattern: /\best\b/i },
];

/** R5 允许词白名单（按键，只对 en settle 词根生效）：map §十 R5 裁决
 * 「结算」族 C 类 17 对不清零、记为允许词——实测现词典含 settle 词根的
 * 就是这 9 键。其余键含 settle 仍红。zh 侧「结算」不在禁用表，无需白名单。 */
const EN_SETTLE_ALLOWED_KEYS: ReadonlyArray<string> = [
  'xpGaugeSettled',
  'xpLegendNegative',
  'xpDayNone',
  'learningGraphSystemActionTriggerSettlement',
  'quizFoldedNoXp',
  'quizGraphEntryContext',
  'quizMissingAnswers',
  'quizCompleteButton',
  'quizReportHeading',
];

/** 允许词清单（显式、附理由）：闸不禁这些词；ALLOWED_WORDS_NOT_BANNED 校验
 * 它们不被误收进禁用表（守闸自身）。 */
const ALLOWED_WORDS: ReadonlyArray<{ word: string; note: string }> = [
  { word: '生长', note: '产品隐喻（learning-plain-language map 裁决；R5 不翻案）' },
  { word: '检测', note: '产品面对 quiz 的现用称呼' },
  { word: '补充节点', note: '补齐节点的现用措辞（R5：不做动作名统一）' },
  { word: '结算', note: 'R5：「结算」族记为允许词（C 类不清零）' },
  { word: '交卷结算', note: 'R5：quizCompleteButton 一族按现状允许' },
  { word: '入门', note: '「入门检查」——单字「门」不入闸' },
  { word: '多门', note: '「多门课程」——单字「门」不入闸' },
];

interface VocabHit {
  /** 点分键路径（数组下标带 [i]）。 */
  path: string;
  word: string;
  value: string;
}

/** 递归收集全部叶子字符串（对象 / 数组都下钻）。 */
function collectLeaves(node: unknown, path: string, out: Array<{ path: string; value: string }>) {
  if (typeof node === 'string') {
    out.push({ path, value: node });
    return;
  }
  if (Array.isArray(node)) {
    node.forEach((item, index) => collectLeaves(item, `${path}[${index}]`, out));
    return;
  }
  if (node && typeof node === 'object') {
    for (const [key, value] of Object.entries(node)) {
      collectLeaves(value, path ? `${path}.${key}` : key, out);
    }
  }
}

const stripPlaceholders = (value: string): string => value.replace(/\{\{[^}]*\}\}/g, '');

const topKeyOf = (path: string): string => path.split('.')[0].split('[')[0];

/** 全词典扫描：只扫值、键名豁免；{{...}} 占位先剥除。同一 (path, word) 只记
 * 一次（zh/en 词表可能带同名规则，合并扫描时不重复计）。 */
function scanLocale(dict: LocaleJson, rules: ReadonlyArray<ForbiddenRule>): VocabHit[] {
  const leaves: Array<{ path: string; value: string }> = [];
  collectLeaves(dict, '', leaves);
  const hits: VocabHit[] = [];
  const seen = new Set<string>();
  for (const { path, value } of leaves) {
    const scanned = stripPlaceholders(value);
    for (const rule of rules) {
      if (!rule.pattern.test(scanned)) continue;
      if (rule.word === 'settle/settlement' && EN_SETTLE_ALLOWED_KEYS.includes(topKeyOf(path))) {
        continue;
      }
      const dedupeKey = `${path}\u0000${rule.word}`;
      if (seen.has(dedupeKey)) continue;
      seen.add(dedupeKey);
      hits.push({ path, word: rule.word, value });
    }
  }
  return hits;
}

describe('sf21 全词典词表闸（learning.json 双语）', () => {
  test('zh-CN 全部字符串值 × 禁用词表：零命中', () => {
    expect(scanLocale(learningZh as LocaleJson, ZH_FORBIDDEN)).toEqual([]);
  });

  test('en-US 全部字符串值 × 禁用词表：零命中（{{...}} 占位豁免）', () => {
    expect(scanLocale(learningEn as LocaleJson, EN_FORBIDDEN)).toEqual([]);
  });

  test('红绿样：注入禁词必被抓住（嵌套段 / 数组 / 真实词 est）', () => {
    const injected: LocaleJson = {
      cleanTop: '正常文案',
      nestedSection: {
        inner: ['干净值', '评审留痕样例'],
      },
      quizLike: { hint: '满 6 次学新结算后开放 est 检测' },
    };
    const hits = scanLocale(injected, [...ZH_FORBIDDEN, ...EN_FORBIDDEN]);
    const hitWords = hits.map((hit) => hit.word).sort();
    expect(hitWords).toEqual(['est', '留痕']);
    expect(hits.map((hit) => hit.path).sort()).toEqual(
      ['nestedSection.inner[1]', 'quizLike.hint'].sort()
    );
    // 同一结构去掉禁词后应全绿（证明红是禁词本身引起的）。
    const clean: LocaleJson = {
      cleanTop: '正常文案',
      nestedSection: { inner: ['干净值', '评审问题样例'] },
      quizLike: { hint: '新学满 6 个节点后开放检测' },
    };
    expect(scanLocale(clean, [...ZH_FORBIDDEN, ...EN_FORBIDDEN])).toEqual([]);
  });

  test('只扫值：键名含禁词、值为干净文案时不命中', () => {
    const dict: LocaleJson = { 留痕标题: '评审问题', sampling标题: '按目标挑选资料' };
    expect(scanLocale(dict, [...ZH_FORBIDDEN, ...EN_FORBIDDEN])).toEqual([]);
  });

  test('占位符文本豁免：{{fallback}} / {{mounted}} / {{rest}} 不计禁词', () => {
    const dict: LocaleJson = {
      coveredLine: 'Covered {{covered}}, {{fallback}} kept as basic lessons',
      mountLine: '{{mounted}} matched, {{rest}} to check',
    };
    expect(scanLocale(dict, EN_FORBIDDEN)).toEqual([]);
    // 占位符之外的真实 fallback 仍然要红（红绿样的 en 侧）。
    const dirty: LocaleJson = { coveredLine: 'no fallback term matched' };
    expect(scanLocale(dirty, EN_FORBIDDEN).map((hit) => hit.word)).toEqual(['fallback']);
  });

  test('R5 结算族按键白名单：名单外键含 settle 仍红', () => {
    for (const key of EN_SETTLE_ALLOWED_KEYS) {
      const dict: LocaleJson = { [key]: 'settled today' };
      expect(scanLocale(dict, EN_FORBIDDEN)).toEqual([]);
    }
    const outside: LocaleJson = { someOtherKey: 'settles the round' };
    expect(scanLocale(outside, EN_FORBIDDEN).map((hit) => hit.word)).toEqual([
      'settle/settlement',
    ]);
  });

  test('允许词清单不被禁用表误收（守闸自身）', () => {
    for (const { word, note } of ALLOWED_WORDS) {
      for (const rules of [ZH_FORBIDDEN, EN_FORBIDDEN]) {
        const hits = scanLocale({ probe: word }, rules);
        expect({ word, note, hits }).toEqual({ word, note, hits: [] });
      }
    }
  });
});
