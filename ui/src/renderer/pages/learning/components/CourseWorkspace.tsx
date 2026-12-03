import {
  Alert,
  Button,
  Card,
  Tag,
  Tooltip,
  Typography,
} from '@arco-design/web-react';
import { IconLeft, IconRight } from '@arco-design/web-react/icon';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import { ipcBridge } from '@/common';
import { AppMessage as Message } from '@/renderer/components/notifications';
import { learningApi } from '../api';
import { inFlightIdsWithPrefix } from '../learningInFlight';
import { PHASE, TERMINAL_PHASES } from '../phaseMeta';
import type {
  Activity,
  AttemptRecord,
  AttemptResult,
  CourseDetail,
  Lesson,
  LessonStatus,
  Section,
} from '../types';
import {
  lessonStatusTagColors,
  progressDenominator,
  progressPercent,
  progressReadoutText,
} from '../model';
import { ProgressReadout } from './ProgressReadout';
import { CourseSourceCoverageCard } from './CourseSourceCoverageCard';
import {
  contentColumnWidth,
  outlineWidthClass,
  readingPanelClass,
  STANDARD_LIST_MAX_WIDTH,
  STANDARD_READING_MAX_WIDTH,
  WIDE_READING_MAX_WIDTH,
} from '../layout';
import ContentWidthToggle, { useWideContentLayout } from './ContentWidthToggle';
import LearningModelSelector, { useLearningAutogenModel } from './LearningModelSelector';
import { LessonBlock } from './LessonStudy';
import { CourseSamplingLine } from './CourseSamplingLine';
import { QuizEntryCard } from './QuizEntryCard';
import { CourseArchivedBadge, CourseRenameButton } from './CourseCard';
import { coalesceInFlight, errorMessage, statusLabel } from '../utils';
import { overloadedBadgeCount } from '../capacityFeedback';

const { Title, Text, Paragraph } = Typography;

/** 终态帧后的注册表再核节拍与上限（与 LearningGraphWorkspace 同口径，ac1）：
 * 后端先广播终态帧、后写注册表终态行，紧随帧的那次快照可能仍读到在途，隔拍
 * 有限次再核直至确认出队。 */
const REGISTRY_SETTLE_DELAY_MS = 500;
const REGISTRY_SETTLE_RECHECKS = 3;

