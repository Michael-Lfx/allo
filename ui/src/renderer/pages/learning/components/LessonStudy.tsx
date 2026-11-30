/**
 * 课时学习面：节 stepper（练习节步进门禁）、逐题练习轮、单节重写入口、
 * 课时块与原文面板——普通课程与学习图课程共用。决策逻辑在 model.ts，
 * 本文件只做组合与展示；从 CourseWorkspace 拆出，工作区壳只管布局导航。
 */
import {
  Alert,
  Button,
  Input,
  Modal,
  Spin,
  Tag,
  Typography,
} from '@arco-design/web-react';
import { IconLeft, IconPlus, IconRight } from '@arco-design/web-react/icon';
import { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import { ipcBridge } from '@/common';
import type { ILearningLessonGenerationEvent } from '@/common/adapter/ipcBridge';
import { parseKnowledgeBaseId } from '@/common/types/ids';
import { AppMessage as Message } from '@/renderer/components/notifications';
import MarkdownEditor from '@renderer/pages/conversation/Preview/components/editors/MarkdownEditor';
import Markdown, { InlineMarkdown } from '@renderer/components/Markdown';
import { learningApi } from '../api';
import { STRUCTURE_PILL_POLL_MS } from '../constants';
import { formatGrowthElapsed } from '../growthTaskPill';
import { CapacityFeedbackCard } from './CapacityFeedbackCard';
import {
  ACTIVITY_SKIP_RESPONSE,
  buildSteps,
  canGoToStep,
  lessonProgressLine,
  lessonStatusTagColors,
  stepActivities,
  stepLocked,
} from '../model';
import { PHASE, TERMINAL_PHASES } from '../phaseMeta';
import type {
  Activity,
  AttemptRecord,
  AttemptResult,
  Lesson,
  LessonStatus,
  Section,
} from '../types';
import { errorMessage, sliceSourceContent, statusLabel } from '../utils';
import { ActivityInput } from './ActivityInput';
import { QuestionExplanation } from './QuestionExplanation';
import { useLearningAutogenModel } from './LearningModelSelector';
import { LessonQuestionDialog } from './LessonQuestionDialog';

const { Text, Paragraph } = Typography;

/// 逐题练习块（测试缝：导出供 missingPointsTitle 双语断言单测直接渲染判
/// 错结果面，InlineRenderBoundary 先例同款）。sq3：AI 批改题（reflection/
/// open_question）未作答卡出「跳过」钮（客观题不加——防刷门语义，后端
/// skip 守卫镜像自守）；已跳过态呈中性徽标 + 重答入口（attempt 追加式，
/// 重答走既有提交流），danger 红评语与缺失要点块不再出现。
export function ActivityBlock({
  activity,
  disabled,
  loading,
  result,
  initialResponse,
  onSubmit,
  onDelete,
}: {
  activity: Activity;
  disabled: boolean;
  loading?: boolean;
  result?: AttemptResult;
  /** 回看已答题时回显提交过的作答（组件重挂载后本地输入态已丢） */
  initialResponse?: unknown;
  onSubmit: (activity: Activity, response: unknown) => void;
  /** sq5 救济面：删题主入口（练习轮/题目卡管理位「删除本题」）。确认框与
   * API 在容器面（LessonBlock deleteActivity，Modal.confirm 惯例）；缺席 =
   * 旧调用面零变化。已答态照常在场——救济的典型场景就是答完才发现题坏。 */
  onDelete?: (activity: Activity) => void;
}) {
  const { t } = useTranslation();
  const aiGraded = activity.kind === 'reflection' || activity.kind === 'open_question';
  const skipped = result?.skipped === true;
  // 重答入口（sq3 R-b 裁决：允许重答）：本地覆写已跳过态，输入/提交回到
  // 未作答形态；重答提交是追加 attempt，不覆盖既有跳过行（账本只增不改）。
  const [reanswering, setReanswering] = useState(false);
  const skippedView = skipped && !reanswering;
  const interactive = reanswering || !disabled;
  const [response, setResponse] = useState<unknown>(
    skippedView ? undefined : initialResponse
  );
  const hasResponse =
    typeof response === 'string'
      ? response.trim().length > 0
      : Array.isArray(response)
        ? response.length > 0
        : response !== undefined && response !== null;
  return (
    <div className='rounded-10px border border-solid border-[var(--color-border-2)] p-14px'>
      {/* 题干走内联渲染管线（题面契约允许 $…$ 公式与内联 markdown） */}
      <div className='mb-10px font-500 text-t-primary'>
        <InlineMarkdown text={activity.prompt} />
      </div>
      <ActivityInput
        kind={activity.kind}
        options={activity.options}
        matches={activity.matches}
        value={response}
        disabled={!interactive}
        itemResults={skippedView ? undefined : result?.item_results}
        onChange={setResponse}
      />
      <div className='mt-12px flex items-center gap-10px'>
        <Button
          type='primary'
          size='small'
          disabled={!hasResponse || !interactive}
          loading={loading}
          onClick={() => {
            setReanswering(false);
            onSubmit(activity, response);
          }}
        >
          {t('learning.submit')}
        </Button>
        {/* 跳过钮（sq3 R-b）：只在 AI 批改题未作答卡（含重答态）出现；已
            跳过态与客观题不加（防刷门语义——跳过是开放式题的精力逃生门，
            不是通用旁路）。 */}
        {aiGraded && !skippedView && interactive && (!result || reanswering) && (
          <Button
            size='small'
            disabled={loading}
            onClick={() => onSubmit(activity, ACTIVITY_SKIP_RESPONSE)}
          >
            {t('learning.activitySkipButton')}
          </Button>
        )}
        {skippedView && (
          <div className='flex flex-wrap items-center gap-8px'>
            <Text type='secondary'>{t('learning.activitySkippedBadge')}</Text>
            <Text type='secondary' className='text-12px'>
              {t('learning.activitySkippedHint')}
            </Text>
            <Button size='mini' onClick={() => setReanswering(true)}>
              {t('learning.activitySkipReanswer')}
            </Button>
          </div>
        )}
        {onDelete && (
          <Button
            size='mini'
            type='text'
            status='danger'
            className='ml-auto'
            onClick={() => onDelete(activity)}
          >
            {t('learning.activityDelete')}
          </Button>
        )}
        {result && !skippedView && (
          <div>
            <Text type={result.passed ? 'success' : 'error'}>
              {result.passed ? t('learning.correct') : t('learning.incorrect')}
            </Text>
            {/* AI 批改的反馈是多段 Markdown（评价/覆盖情况/建议），独立渲染；
                通道按内容分流（围栏/多段 → 块级，短解析 → 内联），与复习面共用 */}
            {result.feedback && (
              <div className='mt-8px rounded-8px bg-[var(--color-fill-1)] p-10px'>
                <QuestionExplanation text={result.feedback} />
              </div>
            )}
            {/* AI 评审判错点名的缺失要点（判对恒空不渲染；n4 D3 互斥契约） */}
            {result.missing_points && result.missing_points.length > 0 && (
              <div className='mt-8px rounded-8px bg-[var(--color-fill-1)] p-10px'>
                <Text type='warning' className='mb-4px block'>
                  {t('learning.missingPointsTitle')}
                </Text>
                <ul className='m-0 pl-18px'>
                  {result.missing_points.map((point, index) => (
                    <li key={index} className='text-t-secondary'>
                      {point}
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function LessonSourcePanel({
  knowledgeBaseId,
  source,
  sourceCount = 1,
}: {
  knowledgeBaseId: string | null;
  source: NonNullable<Lesson['source']>;
  /** 全部引用来源数（t4 多引用）：>1 时在主 source 旁如实标注「共 N 处来源」 */
  sourceCount?: number;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  const [content, setContent] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  // 来源库（t4）：课时自身的归属优先（多库课程按采样命名空间解析），
  // 老课程/单库课程没有 kb_id → 回退课程主来源。
  const sourceKbId = source.kb_id ?? knowledgeBaseId;

  const toggle = () => {
    if (open) {
      setOpen(false);
      return;
    }
    setOpen(true);
    // 原文仅在用户主动查看时才加载；已加载或失败的内容直接复用
    if (content !== null || loading || error !== null) return;
    if (sourceKbId === null) {
      // 无知识库课程（描述流）或来源库已被删除：没有可读取的原文
      setError(t('learning.sourceUnavailable'));
      return;
    }
    setLoading(true);
    void ipcBridge.knowledge.readFile
      .invoke({
        knowledge_base_id: parseKnowledgeBaseId(sourceKbId),
        path: source.path,
      })
      .then((file) => setContent(sliceSourceContent(file.content, source.start, source.end)))
      .catch((loadError) => {
        // o1：state 只存 errorMessage 单源映射句，原始报文不进人面。
        setError(errorMessage(t, loadError));
      })
      .finally(() => setLoading(false));
  };

  return (
    <div className='rounded-10px border border-solid border-[var(--color-border-2)] p-14px'>
      <div className='flex flex-wrap items-center justify-between gap-8px'>
        <div className='min-w-0'>
          <div className='font-600 text-t-primary'>{t('learning.readSource')}</div>
          <Text type='secondary' className='break-all'>
            {source.path}
            {source.start !== null ? `:${source.start}` : ''}
            {source.end !== null ? `-${source.end}` : ''}
          </Text>
          {sourceCount > 1 && (
            <Text type='secondary' className='block text-12px'>
              {t('learning.sourceCountHint', { count: sourceCount })}
            </Text>
          )}
        </div>
        <div className='flex shrink-0 items-center gap-8px'>
          {sourceKbId !== null && (
            <Button
              size='mini'
              onClick={() =>
                navigate(
                  `/knowledge/${sourceKbId}?highlight=${encodeURIComponent(source.path)}`
                )
              }
            >
              {t('learning.openInKnowledge')}
            </Button>
          )}
          <Button size='mini' type={open ? 'text' : 'primary'} onClick={toggle}>
            {open ? t('learning.sourceHide') : t('learning.viewSource')}
          </Button>
        </div>
      </div>
      {open && (
        <div className='mt-12px'>
          {loading && (
            <div className='flex justify-center py-18px'>
              <Spin tip={t('learning.sourceLoading')} />
            </div>
          )}
          {error && <Alert type='error' content={error} />}
          {!loading && !error && content !== null && (
            <div className='max-h-420px overflow-auto rounded-8px bg-[var(--color-fill-1)] p-12px'>
              <Markdown>{content}</Markdown>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

// 「已作答」判据：判卷结果由后端返回后写入，出现即算作答过（不论对错）
const hasAttempt = (attemptResults: Record<string, AttemptRecord>, id: string) =>
  attemptResults[id] !== undefined;

/** 练习轮逐题推进（learnhub 的先答后进）：一次只渲染一题，提交判卷反馈
 * 出现后「下一题」才解锁；已答题只读回看（回显自己的作答）、未答题不可
 * 预览，全部作答后整轮转为只读回看。游标是纯本地态——按前缀扫描定位
 * 首个未答题，重进练习步时自动恢复；作答后锁定重答（noRedo），对错都算
 * 做完，不引入连对/struggle 机制。 */
function PracticeRound({
  activities,
  busyId,
  attemptResults,
  onAttempt,
  onDelete,
}: {
  activities: Activity[];
  busyId: string | null;
  attemptResults: Record<string, AttemptRecord>;
  onAttempt: (activity: Activity, response: unknown) => void;
  /** 删题主入口透传（sq5）：当前题与回看列表的题目卡都在场 */
  onDelete?: (activity: Activity) => void;
}) {
  const { t } = useTranslation();
  // 前缀扫描而非计数：乱序的已答记录（如诊断写入同一题）不会让游标跳题
  const firstUnanswered = activities.findIndex(
    (activity) => !hasAttempt(attemptResults, activity.id)
  );
  const allDone = firstUnanswered === -1;
  const [cursor, setCursor] = useState(() =>
    firstUnanswered === -1 ? Math.max(activities.length - 1, 0) : firstUnanswered
  );
  if (activities.length === 0) return null;
  const idx = Math.min(cursor, activities.length - 1);
  const current = activities[idx];
  const currentAnswered = hasAttempt(attemptResults, current.id);
  const header = (
    <div className='flex items-center justify-between'>
      <div className='text-13px font-600 text-t-secondary'>
        {t('learning.sectionPractice')}
      </div>
      <Text type='secondary' className='text-12px'>
        {t('learning.practiceProgress', {
          current: allDone ? activities.length : idx + 1,
          total: activities.length,
        })}
      </Text>
    </div>
  );
  if (allDone) {
    return (
      <div className='flex flex-col gap-10px'>
        {header}
        <Text type='success'>{t('learning.practiceAllDone')}</Text>
        {activities.map((activity) => (
          <ActivityBlock
            key={activity.id}
            activity={activity}
            disabled
            result={attemptResults[activity.id]}
            initialResponse={attemptResults[activity.id]?.response}
            onSubmit={onAttempt}
            onDelete={onDelete}
          />
        ))}
      </div>
    );
  }
  return (
    <div className='flex flex-col gap-10px'>
      {header}
      <ActivityBlock
        key={current.id}
        activity={current}
        disabled={busyId === current.id || currentAnswered}
        loading={busyId === current.id}
        result={attemptResults[current.id]}
        initialResponse={attemptResults[current.id]?.response}
        onSubmit={onAttempt}
        onDelete={onDelete}
      />
      <div className='flex items-center justify-end gap-8px'>
        <Button size='small' disabled={idx === 0} onClick={() => setCursor(idx - 1)}>
          {t('learning.practicePrev')}
        </Button>
        {currentAnswered && idx < activities.length - 1 && (
          <Button type='primary' size='small' onClick={() => setCursor(idx + 1)}>
            {t('learning.nextQuestion')}
            <IconRight />
          </Button>
        )}
      </div>
    </div>
  );
}

/** AI 建议重写对话框（ADR-0007）：可选输入学习建议后重生成节正文；
 * 留空即同分布重生成。提交由父级执行，成功（promise resolve）即关闭。 */
function SectionRewriteDialog({
  section,
  submitting,
  onClose,
  onSubmit,
}: {
  section: Section;
  submitting: boolean;
  onClose: () => void;
  onSubmit: (feedback: string) => Promise<void>;
}) {
  const { t } = useTranslation();
  const [feedback, setFeedback] = useState('');
  return (
    <Modal
      title={t('learning.sectionRewriteDialogTitle')}
      visible
      style={{ width: 560 }}
      footer={null}
      closable={!submitting}
      maskClosable={!submitting}
      onCancel={onClose}
    >
      <div className='flex flex-col gap-12px'>
        <Text type='secondary' className='text-12px'>
          {t('learning.sectionRewriteDialogHint', { title: section.title })}
        </Text>
        <div>
          <div className='mb-6px font-500'>{t('learning.sectionRewriteFeedbackLabel')}</div>
          <Input.TextArea
            value={feedback}
            onChange={setFeedback}
            placeholder={t('learning.sectionRewriteFeedbackPlaceholder')}
            maxLength={2000}
            showWordLimit
            autoSize={{ minRows: 4, maxRows: 8 }}
            disabled={submitting}
          />
        </div>
        <div className='flex justify-end gap-8px'>
          <Button disabled={submitting} onClick={onClose}>
            {t('learning.sectionDialogCancel')}
          </Button>
          <Button type='primary' loading={submitting} onClick={() => void onSubmit(feedback)}>
            {t('learning.sectionRewriteConfirm')}
          </Button>
        </div>
      </div>
    </Modal>
  );
}

/** 手动编辑节正文对话框（ADR-0007）：CodeMirror Markdown 编辑器，仅改正文。 */
function SectionEditDialog({
  section,
  submitting,
  onClose,
  onSubmit,
}: {
  section: Section;
  submitting: boolean;
  onClose: () => void;
  onSubmit: (bodyMd: string) => Promise<void>;
}) {
  const { t } = useTranslation();
  const [body, setBody] = useState(section.body_md);
  const empty = body.trim().length === 0;
  return (
    <Modal
      title={t('learning.sectionEditDialogTitle')}
      visible
      style={{ width: 760 }}
      footer={null}
      closable={!submitting}
      maskClosable={!submitting}
      onCancel={onClose}
    >
      <div className='flex flex-col gap-12px'>
        <Text type='secondary' className='text-12px'>
          {t('learning.sectionEditDialogHint')}
        </Text>
        <div className='h-[50vh] overflow-hidden rounded-8px border border-solid border-[var(--color-border-2)]'>
          <MarkdownEditor value={body} onChange={setBody} readOnly={submitting} />
        </div>
        <div className='flex justify-end gap-8px'>
          <Button disabled={submitting} onClick={onClose}>
            {t('learning.sectionDialogCancel')}
          </Button>
          <Button
            type='primary'
            loading={submitting}
            disabled={empty}
            onClick={() => void onSubmit(body)}
          >
            {t('learning.sectionEditConfirm')}
          </Button>
        </div>
      </div>
    </Modal>
  );
}

/** 分节交付的一步：节正文 + 该节绑定的练习题。综合题（无节绑定）收进
 * 末尾的额外一步，不与单节内容混排。 */
function SectionedLessonBody({
  lesson,
  busyId,
  attemptResults,
  onAttempt,
  onRewriteSection,
  onSuggestRewriteSection,
  onEditSection,
  sectionBusyKey,
  onDeleteActivity,
}: {
  lesson: Lesson;
  busyId: string | null;
  attemptResults: Record<string, AttemptRecord>;
  onAttempt: (activity: Activity, response: unknown) => void;
  /** 单节重写（ADR-0003）：失败节原地重生成，成功后以返回的最新详情整体替换 */
  onRewriteSection?: (section: Section) => void;
  /** AI 建议重写（ADR-0007）：有正文的内容节打开建议对话框 */
  onSuggestRewriteSection?: (section: Section) => void;
  /** 手动编辑（ADR-0007）：有正文的内容节打开编辑对话框 */
  onEditSection?: (section: Section) => void;
  sectionBusyKey?: string | null;
  /** 删题主入口透传（sq5）：练习轮与旧清单/综合步的题目卡都在场 */
  onDeleteActivity?: (activity: Activity) => void;
}) {
  const { t } = useTranslation();
  const sections = lesson.sections;
  // sq4 绑定退役：新生成题 section_key 全 NULL（落库恒 NULL，绑定消费面
  // 退役）——通用题读数只剩旧清单存量语义（null 判据照旧，零行为变化）。
  const generalActivities = lesson.activities.filter(
    (activity) => activity.section_key === null
  );
  // 步骤构造与练习节步进门禁都是纯决策，收在 model.ts（可直测）：
  // 练习节各自设门——题目全部作答过才允许越过（进入不受限，上一节随时
  // 可回）。门禁是本地 UI 态不作持久化（ADR-0002：节不新增持久化完成状
  // 态），刷新后重来；无题的练习节不拦。
  const steps = buildSteps(sections, lesson.activities);
  // 旧清单（无练习节）: 内容节下按 section_key 挂各自绑定的题（存量数据
  // 兼容；sq4 绑定退役后新题全 NULL，不进此臂）；新规范题目全部归练习轮
  const hasPractice = sections.some((section) => section.kind === 'practice');
  const [current, setCurrent] = useState(0);
  // 课时切换时回到第一节
  useEffect(() => setCurrent(0), [lesson.id]);
  const stepIndex = Math.min(current, steps.length - 1);
  const step = steps[stepIndex];
  const isAnswered = (activityId: string) => hasAttempt(attemptResults, activityId);
  const stepRoundActivities = (index: number): Activity[] =>
    stepActivities(steps, index, lesson.activities);
  const stepLockedAt = (index: number) =>
    stepLocked(steps, index, lesson.activities, isAnswered);
  const canGoTo = (target: number) => canGoToStep(steps, target, lesson.activities, isAnswered);
  const sectionActivities = (section: Section | null) =>
    section === null
      ? generalActivities
      : lesson.activities.filter((activity) => activity.section_key === section.section_key);
  return (
    <div className='flex flex-col gap-12px'>
      {/* 自绘节步骤条（d2）：arco Steps 横排长标题窄容器截断（「概念：团购券
          里藏着「锁…」）——按钮组 flex-wrap 折行、标题完整呈现；点击切节仍走
          canGoTo 门禁（练习节题目全部作答才放行，上一节随时可回）。 */}
      <div className='flex flex-wrap items-center gap-6px'>
        {steps.map((entry, index) => {
          const status = entry.section?.status;
          const label = entry.section
            ? status === 'failed'
              ? `${entry.section.title} · ${t('learning.sectionStatusFailed')}`
              : status === 'pending'
                ? `${entry.section.title} · ${t('learning.sectionStatusPending')}`
                : entry.section.title
            : t('learning.sectionGeneralStep');
          const locked = index > stepIndex && !canGoTo(index);
          const active = index === stepIndex;
          return (
            <button
              key={entry.section ? entry.section.section_key : 'general'}
              type='button'
              disabled={locked}
              title={locked ? t('learning.practiceGateHint') : undefined}
              onClick={() => {
                if (canGoTo(index)) setCurrent(index);
              }}
              className={`rd-6px flex max-w-full cursor-pointer items-center gap-6px border-none px-8px py-4px text-left text-12px font-inherit transition-colors ${
                active
                  ? 'bg-[var(--color-primary-6)] font-500 text-white'
                  : status === 'failed'
                    ? 'bg-[var(--color-danger-light-1)] text-[var(--color-danger-6)] hover:bg-[var(--color-danger-light-2)]'
                    : 'bg-[var(--color-fill-1)] text-[var(--color-text-2)] hover:bg-[var(--color-fill-2)]'
              } ${locked ? 'cursor-not-allowed opacity-50' : ''}`}
            >
              <span
                className={`inline-flex h-16px w-16px shrink-0 items-center justify-center rounded-full text-11px leading-16px ${
                  active
                    ? 'bg-white font-500 text-[var(--color-primary-6)]'
                    : status === 'failed'
                      ? 'bg-[var(--color-danger-6)] text-white'
                      : 'bg-[var(--color-bg-3)] text-[var(--color-text-3)]'
                }`}
              >
                {index + 1}
              </span>
              <span className='min-w-0 whitespace-normal break-words leading-18px'>
                {label}
              </span>
            </button>
          );
        })}
      </div>
      {step.section ? (
        step.section.kind === 'practice' ? (
          // 新规范：练习节 = 一等练习轮(learnhub),内容节只读;练习节可穿插
          // 在内容节之间,收尾练习轮全收编(sq4 绑定退役:新题 section_key 全
          // NULL,「全收编」语义显式化;更早练习节出自己题的分支=旧契约形态,
          // 留存量数据兼容);轮内逐题推进,全部作答完才放行节步进(见下方门禁)。
          <div className='flex flex-col gap-10px'>
            <Markdown>{step.section.body_md}</Markdown>
            <PracticeRound
              activities={stepRoundActivities(stepIndex)}
              busyId={busyId}
              attemptResults={attemptResults}
              onAttempt={onAttempt}
              onDelete={onDeleteActivity}
            />
          </div>
        ) : (
          <div className='flex flex-col gap-10px'>
            {step.section.status === 'failed' && (
              <Alert
                type='error'
                content={
                  <div className='flex items-center justify-between gap-8px'>
                    <span>{t('learning.sectionStatusFailed')}</span>
                    {onRewriteSection && (
                      <Button
                        size='mini'
                        type='primary'
                        loading={sectionBusyKey === step.section.section_key}
                        onClick={() => {
                          if (step.section) onRewriteSection(step.section);
                        }}
                      >
                        {t('learning.sectionRewrite')}
                      </Button>
                    )}
                  </div>
                }
              />
            )}
            {step.section.status === 'pending' && step.section.body_md && (
              <Text type='secondary' className='text-12px'>
                {t('learning.sectionStatusPending')}
              </Text>
            )}
            {step.section.status !== 'failed' && step.section.degraded && (
              // 降级兜底可见（ADR-0008）：正文是 visual=无 的纯文字保底，
              // 持久标记 + 重写入口，而不是只在生成期推一条瞬时事件。
              <Alert
                type='warning'
                content={
                  <div className='flex items-center justify-between gap-8px'>
                    <span>{t('learning.sectionDegradedWarning')}</span>
                    {onRewriteSection && (
                      <Button
                        size='mini'
                        loading={sectionBusyKey === step.section.section_key}
                        onClick={() => {
                          if (step.section) onRewriteSection(step.section);
                        }}
                      >
                        {t('learning.sectionRewriteAi')}
                      </Button>
                    )}
                  </div>
                }
              />
            )}
            {step.section.body_md && (onSuggestRewriteSection || onEditSection) && (
              <div className='flex items-center justify-end gap-8px'>
                {onSuggestRewriteSection && (
                  <Button
                    size='mini'
                    loading={sectionBusyKey === step.section.section_key}
                    onClick={() => {
                      if (step.section) onSuggestRewriteSection(step.section);
                    }}
                  >
                    {t('learning.sectionRewriteAi')}
                  </Button>
                )}
                {onEditSection && (
                  <Button
                    size='mini'
                    onClick={() => {
                      if (step.section) onEditSection(step.section);
                    }}
                  >
                    {t('learning.sectionEdit')}
                  </Button>
                )}
              </div>
            )}
            {step.section.body_md ? <Markdown>{step.section.body_md}</Markdown> : null}
            {!hasPractice && sectionActivities(step.section).length > 0 && (
              <div className='flex flex-col gap-10px'>
                <div className='text-13px font-600 text-t-secondary'>
                  {t('learning.sectionPractice')}
                </div>
                {sectionActivities(step.section).map((activity) => (
                  <ActivityBlock
                    key={activity.id}
                    activity={activity}
                    disabled={busyId === activity.id}
                    loading={busyId === activity.id}
                    result={attemptResults[activity.id]}
                    initialResponse={attemptResults[activity.id]?.response}
                    onSubmit={onAttempt}
                    onDelete={onDeleteActivity}
                  />
                ))}
              </div>
            )}
          </div>
        )
      ) : (
        <div className='flex flex-col gap-10px'>
          <div className='text-13px font-600 text-t-secondary'>
            {t('learning.sectionGeneralStep')}
          </div>
          {generalActivities.map((activity) => (
            <ActivityBlock
              key={activity.id}
              activity={activity}
              disabled={busyId === activity.id}
              loading={busyId === activity.id}
              result={attemptResults[activity.id]}
              initialResponse={attemptResults[activity.id]?.response}
              onSubmit={onAttempt}
              onDelete={onDeleteActivity}
            />
          ))}
        </div>
      )}
      {stepLockedAt(stepIndex) && (
        <Text type='secondary' className='text-12px'>
          {t('learning.practiceGateHint')}
        </Text>
      )}
      <div className='flex items-center justify-between'>
        <Button
          className='flowy-icon-text-btn'
          disabled={stepIndex === 0}
          icon={<IconLeft />}
          onClick={() => setCurrent(stepIndex - 1)}
        >
          {t('learning.sectionPrev')}
        </Button>
        <Text type='secondary'>
          {stepIndex + 1} / {steps.length}
        </Text>
        <Button
          className='flowy-icon-text-btn'
          disabled={stepIndex >= steps.length - 1 || !canGoTo(stepIndex + 1)}
          onClick={() => setCurrent(stepIndex + 1)}
        >
          {t('learning.sectionNext')}
          <IconRight />
        </Button>
      </div>
    </div>
  );
}

/** 普通课程与学习图课程共用的课时学习块：未生成时展示目的与生成入口，
 * 已生成时分节渲染（正文 + 本节练习按节推进），旧课时回退整页正文。 */
export function LessonBlock({
  lesson,
  sourceKbId,
  busyId,
  externalBusy = false,
  attemptResults,
  onProgress,
  onAttempt,
  onGenerate,
  onRefresh,
}: {
  lesson: Lesson;
  sourceKbId: string | null;
  busyId: string | null;
  /** 外部在途（d7）：注册表/会话级派生的「本课时内容生成中」——切页往返后
   * 本地 busyId 已丢，由工作区从服务端真相注入，防重复点击 409。 */
  externalBusy?: boolean;
  attemptResults: Record<string, AttemptRecord>;
  onProgress: (lesson: Lesson, status: LessonStatus) => void;
  onAttempt: (activity: Activity, response: unknown) => void;
  onGenerate: (lesson: Lesson) => void;
  onRefresh: () => void;
}) {
  const { t } = useTranslation();
  const { choice: modelChoice } = useLearningAutogenModel();
  const [addQuestionOpen, setAddQuestionOpen] = useState(false);
  // 单节重写进行中的节 key（ADR-0003 前端面：失败节原地重生成）
  const [sectionBusyKey, setsectionBusyKey] = useState<string | null>(null);
  // AI 建议重写（ADR-0007）：待重写的节（对话框数据源）
  const [rewriteDialogSection, setRewriteDialogSection] = useState<Section | null>(null);
  // 手动编辑（ADR-0007）：待编辑的节（对话框数据源）
  const [editDialogSection, setEditDialogSection] = useState<Section | null>(null);
  // 目录视图不带节正文（体积）：打开已生成课时时按需拉详情，拿到
  // sections 才走节 stepper；旧课时无节则双读回退整页 summary。
  const [detailLesson, setDetailLesson] = useState<Lesson | null>(null);
  const effectiveLesson = useMemo(() => detailLesson ?? lesson, [detailLesson, lesson]);
  useEffect(() => {
    setDetailLesson(null);
    if (!lesson.generated) return;
    let cancelled = false;
    learningApi
      .getLesson(lesson.id)
      .then((fetched) => {
        if (!cancelled) setDetailLesson(fetched);
      })
      .catch(() => {
        // 拉取失败回退目录数据：目录的 summary 仍可读（双读）
      });
    return () => {
      cancelled = true;
    };
  }, [lesson.id, lesson.generated]);
  // 按需生成课时的行内迷你进度：按 lesson 过滤相位事件，一行文本轻量
  // 更新（不展开完整 timeline）；终态事件清空文本。
  // f1 相位化：文案由 model.lessonProgressLine 单源产出——plan → 「规划节
  // 清单」；section → 「写第 k/N 节」；activities → 「出题中」；publishing
  // → 「发布中」（发布帧不再清行）；audit 按环区分（生成环质量检查 /
  // 修复环修复审校）；裸 round 兜底通用「生成中」，轮次数字不再上学习者
  // 面。耗时照 structure 徽章的计时模式：started 起表、生成期间 interval
  // 刷新（STRUCTURE_PILL_POLL_MS 一拍，共享常量）、终态停表清零（本组件
  // 只存最近一帧进度事件，elapsed 变化经 useMemo 重算文案）；M2：全部
  // 相位帧统一拼共享耗时后缀（lessonProgressLine 内单源拼装）。
  const [progressEvent, setProgressEvent] =
    useState<ILearningLessonGenerationEvent | null>(null);
  const [genStartedAt, setGenStartedAt] = useState<number | null>(null);
  const [genElapsed, setGenElapsed] = useState<string | null>(null);
  useEffect(() => {
    if (genStartedAt == null) return;
    const tick = () =>
      setGenElapsed(formatGrowthElapsed(Math.floor((Date.now() - genStartedAt) / 1000)));
    tick();
    const timer = setInterval(tick, STRUCTURE_PILL_POLL_MS);
    return () => clearInterval(timer);
  }, [genStartedAt]);
  const progressText = useMemo(
    () => (progressEvent ? lessonProgressLine(progressEvent, t, genElapsed) : null),
    [progressEvent, genElapsed, t]
  );
  // t3 降级披露：grounding 帧报「源库不可达 → 快照兜底」时，生成期间显示一行
  // 提示——课时照常生成，但用户该知道这次没读库（新一次生成重置）。
  const [groundingDegraded, setGroundingDegraded] = useState(false);
  useEffect(() => {
    return ipcBridge.learning.lessonGeneration.on((event) => {
      if (event.lesson_id && event.lesson_id !== lesson.id) return;
      if (event.phase === PHASE.grounding) {
        setGroundingDegraded(event.degraded === true);
      } else if (event.phase === PHASE.started) {
        // 新一次生成从零开始：上一轮的降级状态与计时表不残留。
        setGroundingDegraded(false);
        setGenStartedAt(Date.now());
        setGenElapsed(formatGrowthElapsed(0));
        setProgressEvent(event);
      } else if (TERMINAL_PHASES.has(event.phase)) {
        setProgressEvent(null);
        setGenStartedAt(null);
        setGenElapsed(null);
      } else if (
        event.phase === PHASE.plan ||
        event.phase === PHASE.section ||
        event.phase === PHASE.activities ||
        event.phase === PHASE.publishing ||
        event.phase === PHASE.round ||
        event.phase === PHASE.audit
      ) {
        setProgressEvent(event);
      }
    });
  }, [lesson.id]);
  // 单节重写：一次有界调用（确定性管线），返回的最新课时详情整体替换
  // 本地详情（sections 随之更新），无需整页刷新。feedback 为可选学习
  // 建议（ADR-0007），留空即同分布重生成。
  const rewriteSection = async (section: Section, feedback?: string) => {
    if (!modelChoice) {
      Message.warning(t('learning.form.modelPending'));
      return;
    }
    setsectionBusyKey(section.section_key);
    try {
      const updated = await learningApi.rewriteLessonSection(current.id, section.section_key, {
        provider_id: modelChoice?.provider_id,
        model: modelChoice?.model,
        feedback: feedback?.trim() ? feedback.trim() : undefined,
      });
      setDetailLesson(updated);
      Message.success(t('learning.sectionRewriteDone'));
      setRewriteDialogSection(null);
    } catch (rewriteError) {
      // o1：错误文案走 errorMessage 单源映射，原始报文不进人面。
      Message.error(errorMessage(t, rewriteError));
    } finally {
      setsectionBusyKey(null);
    }
  };
  // 手动编辑节正文（ADR-0007）：PUT body_md，返回的最新课时详情整体替换
  const editSectionBody = async (section: Section, bodyMd: string) => {
    setsectionBusyKey(section.section_key);
    try {
      const updated = await learningApi.updateLessonSectionBody(current.id, section.section_key, {
        body_md: bodyMd,
      });
      setDetailLesson(updated);
      Message.success(t('learning.sectionEditDone'));
      setEditDialogSection(null);
    } catch (editError) {
      // o1：错误文案走 errorMessage 单源映射，原始报文不进人面。
      Message.error(errorMessage(t, editError));
    } finally {
      setsectionBusyKey(null);
    }
  };
  // sq5 救济面：删题主入口（练习轮/题目卡管理位「删除本题」）。确认对话
  // 框照既有删除惯例（QuestionManager confirmDelete 同款形态：danger 主键
  // + 成功/失败回执；单题级不进危险区）；级联面（卡随题走、作答账本保留）
  // 在后端 service。成功后以返回的最新课时详情整体替换本地详情（rewrite
  // 同款一次调用收敛练习轮/收编面），onRefresh 让大纲与 due 徽标同步。
  const deleteActivity = (activity: Activity) => {
    Modal.confirm({
      title: t('learning.activityDeleteConfirmTitle'),
      content: t('learning.activityDeleteConfirmHint'),
      okButtonProps: { status: 'danger' },
      onOk: async () => {
        try {
          const updated = await learningApi.deleteLessonActivity(
            effectiveLesson.id,
            activity.id
          );
          setDetailLesson(updated);
          Message.success(t('learning.activityDeleteDone'));
          onRefresh();
        } catch (deleteError) {
          // o1：错误文案走 errorMessage 单源映射，原始报文不进人面。
          Message.error(errorMessage(t, deleteError));
        }
      },
    });
  };
  if (!lesson.generated) {
    return (
      <div className='flex flex-col gap-12px'>
        {lesson.purpose && (
          <Paragraph className='!mb-0 text-t-secondary'>{lesson.purpose}</Paragraph>
        )}
        {/* 声明面两行（absorb-8 z01）：出生即声明的 intent/scope，缺席（空串
            = 旧档）整行不渲染——purpose 条件渲染同款。 */}
        {lesson.intent && (
          <Paragraph className='!mb-0 text-t-secondary'>
            {t('learning.lessonIntentLine', { text: lesson.intent })}
          </Paragraph>
        )}
        {lesson.scope && (
          <Paragraph className='!mb-0 text-t-secondary'>
            {t('learning.lessonScopeLine', { text: lesson.scope })}
          </Paragraph>
        )}
        <div className='flex flex-wrap items-center gap-8px'>
          <Tag color={lessonStatusTagColors[lesson.status]}>{statusLabel(lesson.status, t)}</Tag>
          <Button
            type='primary'
            loading={busyId === lesson.id || externalBusy}
            onClick={() => onGenerate(lesson)}
          >
            {t('learning.generateLessonContent')}
          </Button>
          {progressText && <Text type='secondary'>{progressText}</Text>}
          {progressText && groundingDegraded && (
            <Text type='warning'>{t('learning.lessonGenSourceDegraded')}</Text>
          )}
        </div>
      </div>
    );
  }
  const current = effectiveLesson;
  // 生成内容用详情数据渲染(含节正文);追加练习/完成也基于它
  return (
    <div className='flex flex-col gap-14px'>
      <div className='flex flex-wrap items-center gap-8px'>
        <Tag color={lessonStatusTagColors[current.status]}>{statusLabel(current.status, t)}</Tag>
        <Text type='secondary'>
          {/* sf22 R-b：时长轻注与学习图节点行同键——「约 … 分钟（估）」如实
              披露估算本质，不再裸读数。 */}
          {t('learning.learningGraphNodeMinutes', { min: current.est })}
        </Text>
      </div>
      {/* 容量反馈卡（y07）：仅生成期自报超容时呈现；选择只留痕、不结算 */}
      <CapacityFeedbackCard lesson={current} />
      {current.source && (
        <LessonSourcePanel
          knowledgeBaseId={sourceKbId}
          source={current.source}
          sourceCount={current.sources?.length ?? 1}
        />
      )}
      {current.sections.length > 0 ? (
        <>
          <SectionedLessonBody
            lesson={current}
            busyId={busyId}
            attemptResults={attemptResults}
            onAttempt={onAttempt}
            onRewriteSection={(section) => void rewriteSection(section)}
            onSuggestRewriteSection={(section) => setRewriteDialogSection(section)}
            onEditSection={(section) => setEditDialogSection(section)}
            sectionBusyKey={sectionBusyKey}
            onDeleteActivity={deleteActivity}
          />
          {rewriteDialogSection && (
            <SectionRewriteDialog
              section={rewriteDialogSection}
              submitting={sectionBusyKey === rewriteDialogSection.section_key}
              onClose={() => setRewriteDialogSection(null)}
              onSubmit={(feedback) => rewriteSection(rewriteDialogSection, feedback)}
            />
          )}
          {editDialogSection && (
            <SectionEditDialog
              section={editDialogSection}
              submitting={sectionBusyKey === editDialogSection.section_key}
              onClose={() => setEditDialogSection(null)}
              onSubmit={(bodyMd) => editSectionBody(editDialogSection, bodyMd)}
            />
          )}
        </>
      ) : (
        <>
          {current.summary && <Markdown>{current.summary}</Markdown>}
          {current.activities.length > 0 && (
            <div className='flex flex-col gap-10px'>
              <div className='text-13px font-600 text-t-secondary'>
                {t('learning.activities')}
              </div>
              {current.activities.map((activity) => (
                <ActivityBlock
                  key={activity.id}
                  activity={activity}
                  disabled={busyId === activity.id}
                  loading={busyId === activity.id}
                  result={attemptResults[activity.id]}
                  initialResponse={attemptResults[activity.id]?.response}
                  onSubmit={onAttempt}
                  onDelete={deleteActivity}
                />
              ))}
            </div>
          )}
        </>
      )}
      {/* 完成是学习循环的终点动作：放在练习题之后，做完再标记——学习图
          工作区完成即推进到下一推荐节点，提前放置会诱导用户在练习未做时
          点完成而被跳走（普通课程完成后同样跳 next_lesson，一并受益） */}
      {current.status !== 'completed' && (
        <Button
          type='primary'
          className='self-start'
          loading={busyId === current.id}
          onClick={() => onProgress(current, 'completed')}
        >
          {t('learning.complete')}
        </Button>
      )}
      {/* 仅已生成课时可追加练习（手动创建或 AI 生成） */}
      <div className='rounded-10px border border-dashed border-[var(--color-border-2)] p-10px'>
        <Button
          type='text'
          className='flowy-icon-text-btn'
          icon={<IconPlus />}
          onClick={() => setAddQuestionOpen(true)}
        >
          {t('learning.lessonAddQuestion')}
        </Button>
      </div>
      {addQuestionOpen && (
        <LessonQuestionDialog
          lesson={current}
          onClose={() => setAddQuestionOpen(false)}
          onSaved={() => {
            setAddQuestionOpen(false);
            onRefresh();
          }}
        />
      )}
    </div>
  );
}
