import { Button, Modal, Progress, Spin, Tag, Typography } from '@arco-design/web-react';
import { InlineMarkdown } from '@renderer/components/Markdown';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type {
  QuizGradeFeedback,
  QuizRoundNodeReport,
  QuizRoundQuestionView,
  QuizRoundReport,
} from '../types';
import { useQuizSession } from '../hooks/useQuizSession';
import { ActivityInput } from './ActivityInput';
import { answerText } from './reviewAnswerText';
import { SectionBoundary } from './SectionBoundary';

const { Text, Title } = Typography;

/** 有作答稿（与 ReviewCard 同口径）：字符串去空白判空，0/false/[] 等合法
 *  作答不误伤。QuizCard 的提交门与容器的关闭确认判据（sf1 R-d）共用。 */
const hasResponseValue = (response: unknown): boolean =>
  typeof response === 'string' ? response.trim().length > 0 : response !== undefined;

/** 测验会话单题卡（u3 R2/R3，骨架照 ReviewCard 形态）。props 自足、显式
 * 传入（渲染测试同 ReviewSession.stem.render.test 直接装配）；容器
 * [`QuizSession`] 负责状态机接线。题面只渲染 QuestionView 字段（R4）：判底
 * 答案/解析/证据只随 feedback（判分后随响应下发）在本卡反馈面板出现。 */