export function CourseWorkspace({
  detail,
  busyId,
  attemptResults,
  quizProgressToken,
  taskGateResyncToken = 0,
  onBack,
  onProgress,
  onAttempt,
  onGenerate,
  onStartQuiz,
  onRefresh,
}: {
  detail: CourseDetail;
  busyId: string | null;
  attemptResults: Record<string, AttemptRecord>;
  /** 测验进度刷新令牌（u2）：进页初值；会话结束回调后 index.tsx bump */
  quizProgressToken: number;
  /** 任务门重同步令牌（ac1 / sf4）：课时生成吃到 409 后 index.tsx bump，工作区
   * 据此重算注册表在途面（挂载期那一次与首值 0 合并，不重复请求）。缺省 0 =
   * 无重同步信号。 */
  taskGateResyncToken?: number;
  onBack: () => void;
  onProgress: (lesson: Lesson, status: LessonStatus) => void;
  onAttempt: (activity: Activity, response: unknown) => void;
  onGenerate: (lesson: Lesson, allLessons?: Lesson[]) => void;
  /** u3 接线位：打开测验会话容器（409 拒测时入口卡兜底 toast + 重拉） */
  onStartQuiz: () => void;
  onRefresh: () => void;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  // 反思题评分使用学习页统一的模型偏好，详情页内可直接切换
  const { choice: modelChoice, setChoice: setModelChoice } = useLearningAutogenModel();
  const { wide: wideContent } = useWideContentLayout();
  const { course } = detail;
  const flatLessons = useMemo(
    () => detail.modules.flatMap((module) => module.lessons),
    [detail.modules]
  );
  const flatLessonIds = useMemo(
    () => new Set(flatLessons.map((lesson) => lesson.id)),
    [flatLessons]
  );
  // 最新课时集合与刷新回调（ac1）：WS 终态订阅只随课程 id 建一次，帧到来时经
  // ref 过滤归属并触发最新 onRefresh，不因 detail 刷新重建订阅打断再核循环。
  const flatLessonIdsRef = useRef(flatLessonIds);
  flatLessonIdsRef.current = flatLessonIds;
  const onRefreshRef = useRef(onRefresh);
  onRefreshRef.current = onRefresh;

  // ── 课时在途恢复与终态重同步（ac1，与 LearningGraphWorkspace 对齐）──────
  // 组件卸载后本地 busyId 即丢：挂载、409 令牌 bump、WS 终态帧与 ws.reconnected
  // 统一经在途合并入口重读 generationTasks 注册表快照 ∪ 会话级 pending，切页往返
  // 自动承接转圈；收到 completed 且确认任务出队后触发 onRefresh() 翻新详情。
  const [registryBusyLessons, setRegistryBusyLessons] = useState<Set<string>>(() => new Set());
  const commitRegistryBusyRef = useRef<() => Promise<Set<string>>>(async () => new Set());
  const [refreshRegistryBusy] = useState(() =>
    coalesceInFlight((): Promise<Set<string>> => commitRegistryBusyRef.current())
  );
  const commitRegistryBusy = useCallback(async (): Promise<Set<string>> => {
    const courseId = course.id;
    const sessionLessons = inFlightIdsWithPrefix(`lesson:${courseId}:`);
    setRegistryBusyLessons(sessionLessons);
    try {
      const tasks = await learningApi.generationTasks();
      const settled = new Set([
        ...sessionLessons,
        ...tasks
          .filter(
            (task) =>
              task.course_id === courseId &&
              task.kind === 'lesson' &&
              task.node_id &&
              (task.state === 'running' || task.state === 'queued')
          )
          .map((task) => task.node_id as string),
      ]);
      setRegistryBusyLessons(settled);
      return settled;
    } catch {
      return sessionLessons;
    }
  }, [course.id]);
  commitRegistryBusyRef.current = commitRegistryBusy;

  useEffect(() => {
    void refreshRegistryBusy();
  }, [refreshRegistryBusy, taskGateResyncToken]);

  useEffect(() => {
    let disposed = false;
    const settleTimers = new Set<ReturnType<typeof setTimeout>>();
    const resyncLesson = async (lessonId: string, isCompleted: boolean): Promise<void> => {
      for (let check = 0; check <= REGISTRY_SETTLE_RECHECKS; check += 1) {
        if (check > 0) {
          await new Promise<void>((resolve) => {
            const timer = setTimeout(() => {
              settleTimers.delete(timer);
              resolve();
            }, REGISTRY_SETTLE_DELAY_MS);
            settleTimers.add(timer);
          });
          if (disposed) return;
        }
        const busyLessons = await refreshRegistryBusy();
        if (disposed) return;
        if (!busyLessons.has(lessonId)) {
          if (isCompleted) onRefreshRef.current();
          return;
        }
      }
    };
    const off = ipcBridge.learning.lessonGeneration.on((event) => {
      if (!TERMINAL_PHASES.has(event.phase)) return;
      const lessonId = event.lesson_id;
      if (lessonId === undefined || !flatLessonIdsRef.current.has(lessonId)) return;
      void resyncLesson(lessonId, event.phase === PHASE.completed);
    });
    const offReconnected = ipcBridge.conversation.reconnected.on(() => {
      void refreshRegistryBusy();
    });
    return () => {
      disposed = true;
      off();
      offReconnected();
      for (const timer of settleTimers) clearTimeout(timer);
      settleTimers.clear();
    };
  }, [course.id, refreshRegistryBusy]);
  // 左侧大纲与右侧课时标题共用的跨模块连续编号
  const lessonNumbers = useMemo(() => {
    const numbers = new Map<string, number>();
    flatLessons.forEach((lesson, index) => numbers.set(lesson.id, index + 1));
    return numbers;
  }, [flatLessons]);
  // f2 进度口径：分母剔除 skipped（可计课时 = total − skipped）；全跳 →
  // 分母 0 → percent 为 null，大纲头计数呈「—」且不渲染进度条。
  // pg4：文本分子与进度条同口径（settled_or_completed，后端在结算账本
  // 为空时回退 completed_lessons）。
  const denominator = progressDenominator(course);
  const percent = progressPercent(course.settled_or_completed, denominator);
  const recommendedLesson = useMemo(
    () => flatLessons.find((lesson) => lesson.id === detail.next_lesson_id) ?? null,
    [flatLessons, detail.next_lesson_id]
  );
  // 左侧大纲 + 右侧内容的主从布局：默认选中推荐课时
  const [selectedLessonId, setSelectedLessonId] = useState<string | null>(
    detail.next_lesson_id ?? flatLessons[0]?.id ?? null
  );
  // 完成课时或刷新后 next_lesson_id 变化时自动跟随；用户手动点选不被覆盖
  const lastRecommendedIdRef = useRef<string | null>(detail.next_lesson_id);
  useEffect(() => {
    if (detail.next_lesson_id && detail.next_lesson_id !== lastRecommendedIdRef.current) {
      lastRecommendedIdRef.current = detail.next_lesson_id;
      setSelectedLessonId(detail.next_lesson_id);
    }
  }, [detail.next_lesson_id]);
  // 选中的课时在前端数据里消失时（课程刷新后结构变化）回退到推荐/首个课时
  const selectedLesson = useMemo(
    () =>
      flatLessons.find((lesson) => lesson.id === selectedLessonId) ??
      flatLessons.find((lesson) => lesson.id === detail.next_lesson_id) ??
      flatLessons[0] ??
      null,
    [flatLessons, selectedLessonId, detail.next_lesson_id]
  );
  const selectedModule = useMemo(
    () =>
      selectedLesson
        ? (detail.modules.find((module) =>
            module.lessons.some((lesson) => lesson.id === selectedLesson.id)
          ) ?? null)
        : null,
    [detail.modules, selectedLesson]
  );
  const selectedFlatIndex = selectedLesson
    ? flatLessons.findIndex((lesson) => lesson.id === selectedLesson.id)
    : -1;
  const prevLesson = selectedFlatIndex > 0 ? flatLessons[selectedFlatIndex - 1] : null;
  const nextLesson =
    selectedFlatIndex >= 0 && selectedFlatIndex < flatLessons.length - 1
      ? flatLessons[selectedFlatIndex + 1]
      : null;
  return (
    <div className='app-page-shell w-full min-h-full box-border overflow-y-auto'>
      <div
        className={`mx-auto flex w-full flex-col gap-18px ${contentColumnWidth(wideContent, STANDARD_LIST_MAX_WIDTH)}`}
      >
        <div>
          <Button type='text' onClick={onBack}>
            {t('learning.back')}
          </Button>
          <div className='mt-8px flex flex-wrap items-start justify-between gap-16px'>
            <div className='min-w-0 flex-1'>
              {/* 课程标题默认即学习目标（t1）：目标被折叠/截断时，标题悬浮
                  显示完整目标文本，截断口径可见 */}
              <div className='flex items-center gap-8px'>
                {course.learning_goal && course.learning_goal !== course.title ? (
                  <Tooltip content={course.learning_goal}>
                    <Title heading={3} className='!m-0 cursor-help'>
                      {course.title}
                    </Title>
                  </Tooltip>
                ) : (
                  <Title heading={3} className='!m-0'>
                    {course.title}
                  </Title>
                )}
                {!course.enabled && <CourseArchivedBadge />}
              </div>
              <Paragraph className='!mb-0 !mt-6px text-t-secondary'>{course.description}</Paragraph>
            </div>
            {/* 打开课程详情即自动加入，无显式「加入课程」步骤 */}
            <div className='flex shrink-0 items-center gap-8px'>
              {!course.enabled && (
                <Button
                  size='small'
                  type='primary'
                  onClick={() => {
                    learningApi
                      .restoreCourse(course.id)
                      .then(() => {
                        Message.success(t('learning.courseRestoreDone'));
                        onRefresh();
                      })
                      .catch((actionError) => Message.error(errorMessage(t, actionError)));
                  }}
                >
                  {t('learning.courseRestore')}
                </Button>
              )}
              <CourseRenameButton course={course} onChanged={onRefresh} size='small' />
              <ContentWidthToggle />
              <LearningModelSelector
                choice={modelChoice}
                onChange={(choice) => void setModelChoice(choice)}
                size='small'
              />
            </div>
          </div>
        </div>

        {/* 复习与来源概览：课时进度条已移入左侧大纲栏 */}
        <div className='flex flex-wrap items-center gap-12px'>
          <Tag color={detail.due_review_count > 0 ? 'orange' : 'green'}>
            {t('learning.reviews')}: {detail.due_review_count}
          </Tag>
          {/* 容量聚合（y07）：课程内自报超容的课时数；0 = 零版面（内容级
              纯读计数，不暴露任何用户的选择） */}
          {overloadedBadgeCount(detail.overloaded_lessons) !== null && (
            <Tooltip content={t('learning.capacityOverloadedHint')}>
              <Tag color='orange'>
                {t('learning.capacityOverloadedCount', {
                  count: detail.overloaded_lessons,
                })}
              </Tag>
            </Tooltip>
          )}
          {course.source_kb_id && (
            <Button size='small' onClick={() => navigate(`/knowledge/${course.source_kb_id}`)}>
              {t('learning.source')}
            </Button>
          )}
          {/* 多知识库（t4）：来源披露——课程由哪几个库生成（首个 = 主来源，
              「知识来源」按钮指向它）；单库/旧课程不展示（采样披露无逐库条目）。
              分隔符随语言（zh-CN 顿号 / en-US 逗号），不写死中文标点。 */}
          {(course.sampling?.bases.length ?? 0) > 0 && (
            <Text type='secondary' className='text-12px'>
              {t('learning.courseSources', {
                names:
                  course.sampling?.bases
                    .map((base) => base.name)
                    .join(t('learning.listSeparator')) ?? '',
              })}
            </Text>
          )}
          {/* 采样披露（t2）：已采/总数 + 连贯补入 + 低分未采（悬浮看示例）；
              目标与库无交集时如实呈现退回默认顺序，不冒充按目标采样 */}
          {course.sampling && (
            <Tooltip
              content={
                <div className='flex flex-col gap-4px'>
                  <span>{t('learning.samplingTitle')}</span>
                  <span>
                    {course.sampling.goal_fallback
                      ? t('learning.samplingTooltipFallback')
                      : course.sampling.low_score_files > 0
                        ? t('learning.samplingTooltip')
                        : t('learning.samplingTooltipEmpty')}
                  </span>
                  {!course.sampling.goal_fallback && course.sampling.low_score_examples.length > 0 && (
                    <span className='text-12px'>
                      {course.sampling.low_score_examples.join(t('learning.listSeparator'))}
                      {course.sampling.low_score_files > course.sampling.low_score_examples.length
                        ? ' …'
                        : ''}
                    </span>
                  )}
                </div>
              }
            >
              <CourseSamplingLine sampling={course.sampling} className='cursor-help' />
            </Tooltip>
          )}
        </div>

        {/* 来源覆盖卡（t5）：来源计划快照的完整披露——topic 覆盖、mixed
            部分进入、跳过/不确定/兜底与文件级诊断。旧课程/描述流列上
            NULL 时组件自渲染 null（不显示空卡）；未知版本显式「不可用」。 */}
        <CourseSourceCoverageCard
          sourcePlan={course.source_plan}
          detail={detail.source_plan_detail}
        />

        {recommendedLesson && (
          <Card>
            <div className='flex flex-wrap items-center justify-between gap-12px'>
              <div>
                <div className='font-600'>{t('learning.recommendedNext')}</div>
                <Text type='secondary'>
                  {recommendedLesson.title} · {t('learning.recommendationReason')}
                </Text>
              </div>
              <Button type='primary' onClick={() => setSelectedLessonId(recommendedLesson.id)}>
                {t('learning.goToLesson')}
              </Button>
            </div>
          </Card>
        )}
        {/* 测验入口卡（u2）：N/K 读数 + 开测按钮，固定在推荐课时卡之后
            （积累循环优先、检测次之，不随 due 摆位）。归档（enabled=0）
            课程不渲染也不拉读数——跟随课程存在性语义；删除课程（墓碑）
            详情页本就不挂载工作区。刷新时机：进页 + 会话结束令牌 bump，
            不轮询（读数非门禁）。 */}
        {course.enabled && (
          <QuizEntryCard
            courseId={course.id}
            refreshToken={quizProgressToken}
            onStartQuiz={onStartQuiz}
          />
        )}
        {/* 左侧独立大纲 + 右侧仅显示当前选中课时内容 */}
        <div className='flex flex-col gap-18px lg:flex-row lg:items-start'>
          <aside
            className={`flex w-full shrink-0 flex-col rd-10px border border-solid border-[var(--color-border-2)] p-12px lg:sticky lg:top-16px lg:max-h-[calc(100vh-160px)] lg:overflow-y-auto ${outlineWidthClass(wideContent)}`}
          >
            <div className='mb-8px flex items-baseline justify-between gap-8px'>
              <span className='font-600'>{t('learning.outline')}</span>
              <span className='text-12px text-t-tertiary'>
                {progressReadoutText(course.settled_or_completed, denominator)}
              </span>
            </div>
            <ProgressReadout percent={percent} />
            {detail.modules.map((module) => {
              const completedCount = module.lessons.filter(
                (lesson) => lesson.status === 'completed'
              ).length;
              return (
                <div key={module.id} className='mt-12px flex flex-col gap-2px'>
                  <div className='flex items-center justify-between gap-6px'>
                    <span className='min-w-0 truncate text-12px font-600 text-t-secondary'>
                      {module.position + 1}. {module.title}
                    </span>
                    <span className='shrink-0 text-11px text-t-tertiary'>
                      {completedCount}/{module.lessons.length}
                    </span>
                  </div>
                  {module.lessons.map((lesson) => {
                    const isSelected = selectedLesson?.id === lesson.id;
                    const isRecommended = detail.next_lesson_id === lesson.id;
                    return (
                      <button
                        key={lesson.id}
                        type='button'
                        onClick={() => setSelectedLessonId(lesson.id)}
                        className={`flex w-full cursor-pointer items-center gap-6px border-none rd-6px px-6px py-6px text-left font-inherit text-13px leading-20px transition-colors ${
                          isSelected
                            ? 'bg-primary-1 font-500 text-primary-6'
                            : 'bg-transparent text-t-primary hover:bg-fill-2'
                        }`}
                      >
                        <span className='w-18px shrink-0 text-right text-12px text-t-tertiary'>
                          {lessonNumbers.get(lesson.id)}
                        </span>
                        <span className='min-w-0 flex-1 truncate'>{lesson.title}</span>
                        {isRecommended && !isSelected && (
                          <Tooltip content={t('learning.recommendedNext')}>
                            <span
                              className='size-6px shrink-0 rd-full bg-primary-6'
                              aria-hidden='true'
                            />
                          </Tooltip>
                        )}
                        <Tag size='small' color={lessonStatusTagColors[lesson.status]} className='!mr-0 shrink-0'>
                          {statusLabel(lesson.status, t)}
                        </Tag>
                      </button>
                    );
                  })}
                </div>
              );
            })}
          </aside>

          {/* 正文可读性：行宽按连续阅读标准限宽居中——标准布局 760px（≈47 汉字/行），
              满宽布局放宽到 1040px（≈65 汉字/行）。满宽布局下多出来的余宽由外层
              边框面板承担，而不是继续拉长文字行：页面左右看不出大片留白，同时
              长文不跳行。Markdown 正文不传字号 props——ShadowView 以
              `* { font-size/line-height }` 钉死 shadow 内排版（默认 16px/28px 阅读档），
              外层 className 穿透无效，且显式传值会切到紧凑段距的消息档，反而更差 */}
          <div className={readingPanelClass(wideContent)}>
            <section
              className={`mx-auto flex w-full min-w-0 flex-col gap-14px ${
                wideContent ? WIDE_READING_MAX_WIDTH : STANDARD_READING_MAX_WIDTH
              }`}
            >
              {selectedLesson && (
                <>
                  <div>
                    {selectedModule && (
                      <Text type='secondary' className='text-12px'>
                        {t('learning.lessons')} · {selectedModule.position + 1}. {selectedModule.title}
                      </Text>
                    )}
                    <Title heading={4} className='!m-0 !mt-2px'>
                      {lessonNumbers.get(selectedLesson.id)}. {selectedLesson.title}
                    </Title>
                  </div>
                  <LessonBlock
                    lesson={selectedLesson}
                    sourceKbId={course.source_kb_id}
                    busyId={busyId}
                    externalBusy={registryBusyLessons.has(selectedLesson.id)}
                    attemptResults={attemptResults}
                    onProgress={onProgress}
                    onAttempt={onAttempt}
                    onGenerate={(target) => onGenerate(target, flatLessons)}
                    onRefresh={onRefresh}
                  />
                  <div className='flex items-center justify-between gap-12px'>
                    <Button
                      disabled={!prevLesson}
                      onClick={() => prevLesson && setSelectedLessonId(prevLesson.id)}
                    >
                      <span className='flex items-center gap-4px'>
                        <IconLeft />
                        {t('learning.prevLesson')}
                      </span>
                    </Button>
                    <Button
                      disabled={!nextLesson}
                      onClick={() => nextLesson && setSelectedLessonId(nextLesson.id)}
                    >
                      <span className='flex items-center gap-4px'>
                        {t('learning.nextLesson')}
                        <IconRight />
                      </span>
                    </Button>
                  </div>
                </>
              )}
            </section>
          </div>
        </div>
      </div>
    </div>
  );
}