export function QuizCard({
  question,
  index,
  total,
  response,
  feedback,
  busy,
  onResponse,
  onSubmit,
  onNext,
}: {
  question: QuizRoundQuestionView;
  index: number;
  total: number;
  response: unknown;
  /** 判分反馈（R4 持答案）：null = 作答相；非 null = 反馈相，作答禁用 */
  feedback: QuizGradeFeedback | null;
  busy: boolean;
  onResponse: (value: unknown) => void;
  onSubmit: () => void;
  onNext: () => void;
}) {
  const { t } = useTranslation();
  const hasResponse = hasResponseValue(response);
  const grading = feedback !== null;
  const answerTextValue = feedback === null ? '' : answerText(feedback.answer, question.kind, question.options, t);
  return (
    <div className='flex flex-col gap-12px'>
      <div className='flex items-center gap-12px'>
        <span className='shrink-0 rounded-full bg-[color-mix(in_srgb,rgb(var(--primary-6))_12%,transparent)] px-12px py-2px text-13px font-600 text-primary-6'>
          {Math.min(index + 1, total)} / {total}
        </span>
        <div className='flex-1'>
          <Progress
            percent={Math.round((Math.min(index, total) / total) * 100)}
            showText={false}
            size='small'
            className='!my-0'
          />
        </div>
      </div>
      <div className='rounded-10px border border-solid border-[var(--color-border-2)] p-14px'>
        <div className='mb-12px flex flex-wrap items-center gap-x-6px gap-y-4px text-12px'>
          {/* 题源节点标注：跨节点交错序由后端弱先序给出，UI 不重排、只呈现归属 */}
          <Tag size='small' color='arcoblue'>
            {t('learning.quizSourceNodeTag', { node: question.node_name })}
          </Tag>
          {/* difficulty 档位 1-3 可选呈现；None = 未铸值，不占位 */}
          {typeof question.difficulty === 'number' && (
            <Tag size='small' color='gray'>
              {t('learning.questionDifficulty')} {question.difficulty}
            </Tag>
          )}
        </div>
        {/* 题干走内联渲染管线（题面契约允许 $…$ 与内联 markdown，复习/课时同通道） */}
        <div className='mb-12px text-16px font-500 leading-relaxed text-t-primary'>
          <InlineMarkdown text={question.prompt} />
        </div>
        <ActivityInput
          kind={question.kind}
          options={question.options}
          matches={question.matches}
          value={response}
          disabled={grading || busy}
          onChange={onResponse}
        />
        {feedback === null && (
          <div className='mt-12px'>
            <Button
              type='primary'
              size='small'
              disabled={!hasResponse || busy}
              loading={busy}
              onClick={onSubmit}
            >
              {t('learning.reviewSubmitAnswer')}
            </Button>
          </div>
        )}
        {feedback !== null && (
          <div
            className={`mt-12px flex flex-col gap-8px rounded-10px border border-solid p-14px ${
              feedback.correct
                ? 'border-[var(--color-success-light-3)] bg-[var(--color-success-light-1)]'
                : 'border-[var(--color-danger-light-3)] bg-[var(--color-danger-light-1)]'
            }`}
          >
            <Text type={feedback.correct ? 'success' : 'error'} className='font-500'>
              {feedback.correct
                ? t('learning.quizFeedbackCorrect')
                : t('learning.quizFeedbackIncorrect')}
            </Text>
            {/* 判底揭示：答案形状随题型，answerText 按 kind 分派可读化（零空串吞答案） */}
            {answerTextValue !== '' && (
              <Text type='secondary'>
                {t('learning.quizAnswerLabel')}:{' '}
                <InlineMarkdown text={answerTextValue} />
              </Text>
            )}
            {feedback.explanation !== '' && (
              <div className='flex flex-col gap-4px text-13px text-t-secondary'>
                <Text type='secondary' className='text-13px font-500'>
                  {t('learning.quizExplanationLabel')}
                </Text>
                <InlineMarkdown text={feedback.explanation} />
              </div>
            )}
            {feedback.evidence && (
              <div className='flex flex-col gap-4px text-13px text-t-secondary'>
                <Text type='secondary' className='text-13px font-500'>
                  {t('learning.quizEvidenceLabel')}
                </Text>
                <InlineMarkdown text={feedback.evidence} />
              </div>
            )}
            <Button type='primary' size='small' className='self-start' onClick={onNext}>
              {t('learning.quizNext')}
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}

// ── u4 结算报告（R1 逐节点对账 + R2 分级） ────────────────────────────────

/** 分级阈值镜像 settle.rs `QUIZ_EXCELLENT_RATIO`/`QUIZ_PASS_RATIO`/
 *  `QUIZ_HALF_RATIO`（0.9/0.6/0.3），单源勿改——前端不自定阈值（map 契约：
 *  前端只镜像呈现）。u5 R5：export 供测试钉值防漂移（与注释双保险）。 */
export const QUIZ_EXCELLENT_RATIO = 0.9;
export const QUIZ_PASS_RATIO = 0.6;
export const QUIZ_HALF_RATIO = 0.3;

/** 分级档位（R2）：前三档照票面镜像 settle.rs；`low` = settle.rs else 分支
 *  （< 0.3 四分之一额）的如实呈现——不把 quarter 档说成 half。 */
export type QuizReportGrade = 'excellent' | 'pass' | 'half' | 'low';

/** R2 分级判定：准确率 = Σcorrect / Σanswered，阈值镜像 settle.rs（注释单
 *  源勿改）。零作答是契约外形态（settle.rs settle_quiz 对 answered ≤ 0 fail
 *  loud），返回 null 不呈现分级。 */
export function quizReportGrade(correct: number, answered: number): QuizReportGrade | null {
  if (answered <= 0) return null;
  const accuracy = correct / answered;
  if (accuracy >= QUIZ_EXCELLENT_RATIO) return 'excellent';
  if (accuracy >= QUIZ_PASS_RATIO) return 'pass';
  if (accuracy >= QUIZ_HALF_RATIO) return 'half';
  return 'low';
}

/** R2 全卷口径：准确率的分子分母 = Σcovered（逐节点对账行聚合，与后端逐
 *  节点结算同源）。 */
export function quizReportScore(covered: QuizRoundNodeReport[]): {
  answered: number;
  correct: number;
} {
  let answered = 0;
  let correct = 0;
  for (const node of covered) {
    answered += node.answered;
    correct += node.correct;
  }
  return { answered, correct };
}

/** u9 R3 薄弱集提取：covered[] 逐节点 correct/answered 映射 quizReportGrade
 *  ≤ half（half/low 两档）的 node_id 集合，按对账行顺序去重保序。零作答行
 *  grade = null（契约外形态），不计入薄弱集——提取只认真实分级。 */
export function quizWeakNodeIds(covered: QuizRoundNodeReport[]): string[] {
  const weak: string[] = [];
  for (const node of covered) {
    const grade = quizReportGrade(node.correct, node.answered);
    if ((grade === 'half' || grade === 'low') && !weak.includes(node.node_id)) {
      weak.push(node.node_id);
    }
  }
  return weak;
}

/** 三档分级文案（u1 词典已备）+ low 兜底档（u4 对称追加），键面静态可查
 *  （i18n 提取器友好），档位 → 文案单映射。 */
const gradeLabel: Record<QuizReportGrade, string> = {
  excellent: 'learning.quizGradeExcellent',
  pass: 'learning.quizGradePass',
  half: 'learning.quizGradeHalf',
  low: 'learning.quizGradeLow',
};
const gradeHint: Record<QuizReportGrade, string> = {
  excellent: 'learning.quizGradeExcellentHint',
  pass: 'learning.quizGradePassHint',
  half: 'learning.quizGradeHalfHint',
  low: 'learning.quizGradeLowHint',
};

/** 结算报告卡（u4 R1/R2）：总净入账（折叠不计薪已扣，后端 Σ 原样）+ 逐节
 *  点对账行（node_name / answered / correct / earned_xp——折叠节点
 *  earned_xp=null 呈「同日已结算 · 不计薪」，绝不渲染 0 或空）+ 三档分级
 *  文案与口语化语境句。逐题校准点 `questions[]` 本票不呈现（已落盘喂校准
 *  面，R3 裁决见票面 Resolution）。props 自足显式传入（渲染测试直接装配，
 *  QuizCard 同纪律）；「完成」按钮经 onFinish 触发控制器 finish →
 *  onFinished（集成侧刷新 N/K 归零读数并卸载会话）。u9 R3：对账行之后、
 *  完成钮之前——薄弱集非空时呈「开始薄弱复习」CTA（quizWeakNodeIds 提取，
 *  经 onStartWeakReview 开节点集 scoped 复习会话；集成侧裁决先关检测
 *  Modal 再开复习 Modal，见 index.tsx 接线注释）。 */
export function QuizReport({
  report,
  onFinish,
  onStartWeakReview,
}: {
  report: QuizRoundReport;
  onFinish: () => void;
  /** u9 R3：薄弱集复习入口（可选——静态渲染测试可不传）。 */
  onStartWeakReview?: (nodeIds: string[]) => void;
}) {
  const { t } = useTranslation();
  const { answered, correct } = quizReportScore(report.covered);
  const grade = quizReportGrade(correct, answered);
  const weakNodeIds = quizWeakNodeIds(report.covered);
  return (
    <div className='flex flex-col gap-12px py-8px'>
      <div className='flex flex-wrap items-center gap-x-14px gap-y-4px'>
        <Title heading={6} className='!m-0'>
          {t('learning.quizReportHeading')}
        </Title>
        <Text className='text-18px font-600 text-t-primary'>
          {t('learning.quizReportTotalXp', { xp: report.earned_xp })}
        </Text>
        {answered > 0 && (
          <Text type='secondary' className='text-13px'>
            {t('learning.quizReportAccuracy', { percent: Math.round((correct / answered) * 100) })}
          </Text>
        )}
      </div>
      {grade !== null && (
        <div className='flex flex-col gap-4px rounded-10px border border-solid border-[var(--color-border-2)] p-12px'>
          <div className='flex items-center gap-8px'>
            <Tag
              size='small'
              color={grade === 'excellent' || grade === 'pass' ? 'green' : grade === 'half' ? 'orange' : 'red'}
            >
              {t(gradeLabel[grade])}
            </Tag>
            <Text type='secondary' className='text-12px'>
              {t(gradeHint[grade])}
            </Text>
          </div>
        </div>
      )}
      <div className='flex flex-col gap-6px'>
        {report.covered.map((node) => (
          <div
            key={node.node_id}
            className='flex flex-wrap items-center gap-x-8px gap-y-2px rounded-8px bg-[var(--color-fill-2)] px-10px py-6px text-13px'
          >
            <span className='font-500 text-t-primary'>{node.node_name}</span>
            <span className='text-t-secondary'>
              {t('learning.quizReportRowScore', {
                answered: node.answered,
                correct: node.correct,
              })}
            </span>
            <span className='ml-auto'>
              {node.earned_xp === null ? (
                // 折叠节点：同日已结算不计薪——如实呈现整句，绝不渲染 0 或空
                <Text type='secondary' className='text-12px'>
                  {t('learning.quizFoldedNoXp')}
                </Text>
              ) : (
                <Text className='font-500 text-t-primary'>
                  {t('learning.quizReportRowXp', { xp: node.earned_xp })}
                </Text>
              )}
            </span>
          </div>
        ))}
      </div>
      {/* u9 R3 报告尾部 CTA：薄弱集非空才渲染——行动语义与软闸条同源
          （复习队列真实推进才能改记忆），进同一套 scoped 复习会话。 */}
      {weakNodeIds.length > 0 && onStartWeakReview && (
        <Button
          type='primary'
          size='small'
          className='self-start'
          onClick={() => onStartWeakReview(weakNodeIds)}
        >
          {t('learning.quizWeakReviewStart')}
        </Button>
      )}
      <Button type='primary' size='small' className='self-start' onClick={onFinish}>
        {t('learning.quizReportFinish')}
      </Button>
    </div>
  );
}

export interface QuizSessionProps {
  courseId: string;
  /** 会话结束回调（u4：报告相「完成」按钮触发）：携带全卷报告。集成侧据此
   * 清位 + bump quizProgressToken 刷新 N/K 归零读数并卸载本组件；N/K 读数
   * 在会话内不刷新（R6，会话内零 progress）。 */
  onFinished: (report: QuizRoundReport) => void;
  /** u5 R2：会话内 start 409（due 门竞态）的进度刷新通道——集成侧 bump
   * quizProgressToken 让入口卡重拉 N/K（与 onFinished 同款令牌）。 */
  onConflict?: () => void;
  /** 用户中途关闭会话：组卷在途（关闭即弃权）、无作答、已交卷的 report 相
   * （放弃报告视图零刷新）都是直接关——已结算回合不回滚（后端无取消端点，
   * abandoned 语义由下次 start supersede 收口），集成侧据此卸载本组件。有未
   * 交卷作答时先经容器内确认（sf1 R-d），确认后才走到这里。u5 R2：start 409
   * 后控制器经 onRequestClose 复用本回调关闭会话（关闭语义单出口）。 */
  onClose: () => void;
  /** u9 R3：报告相「开始薄弱复习」CTA（薄弱集 = quizWeakNodeIds(covered)，
   * 分级 ≤ half 的 node_id 集合）。挂载形态裁决（票面授权）：集成侧先关
   * 检测 Modal 再开复习 Modal、不叠加——双全宽 Modal 叠加是双层遮罩
   * （关闭次序/视觉重），且报告相回合已结算完毕，关闭零损失；与 quiz
   * 容器「容器互斥，不可能双开」既有纪律同构（index.tsx 接线注释）。 */
  onStartWeakReview?: (nodeIds: string[]) => void;
}

/** 测验会话容器（u3 R1 + u4 报告相 + u5 边界门）：挂载即 quizStart
 * （useQuizSession 开测），回合态机 `{ round, index, answers, feedback,
 * report }` 全在 hook；本组件只做 Modal 壳与相分流——complete 成功进报告
 * 相（结算报告在容器内呈现），「完成」按钮才触发 onFinished（u4 R4 收口
 * 链路）。u5：loading 相呈现组卷等待文案（R1）；409（R2）与异常回合
 * （R3）的分流在控制器，容器只透传 onConflict/onRequestClose。挂载接线由
 * 集成收口（u2 独立票）——本组件不自触发开测以外的入口。
 * 出口（sf1，取代 u3 时期「在途请求期不关窗、关闭即弃」的口径）：组卷在途
 * 可关（R-a，关闭即弃权）；有未交卷作答先确认（R-d，叉号与 ESC 同入口），
 * 无作答与已交卷的 report 相直接关；有未交卷作答期间挂 beforeunload。 */
export function QuizSession({
  courseId,
  onFinished,
  onConflict,
  onClose,
  onStartWeakReview,
}: QuizSessionProps) {
  const { t } = useTranslation();
  const { state, start, grade, next, complete, finish, close } = useQuizSession({
    courseId,
    onFinished,
    onConflict,
    onRequestClose: onClose,
  });
  const [response, setResponse] = useState<unknown>();
  const current = state.round?.questions[state.index] ?? null;
  // useEffect必要性：换题即弃上题作答稿（反馈推进与作答禁用由控制器状态机管理）
  useEffect(() => {
    setResponse(undefined);
  }, [current?.activity_id]);
  // 未交卷的作答（sf1 R-d 判据，按相限定）：只看作答 / 判分 / 待交卷三相。
  // 判据是「收集器里有题」或「当前题填了草稿」——第一题填了未判分时收集器
  // 还是空的，只看收集器会静默丢草稿。report 相的 index 与收集器都还在
  // （finish 不复位），但回合已结算、关闭零损失，不算未交卷。
  const unsavedWork =
    (state.phase === 'answering' || state.phase === 'graded' || state.phase === 'ready') &&
    (Object.keys(state.answers).length > 0 || hasResponseValue(response));
  // 离场护栏（sf1 R-d）：有未交卷作答时拦 beforeunload，由宿主弹原生确认
  // （刷新 / 关标签 / 外跳）。覆盖面有限，不宣称兜住全部离场路径：路由是
  // HashRouter，用不了 useBlocker——站内后退丢作答拦不住；桌面宿主关窗走
  // ipcBridge.windowControls.close，是否触发 beforeunload 未经验证（倾向不
  // 触发）。仓内先例：videoCanvas canvas-director-workbench。
  // useEffect必要性：护栏随「是否有未交卷作答」挂卸。
  useEffect(() => {
    if (!unsavedWork) return;
    const guard = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = '';
    };
    window.addEventListener('beforeunload', guard);
    return () => window.removeEventListener('beforeunload', guard);
  }, [unsavedWork]);
  // 关闭门（sf1 R-a，取代原「在途请求期不关窗」）：start 在途（loading 相 +
  // busy）可关——组卷是最多 15 节点串行的变式 LLM 调用，关闭即弃权，迟到的
  // quizStart 回包由控制器的轮次纪元守卫静默丢弃；判分/结算请求面保持单飞、
  // 在途不可关（ReviewSession busyId 同款纪律）。
  // 关闭确认（sf1 R-d）：有未交卷作答先确认（叉号与 ESC 同走本入口）；无
  // 作答、组卷 / 错误相、已交卷的 report 相直接关。
  const cancel = () => {
    if (state.busy && state.phase !== 'loading') return;
    const discard = () => {
      close();
      onClose();
    };
    if (!unsavedWork) {
      discard();
      return;
    }
    Modal.confirm({
      title: t('learning.quizAbandonConfirmTitle'),
      content: t('learning.quizAbandonConfirmContent'),
      okText: t('learning.quizAbandonConfirmOk'),
      cancelText: t('common.cancel'),
      okButtonProps: { status: 'danger' },
      onOk: discard,
    });
  };
  return (
    <Modal
      title={t('learning.quizSessionTitle')}
      visible
      footer={null}
      style={{ width: 780 }}
      maskClosable={false}
      onCancel={cancel}
    >
      {state.phase === 'loading' && (
        <div className='flex items-center justify-center gap-12px py-32px'>
          {/* 开测慢路径 = 变式链 LLM 调用，诚实呈现加载态（api.ts 注释口径）；
           * u5 R1：等待文案注明「正在组卷」 */}
          <Spin />
          <Text type='secondary'>{t('learning.quizPreparing')}</Text>
        </div>
      )}
      {state.phase === 'error' && (
        <div className='flex flex-col items-center gap-12px py-32px'>
          <Text type='secondary'>{t('learning.quizLoadFailed')}</Text>
          {/* 409/网络等失败语义由 errorMessage 单源映射（后端原文不上屏） */}
          {state.error && (
            <Text type='secondary' className='text-12px'>
              {state.error}
            </Text>
          )}
          <div className='flex gap-8px'>
            <Button type='primary' size='small' onClick={() => void start()}>
              {t('learning.quizRetry')}
            </Button>
            <Button size='small' onClick={cancel}>
              {t('learning.reviewSessionClose')}
            </Button>
          </div>
        </div>
      )}
      {(state.phase === 'answering' || state.phase === 'graded') &&
        state.round !== null &&
        current !== null && (
        // 段级边界（sf6 R-b / R9）：只包表现层——作答草稿（response）在容器
        // state、answers 在控制器，卡崩溃降级不丢已答内容；resetKey 按题
        // 换代（activity_id），换题自动重挂新卡不带着旧错误。
        <SectionBoundary resetKey={current.activity_id ?? undefined}>
          <QuizCard
            question={current}
            index={state.index}
            total={state.round.questions.length}
            response={response}
            feedback={state.feedback}
            busy={state.busy}
            onResponse={setResponse}
            onSubmit={() => void grade(response)}
            onNext={next}
          />
        </SectionBoundary>
      )}
      {state.phase === 'ready' && state.round !== null && (
        <div className='flex flex-col items-center gap-14px py-32px'>
          <Text type='secondary'>
            {t('learning.quizReadyToSettle', { count: state.round.questions.length })}
          </Text>
          {/* R5：能进 ready 即全卷收集完整（控制器前置校验），按钮不需要再设门 */}
          <Button type='primary' loading={state.busy} onClick={() => void complete()}>
            {t('learning.quizCompleteButton')}
          </Button>
        </div>
      )}
      {state.phase === 'report' && state.report !== null && (
        // u4 R1/R4：全卷报告在容器内呈现（总净入账 + 逐节点对账 + 分级），
        // 「完成」才触发 onFinished（集成侧刷新 N/K 并卸载）；u9 R3：薄弱
        // 集非空时对账行后多一枚「开始薄弱复习」CTA（透传集成侧回调）。
        // 段级边界（sf6 R-b / R9）：报告是表现层，回合已结算（数据在控制
        // 器/后端），渲染崩溃降级零损失。
        <SectionBoundary>
          <QuizReport report={state.report} onFinish={finish} onStartWeakReview={onStartWeakReview} />
        </SectionBoundary>
      )}
      {state.phase === 'completed' && (
        // finish 已交报告（onFinished 触发），集成侧随即卸载；此帧为兜底空态
        <div className='flex items-center justify-center py-32px'>
          <Spin />
        </div>
      )}
    </Modal>
  );
}
