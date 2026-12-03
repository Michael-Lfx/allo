import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useNavigate, useParams } from 'react-router-dom';
import { useTranslation } from 'react-i18next';
import { Button, Empty, Input, Modal, Result, Spin, Tabs, Tag, Typography } from '@arco-design/web-react';
import { AppMessage as Message } from '@/renderer/components/notifications';
import { ipcBridge } from '@/common';
import { useConfig } from '@/renderer/hooks/config/useConfig';
import { learningApi } from './api';
import ContentWidthToggle, { useWideContentLayout } from './components/ContentWidthToggle';
import { CourseCard, CourseDeleteDialog } from './components/CourseCard';import { CourseGenerationPill } from './components/CourseGenerationPill';
import { CourseWorkspace } from './components/CourseWorkspace';
import LearningModelSelector, { useLearningAutogenModel } from './components/LearningModelSelector';
import { QuizSession } from './components/QuizSession';
import { QuizOverviewBanner } from './components/QuizOverviewBanner';
import { ReviewBanner } from './components/ReviewBanner';
import { SectionBoundary } from './components/SectionBoundary';
import { EMPTY_PACK, ORPHAN_COURSE_FILTER, REVIEW_BANNER_EXPANDED_KEY, REVIEW_FILTERS_STORAGE_KEY } from './constants';
import { restoredTaskTopic } from './coursePlan';
import { useCheckinStatus } from './hooks/useCheckinStatus';
import { useCourseCreation } from './hooks/useCourseCreation';
import { useCourseLearning } from './hooks/useCourseLearning';
import { useReviewSession } from './hooks/useReviewSession';
import { contentColumnWidth, STANDARD_LIST_MAX_WIDTH } from './layout';
import { structureCardLine, structurePillSpec, useStructurePillWatch } from './structurePillWatch';
import type { StructurePillSpec } from './structurePillWatch';
import type { CourseDetail, CourseSummary, DueReview, Lesson, LessonStatus, QuestionEntry } from './types';
import { coalesceInFlight, errorMessage, knowledgeBaseNames, loadStoredReviewFilters } from './utils';

const { Title, Text, Paragraph } = Typography;

// 页内重型组件按需加载：题目/任务表格
// 与复习/创建/标签弹窗仅在对应 Tab 或操作打开时才下载执行。路由级 lazy
// 只拆到整页，这里进一步把非首屏组件拆成独立 chunk，学习页首屏只加载
// 课程卡片、复习横幅与模型选择器等核心模块，达到秒开。
const LearningGraphWorkspace = lazy(() =>
  import('./components/LearningGraphWorkspace')
);
const QuestionManager = lazy(() =>
  import('./components/QuestionManager').then((m) => ({ default: m.QuestionManager }))
);
const ReviewSessionModal = lazy(() =>
  import('./components/ReviewSession').then((m) => ({ default: m.ReviewSessionModal }))
);
const CreateCourseDialog = lazy(() =>
  import('./components/CreateCourseDialog').then((m) => ({ default: m.CreateCourseDialog }))
);
const TagEditorModal = lazy(() =>
  import('./components/TagEditorModal').then((m) => ({ default: m.TagEditorModal }))
);

/** 图课程流 Pill 分流（v3，F2 哨兵收敛）：`phase` 显式两相取代
 * undefined/null 双哨兵。'legacy' = 不在图课程流（v2 描述流/知识库流的
 * 既有状态词典 Pill，零变化）；'structure' = 图课程流接管，`spec` 为
 * null 即退场（落库/注册表清空——完成真话在工作区徽章/摘要行与卡片）。 */
type GraphPillFacet =
  | { phase: 'legacy' }
  | { phase: 'structure'; spec: StructurePillSpec | null };

const LearningPage: React.FC = () => {
  const { id } = useParams<{ id?: string }>();
  const navigate = useNavigate();
  const { t } = useTranslation();
  const [courses, setCourses] = useState<CourseSummary[]>([]);
  const [reviews, setReviews] = useState<DueReview[]>([]);
  const [listTab, setListTab] = useState('courses');
  const [detail, setDetail] = useState<CourseDetail | null>(null);
  const [loading, setLoading] = useState(true);
  // 首载失败错误态（sf2）：`load()` 失败且从未成功时置位，scope 记失败时的
  // 路由目标（null = 列表，否则课程 id）——错误卡只挂在它那一次失败的路由
  // 上，换路由后不拿旧失败顶新页面。message 是 errorMessage 单源映射句
  // （后端原文不上 UI）。成功即清。
  const [loadError, setLoadError] = useState<{ scope: string | null; message: string } | null>(null);
  // 课程列表片「从未成功」标记（sf2 R8 裁决）：「本次失败 ∧ 从未成功」才出
  // 错误卡；成功过（哪怕结果为空）之后的重取失败保留旧值、只 toast——
  // 「成功且为空」不会被翻成错误态。ref 供 load 在落位时判读（与 state 同点
  // 写入），state 供渲染面判「空态能不能出」（R-a：Empty 只在列表取到之后）。
  const coursesLoadedRef = useRef(false);
  const [coursesLoaded, setCoursesLoaded] = useState(false);
  // 最新落位的课程详情（与 setDetail 同步写）：load 判「本课是否已有旧值」
  // 用。不能把 detail 本身放进 load 的依赖——每次落位都会让 load 换代重取。
  const loadedDetailRef = useRef<CourseDetail | null>(null);
  // 取数在途标志（sf2）：只驱动错误卡上重试钮的加载态。它与首载的全屏
  // loading 无关——那个会卸载整棵子树（含复习弹窗），重试不得再置。
  const [loadInFlight, setLoadInFlight] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [importVisible, setImportVisible] = useState(false);
  const [packJson, setPackJson] = useState(EMPTY_PACK);
  const [deletingCourse, setDeletingCourse] = useState<CourseSummary | null>(null);
  const [tagEditor, setTagEditor] = useState<{
    kind: 'course' | 'question';
    target: CourseSummary | QuestionEntry;
  } | null>(null);
  const [allTags, setAllTags] = useState<string[]>([]);
  // 开始复习横幅的筛选维度：课程（可多选，含“其它”孤立问题）与标签；
  // 初始值从 localStorage 恢复，下次打开学习页时沿用上次的选择。
  const [reviewCourseFilter, setReviewCourseFilter] = useState<string[]>(() => loadStoredReviewFilters().courses);
  const [reviewTagFilter, setReviewTagFilter] = useState<string[]>(() => loadStoredReviewFilters().tags);
  // 打卡统计面板展开状态：默认展开，切换后持久化到 localStorage
  const [bannerExpanded, setBannerExpanded] = useState(
    () => localStorage.getItem(REVIEW_BANNER_EXPANDED_KEY) !== '0'
  );
  const checkin = useCheckinStatus();
  const [reviewSessionLimit] = useConfig('learning.reviewSessionLimit');
  // quiz 会话容器状态位（u2 占位）：u3 合入后在此挂载 QuizSession——
  // onStartQuiz 置 quizSessionCourseId 打开容器；onQuizFinished 清位并
  // bump quizProgressToken 让入口卡重拉 N/K（进度刷新不轮询的另一半）；
  // u5 R2：会话内 start 409 走 onConflict 同款 bump（入口卡重拉归零读数）
  // + onClose 卸载。
  // 语义（sf1 R-c）：这是「在课程 X 的路由上打开 X 的检测」的意图，只允许在
  // 它所属课程的路由上存活——对账见下方 effect 与挂载前的渲染门。
  const [quizSessionCourseId, setQuizSessionCourseId] = useState<string | null>(null);
  // 首页横幅「直开检测」的到站意图：行点击只记下目标课程并导航，意图等
  // 路由到站（id === 目标课程）那一帧才落成 quizSessionCourseId。不能在点击
  // 当下直接置位——HashRouter 的 location 更新走 startTransition（React
  // Router 7 缺省），会先提交一帧「意图已置、路由未到」，对账会把这次合法
  // 开测当成残留清掉（横幅入口从此打不开检测）。
  const pendingQuizOpenRef = useRef<string | null>(null);
  // 意图态对账（sf1 R-c）：残留形态 = 横幅点击后详情加载失败或用户提前离开，
  // 意图无人清除，之后打开任意课程都会对「旧」课程自动开测并支付组卷成本
  // （变式 LLM 调用）。规则：意图课程 ≠ 路由 id 即清位（不是 detail.course.id
  // ——详情加载失败时 detail 不到达，按它对账意图仍残留）。到站的横幅意图
  // 在这里落位；未到站（导航被打断）的意图随之作废。
  // useEffect必要性：清位是提交后的状态迁移；渲染期的拦截由挂载前的门负责。
  useEffect(() => {
    const arrived = pendingQuizOpenRef.current;
    if (arrived !== null) {
      pendingQuizOpenRef.current = null;
      if (arrived === (id ?? null)) setQuizSessionCourseId(arrived);
    }
    setQuizSessionCourseId((intent) => (intent !== null && intent !== (id ?? null) ? null : intent));
  }, [id, quizSessionCourseId]);
  const [quizProgressToken, setQuizProgressToken] = useState(0);
  // 任务门重同步令牌（sf4 R-a）：课时生成吃到 409 后 bump，学习图工作区据此
  // 重算注册表在途面——与 quizProgressToken 同款「写点显式 bump」接线（任务门
  // 的读数归工作区持有，页面只递信号）。
  const [taskGateResyncToken, setTaskGateResyncToken] = useState(0);
  const bumpTaskGateResync = useCallback(() => setTaskGateResyncToken((token) => token + 1), []);
  // 写点显式刷新令牌（sf6 R-a）：页面数据已变的统一信号，消费方（XpPanel /
  // QuizOverviewBanner / QuestionManager 这些不自拉刷新的常驻读数面）依赖它
  // 重拉。**只在写点自增**——复习会话关闭、课程增删 / 改名 / 归档恢复、题目
  // 管理写点；绝不在 load() 成功即自增（每张复习卡操作后都会 load()，那会让
  // 常驻组件每卡重拉成重拉风暴——票面订正节，回退形态升为首选）。与
  // quizProgressToken 语义不同（「页面数据已重载」对「检测 N/K 已变」），
  // 不复用同一位。
  const [dataVersion, setDataVersion] = useState(0);
  const bumpDataVersion = useCallback(() => setDataVersion((version) => version + 1), []);
  // 学习页统一的 AI 模型偏好：反思题评分、课程生成、任务重试均使用该选择
  const learningModel = useLearningAutogenModel();
  // 内容宽度偏好：三个渲染面（列表 / 大纲工作区 / 学习图）共用同一个键
  const { wide: wideContent } = useWideContentLayout();

  const initialLoaded = useRef(false);
  // 迟到守卫（sf3 R-c）：单调序号「后发者胜」。load 随 id / 筛选 / 限额 / 语言
  // 逐次重建，而各处回调（课时生成轮询后的刷新、生长与声明完成后的 onRefresh、
  // 复习会话收尾……）在异步链尾调用它——那一刻手里可能是切课前捕获的旧闭包。
  // 两条规则：
  // ① 旧闭包迟到 → 转交最新闭包：旧 id / 旧筛选不再回写页面，刷新意图不丢；
  // ② 等待期间有更新的调用发起 → 本次落败：不写 state、不弹错、不动加载态。
  const loadSeqRef = useRef(0);
  const latestLoadRef = useRef<() => Promise<void>>(async () => undefined);
  const load = useCallback(async () => {
    if (latestLoadRef.current !== load) return latestLoadRef.current();
    const seq = ++loadSeqRef.current;
    const wins = () => seq === loadSeqRef.current;
    // 只有首次加载才进入全屏加载态，避免刷新时卸载重建整棵页面子树（包括复习弹窗）
    if (!initialLoaded.current) setLoading(true);
    setLoadInFlight(true);
    const courseId = id || undefined;
    // 主片失败的呈现（sf2）：主片 = 路由目标本身（列表路由是课程列表，课程
    // 路由是当前课程详情）。主片失败且本路由目标从未成功 = 页面位上没有任何
    // 东西可显示——列表路由会渲染成「还没有课程」（用户以为数据丢失，R-a），
    // 课程路由会落回列表分支而 URL 仍是 /learn/:id、或拿上一课的详情顶着
    // （R-b）——改出错误态。本路由目标已有旧值时算「有旧数据」：重取失败保留、
    // 只 toast（R-c）；上一课的详情对本课不算旧数据。判据是「失败 ∧ 从未
    // 成功」而不管失败以哪种形式冒出来（逐片落定 or 同步段就抛）。
    const surfacePrimaryFailure = (reason: unknown): void => {
      const neverLoaded =
        courseId !== undefined
          ? loadedDetailRef.current?.course.id !== courseId
          : !coursesLoadedRef.current;
      if (neverLoaded) {
        setLoadError({ scope: courseId ?? null, message: errorMessage(t, reason) });
        return;
      }
      // o1/o6：有旧数据时走非阻塞 toast（errorMessage 单源映射句），原始报文
      // 不进人面。
      Message.error(errorMessage(t, reason));
    };
    try {
      const isOrphan = reviewCourseFilter.includes(ORPHAN_COURSE_FILTER);
      const courseIds = reviewCourseFilter.filter((value) => value !== ORPHAN_COURSE_FILTER);
      // 逐请求落定（sf2 R-b）：Promise.all 全有全无——到期队列或标签任何一片
      // 拒绝都会让整次加载作废，还分不清是课程详情失败还是次片失败。
      const [coursesOutcome, reviewsOutcome, detailOutcome, tagsOutcome] = await Promise.allSettled([
        learningApi.listCourses(),
        learningApi.listDueReviews(reviewSessionLimit, courseIds, {
          dueOnly: true,
          orphan: isOrphan,
          tags: reviewTagFilter,
        }),
        courseId ? learningApi.getCourse(courseId) : Promise.resolve(null),
        learningApi.listTags(),
      ]);
      if (!wins()) return;

      const primaryOutcome = courseId !== undefined ? detailOutcome : coursesOutcome;
      if (primaryOutcome.status === 'rejected') {
        surfacePrimaryFailure(primaryOutcome.reason);
      } else {
        setLoadError(null);
        // 次片失败不清场：保留旧值，只 toast 一条（主片排最前报的是它自己）。
        const failedSlice = [coursesOutcome, reviewsOutcome, detailOutcome, tagsOutcome].find(
          (outcome): outcome is PromiseRejectedResult => outcome.status === 'rejected'
        );
        if (failedSlice !== undefined) Message.error(errorMessage(t, failedSlice.reason));
      }

      // 逐片落位：取到的片写入，失败的片保留旧值（sf2 R-c：有旧数据不清场）。
      if (coursesOutcome.status === 'fulfilled') {
        coursesLoadedRef.current = true;
        setCoursesLoaded(true);
        setCourses(coursesOutcome.value);
      }
      if (reviewsOutcome.status === 'fulfilled') setReviews(reviewsOutcome.value);
      if (detailOutcome.status === 'fulfilled') {
        loadedDetailRef.current = detailOutcome.value;
        setDetail(detailOutcome.value);
      }
      if (tagsOutcome.status === 'fulfilled') setAllTags(tagsOutcome.value);
      // 持久化的筛选可能引用已删除的课程/标签，加载到最新列表后剔除失效值
      // （“其它”孤立问题选项不依赖具体课程，始终保留）。修正后的筛选会
      // 触发一次重载，保证队列与下拉选项同步。只用取到的片判，取数失败的
      // 片不动筛选。
      if (coursesOutcome.status === 'fulfilled') {
        const validCourseIds = new Set(coursesOutcome.value.map((course) => course.id));
        const nextCourseFilter = reviewCourseFilter.filter(
          (value) => value === ORPHAN_COURSE_FILTER || validCourseIds.has(value)
        );
        if (nextCourseFilter.length !== reviewCourseFilter.length) {
          setReviewCourseFilter(nextCourseFilter);
        }
      }
      if (tagsOutcome.status === 'fulfilled') {
        const nextTagFilter = reviewTagFilter.filter((tag) => tagsOutcome.value.includes(tag));
        if (nextTagFilter.length !== reviewTagFilter.length) {
          setReviewTagFilter(nextTagFilter);
        }
      }
    } catch (failure) {
      // 请求还没落位就抛了（边界在同步段抛出，或落位逻辑自身的意外错误）：
      // 同一条规则——从未成功出错误态，有旧数据只 toast；原文同样不上屏。
      if (wins()) surfacePrimaryFailure(failure);
    } finally {
      if (wins()) {
        initialLoaded.current = true;
        setLoading(false);
        setLoadInFlight(false);
      }
    }
  }, [id, reviewCourseFilter, reviewTagFilter, reviewSessionLimit, t]);
  // 每次渲染指向最新闭包：迟到守卫 ① 的转交目标（同 useAutoRefill 的 ref 模式）。
  latestLoadRef.current = load;
  // 在途合并的刷新入口（sf4 R-b + ac1）：ws.reconnected、工作区 onRefresh（含
  // 课时完成态重同步）与 useCourseLearning 轮询落定共用同一合并器——在途期间
  // 再次触发不并叠发出双套四片请求，落定后按需收尾补一次；路由换参触发的
  // `useEffect(() => void load(), [load])` 仍直呼 `load()`（切课立刻启新、由
  // `loadSeqRef` 后发者胜，不影响并发切课守卫）。
  const [refresh] = useState(() => coalesceInFlight(() => latestLoadRef.current()));

  useEffect(() => {
    void load();
  }, [load]);

  // 页面卸载时令在途 load() 失胜，防止卸载后回写 state 或弹错误 toast。
  useEffect(
    () => () => {
      loadSeqRef.current += 1;
    },
    []
  );

  // 重连重取（sf4 R-b）：`ws.reconnected` 是桥层合成本地事件——重连成功且有
  // 投递缺口时发；服务端只做实时扇出、不重放帧，断线期间落地的变更只能靠重取
  // 追上。走 refresh（latestLoadRef + coalesceInFlight）：路由 / 筛选 / 限额 /
  // 语言换过之后刷的是当前页面，重连抖动不叠着发。
  useEffect(() => {
    return ipcBridge.conversation.reconnected.on(() => void refresh());
  }, [refresh]);

  // 筛选变化时持久化，下次打开学习页时复用
  useEffect(() => {
    localStorage.setItem(
      REVIEW_FILTERS_STORAGE_KEY,
      JSON.stringify({ courses: reviewCourseFilter, tags: reviewTagFilter })
    );
  }, [reviewCourseFilter, reviewTagFilter]);

  // 打卡面板展开状态持久化，下次打开学习页沿用
  useEffect(() => {
    localStorage.setItem(REVIEW_BANNER_EXPANDED_KEY, bannerExpanded ? '1' : '0');
  }, [bannerExpanded]);

  // 各功能域：课程学习（报名/诊断/进度/作答）、复习会话、创建课程
  const courseLearning = useCourseLearning({
    courseId: id,
    load: refresh,
    t,
    setBusyId,
    onGenerationConflict: bumpTaskGateResync,
  });
  const reviewSession = useReviewSession({
    load,
    t,
    reviewCourseFilter,
    reviewTagFilter,
    reviewSessionLimit,
    setBusyId,
    setReviews,
  });
  const creation = useCourseCreation({ navigate, t, setBusyId });

  // 页面挂载时恢复后台生成状态（服务端注册表是事实来源）：有进行中的
  // 学习图生成时，悬浮指示条与对话框进度视图随之恢复。
  useEffect(() => {
    void creation.refreshGenerationStatus();
    // 仅挂载时执行一次；refreshGenerationStatus 闭包内的 generation 守卫
    // 依赖首次渲染值，对一次性恢复语义足够。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 图课程流 Pill 真值分流（v3，G1）：HTTP 秒回 completed 后，Pill 不再挂
  // 「✓ 生成完成」——改绑该课 structure 任务快照（structurePillWatch）。
  // course id：in-session 取 result.course.id；恢复态收敛完成同样先经
  // fetchCourse 落入 result——两路统一取 result，restoredTask 无需另带 id。
  // 激活面（v4 放宽）：只要图课程 completed 就开轮询——generation 非空时
  // 「对话框打开」与「Pill 可见」互斥且必居其一（pillVisible =
  // generation 非空且对话框关闭），原来只在 Pill 可见时开是为对话框期间
  // 不空转；v4 起对话框 completed 卡片的结构态行消费同一 watch 快照
  // （structureCardLine，经 props 链下发），仍是单一轮询源、不新增第二份
  // 轮询。courseId 缺失（result 异常）时不接管——宁可退场不撒谎。
  const generation = creation.generation;
  const pillVisible = generation !== null && !creation.generateVisible;
  const graphCompletedPill =
    generation !== null &&
    generation.request.course_kind === 'learning_graph' &&
    generation.status === 'completed';
  const structureWatch = useStructurePillWatch(
    graphCompletedPill ? generation.result?.course.id ?? null : null
  );
  // 图课程流分流判据（F2 收敛）：undefined/null 双哨兵换成显式两相——
  // 'legacy' = 不在图课程流（既有状态词典 Pill，v2 流零变化）；
  // 'structure' = 图课程流接管（spec null = 落库/missing 退场）。
  const graphPillFacet: GraphPillFacet = graphCompletedPill
    ? { phase: 'structure', spec: pillVisible ? structurePillSpec(structureWatch, t) : null }
    : { phase: 'legacy' };
  // 单渲染块的装配面（F2 双块合并）：null = Pill 不渲染（对话框开着 /
  // 落库退场 / missing）；legacy 相无 label 覆盖、取消走整任务端点，
  // structure 相带 spec 的 label 与 per-key 取消键。
  const pillProps =
    generation === null || !pillVisible
      ? null
      : graphPillFacet.phase === 'legacy'
        ? { status: generation.status, label: undefined, taskKey: null }
        : graphPillFacet.spec === null
          ? null
          : {
              status: graphPillFacet.spec.status,
              label: graphPillFacet.spec.label ?? undefined,
              taskKey: graphPillFacet.spec.taskKey,
            };
  // completed 卡片结构态行（v4）：同一 watch 派生的已翻译文案；仅对话框
  // 在跑期间被渲染（卡片本体），终态/排队/未接管为 null——该行不渲染。
  const structureCardLineText = graphCompletedPill ? structureCardLine(structureWatch, t) : null;

  // 图课程流取消（per-key 端点，d7 已暴露）：取消胜出 = cancelled；任务已
  // 先到终态（竞速落败）= 如实提示。终态以随后的快照轮询为准（Pill 面）。
  const cancelStructureTask = useCallback(
    async (key: string) => {
      try {
        const result = await learningApi.cancelGenerationTask(key);
        if (result.state === 'cancelled') {
          Message.success(t('learning.genCancelRequested'));
        } else {
          Message.info(t('learning.genNotRunning'));
        }
      } catch (cancelError) {
        Message.error(errorMessage(t, cancelError));
      }
    },
    [t]
  );

  const importCourse = useCallback(async () => {
    let pack: unknown;
    try {
      pack = JSON.parse(packJson);
    } catch {
      Message.error(t('learning.invalidJson'));
      return;
    }
    setBusyId('import');
    try {
      const imported = await learningApi.importCourse(pack);
      setImportVisible(false);
      Message.success(t('learning.importSuccess'));
      navigate(`/learn/${imported.course.id}`);
    } catch (actionError) {
      Message.error(errorMessage(t, actionError));
    } finally {
      setBusyId(null);
    }
  }, [navigate, packJson, t]);

  const openTagEditor = useCallback(
    async (kind: 'course' | 'question', target: CourseSummary | QuestionEntry) => {
      setTagEditor({ kind, target });
      try {
        setAllTags(await learningApi.listTags());
      } catch {
        setAllTags([]);
      }
    },
    []
  );

  const saveTags = useCallback(
    async (tags: string[], applyToChildren: boolean) => {
      if (!tagEditor) return;
      setBusyId('tag-editor');
      try {
        if (tagEditor.kind === 'course') {
          await learningApi.setCourseTags((tagEditor.target as CourseSummary).id, {
            tags,
            apply_to_children: applyToChildren,
          });
        } else {
          const entry = tagEditor.target as QuestionEntry;
          await learningApi.setQuestionTags(
            { source: entry.source, question_id: entry.question_id },
            tags
          );
        }
        Message.success(t('learning.tagsSaved'));
        setTagEditor(null);
        await load();
      } catch (actionError) {
        Message.error(errorMessage(t, actionError));
      } finally {
        setBusyId(null);
      }
    },
    [load, t, tagEditor]
  );

  const courseGrid = useMemo(
    () =>
      courses.map((course) => (
        <CourseCard
          key={course.id}
          course={course}
          onOpen={(courseId) => navigate(`/learn/${courseId}`)}
          onReview={(courseId) => void reviewSession.startCourseReviewSession(courseId)}
          onEditTags={() => void openTagEditor('course', course)}
          onDelete={() => setDeletingCourse(course)}
          onChanged={() => {
            // 课程级写点（改名 / 归档 / 恢复）：令牌 bump + 页面重取。
            void load();
            bumpDataVersion();
          }}
        />
      )),
    [bumpDataVersion, courses, navigate, openTagEditor, reviewSession.startCourseReviewSession]
  );
  if (loading && !detail && courses.length === 0) {
    return (
      <div className='flex h-full items-center justify-center'>
        <Spin />
      </div>
    );
  }

  // quiz 会话容器接线（u6 修复消重）：图分支与传统分支三回调逐字一致——
  // onFinished 清位 + bump 令牌（入口卡重拉归零读数）、onConflict 只 bump、
  // onClose 卸载；同一组状态位 quizSessionCourseId / quizProgressToken 两
  // 分支共用（容器互斥，不可能双开）。回调语义零变化，仅抽局部函数。
  // u9 R3：onStartWeakReview = 报告尾部「开始薄弱复习」CTA——挂载形态裁决
  // （票面授权二选一取「关检测 Modal 后开复习」）：报告相回合已结算完毕，
  // 关闭零损失；双全宽 Modal 叠加 = 双层遮罩（ESC/点遮罩关闭次序混乱、
  // 视觉重），「容器互斥，不可能双开」纪律对复习会话同样成立。关闭即 bump
  // 令牌（与 onFinished 同款刷新：结算已发生，入口卡 N/K 归零读数跟上），
  // 随后开节点集 scoped 复习会话（courseId 不传——covered 节点全在本课，
  // node 过滤即作用域）。
  const renderQuizSession = (courseId: string) => (
    <QuizSession
      courseId={courseId}
      onFinished={() => {
        setQuizSessionCourseId(null);
        setQuizProgressToken((token) => token + 1);
      }}
      onConflict={() => setQuizProgressToken((token) => token + 1)}
      onClose={() => setQuizSessionCourseId(null)}
      onStartWeakReview={(nodeIds) => {
        setQuizSessionCourseId(null);
        setQuizProgressToken((token) => token + 1);
        void reviewSession.startScopedReviewSession(nodeIds);
      }}
    />
  );
  // 挂载门（sf1 R-c 意图态对账的渲染面）：意图课程 ≠ 路由 id 的那一帧不挂载。
  // 对账 effect 在提交之后才清位——只靠它的话，意图与路由不一致的那一帧里
  // 容器仍会挂载，而挂载即 quizStart（组卷成本照付）。会走到这一帧的情形：
  // 换课在途窗口里上一课的详情还顶着显示，用户点了它的「开始检测」；以及
  // 检测开着时换课 / 离开课程页，旧课程的检测不多挂一帧。
  const quizSession =
    quizSessionCourseId !== null && quizSessionCourseId === id
      ? renderQuizSession(quizSessionCourseId)
      : null;

  // 复习会话容器（u9 R3 起三分支共用）：此前只挂列表分支——软闸/报告的
  // scoped 会话在课程详情分支内开启，容器必须随行。状态与动作回调同一组
  // （sessionOpen/sessionQueue + reviewSession.*），markEditPending 等队列
  // 内变更天然作用于当前打开的那条会话队列；单实例单开，无叠加面。
  const renderReviewSession = () => (
    <Suspense fallback={null}>
      <ReviewSessionModal
        key='review-session'
        open={reviewSession.sessionOpen}
        queue={reviewSession.sessionQueue}
        busyId={busyId}
        onAnswer={reviewSession.answerReview}
        onForget={reviewSession.forgetReview}
        onRate={reviewSession.rateReview}
        onSkip={reviewSession.skipReview}
        onArchive={reviewSession.archiveReview}
        onRemove={reviewSession.removeReview}
        onMarkEdit={reviewSession.markEditPending}
        onEdited={(updated) => {
          reviewSession.setSessionQueue((prev) =>
            prev.map((item) => (item.id === updated.id ? updated : item))
          );
        }}
        onClose={() => {
          reviewSession.setSessionOpen(false);
          // 会话结束时刷新列表与打卡状态，让角标与下次入队状态保持一致；
          // 若本次复习恰好达成今日目标，会触发完成仪式高亮
          void load();
          void checkin.refreshAfterSession();
          // 复习会话关闭是写点（sf6 R-a）：卡上的评级/归档/删除已结算——
          // 令牌 bump 让 XP 面板 / 检测横幅 / 题目管理重拉，今日 XP 与
          // 常驻读数不再停在会话开始前的快照。
          bumpDataVersion();
        }}
      />
    </Suspense>
  );

  // 首载失败错误态（sf2）：必须是 state 分支而非 throw——RouteErrorFallback
  // 会把原始 error.message / stack 直出（违反 o1）。错误卡只挂在它那一次
  // 失败的路由上：列表路由 = 整页错误卡（R8 裁决——只换课程页签的话，复习
  // 横幅 / 导入 / 生成钮在后端不可达时仍可点）；课程路由 = 课程位错误态 +
  // 返回课程列表，不落列表分支（R-b）。重试 = 再次 load()；initialLoaded
  // 已置位，重试不会再进上面的全屏加载态（它卸载整棵子树）。排在 detail
  // 之前：URL 已换课而新课取数失败时，不得拿上一课的详情顶着显示。
  const shownLoadError = loadError !== null && loadError.scope === (id || null) ? loadError : null;
  if (shownLoadError !== null) {
    const courseSlot = Boolean(id);
    return (
      <div
        role='alert'
        className='app-page-shell w-full min-h-full box-border overflow-y-auto flex items-center justify-center'
      >
        <Result
          status='error'
          title={courseSlot ? t('learning.courseInfoLoadFailed') : t('learning.pageLoadFailed')}
          subTitle={shownLoadError.message}
          extra={
            <div className='flex justify-center gap-8px'>
              <Button type='primary' loading={loadInFlight} onClick={() => void load()}>
                {t('common.retry')}
              </Button>
              {courseSlot && (
                <Button onClick={() => navigate('/learn')}>{t('learning.backToCourseList')}</Button>
              )}
            </div>
          }
        />
        {/* 复习会话容器随行（同其余分支）：错误态替换的是课程位 / 列表位，
            不得顺手把已打开的复习弹窗卸掉。未开会话时不挂——不为一个
            open=false 的弹窗在错误页上拉起 lazy 分包。 */}
        {reviewSession.sessionOpen ? renderReviewSession() : null}
      </div>
    );
  }

  if (detail) {
    // 学习图课程走图工作区（DAG + 就绪集推荐 + 节点抽屉）；
    // 传统课程维持大纲导航工作区。
    // 课程级重挂（sf3 R-a）：/learn/:id 换参不重挂页面（RouteFallback 对组件
    // 不加 key），工作区按课程 id 重建——勾选集 / 结构图 / 页签 / 选中节点 /
    // 呈现 ref 等课程级状态随课程走，不跨课残留。工作区内订阅 cleanup 全齐、
    // 挂载请求本就按课程 id 重建，重挂不增加请求；页签与滚动复位属预期。
    // 复习弹窗与测验容器挂在工作区之外，不受影响。
    if (detail.graph) {
      return (
        <>
          <Suspense fallback={<div className='flex h-full items-center justify-center'><Spin /></div>}>
            {/* 段级边界（sf6 R-b / R9）：学习图工作区整体降级不整页陪葬；
                resetKey 随课程换代——切课自动重挂新工作区，不带着上一课的
                旧错误。复习弹窗与测验容器在此之外（测验的表现层边界在
                QuizSession 容器内；复习弹窗按 R9 不包）。 */}
            <SectionBoundary resetKey={detail.course.id}>
              <LearningGraphWorkspace
                key={detail.course.id}
                detail={detail}
                busyId={busyId}
                attemptResults={courseLearning.attemptResults}
                quizProgressToken={quizProgressToken}
                taskGateResyncToken={taskGateResyncToken}
                onBack={() => navigate('/learn')}
                onProgress={courseLearning.updateProgress}
                onAttempt={courseLearning.submitAttempt}
                onGenerate={courseLearning.generateLesson}
                onStartQuiz={() => setQuizSessionCourseId(detail.course.id)}
                onStartWeakReview={(nodeIds) =>
                  void reviewSession.startScopedReviewSession(nodeIds)
                }
                onRefresh={() => void refresh()}
              />
            </SectionBoundary>
          </Suspense>
          {quizSession}
          {renderReviewSession()}
        </>
      );
    }
    return (
      <>
        <CourseWorkspace
            key={detail.course.id}
            detail={detail}
            busyId={busyId}
            attemptResults={courseLearning.attemptResults}
            quizProgressToken={quizProgressToken}
            taskGateResyncToken={taskGateResyncToken}
            onBack={() => navigate('/learn')}
            onProgress={courseLearning.updateProgress}
            onAttempt={courseLearning.submitAttempt}
            onGenerate={courseLearning.generateLesson}
            onStartQuiz={() => setQuizSessionCourseId(detail.course.id)}
            onRefresh={() => void refresh()}
        />
        {quizSession}
        {renderReviewSession()}
      </>
    );
  }

  return (
    <div className='app-page-shell w-full min-h-full box-border overflow-y-auto'>
      <div
        className={`mx-auto flex w-full flex-col gap-16px ${contentColumnWidth(wideContent, STANDARD_LIST_MAX_WIDTH)}`}
      >
        <div className='flex flex-wrap items-start justify-between gap-16px'>
          <div>
            <Title heading={3} className='!m-0'>
              {t('learning.title')}
            </Title>
            <Text type='secondary'>{t('learning.subtitle')}</Text>
          </div>
          <div className='flex flex-wrap items-center gap-8px'>
            <ContentWidthToggle />
            <div className='flex items-center gap-8px'>
              <Text>{t('learning.model')}</Text>
              <LearningModelSelector
                choice={learningModel.choice}
                onChange={(choice) => void learningModel.setChoice(choice)}
                size='small'
              />
            </div>
            <Button onClick={() => setImportVisible(true)}>{t('learning.import')}</Button>
            <Button type='primary' onClick={() => creation.openCreateForm()}>
              {t('learning.generate')}
            </Button>
          </div>
        </div>
        {/* o6：首屏只留复习横幅与课程列表——load 失败改走 toast（上方），
            常驻的 packContract 架构词 Alert 已移除（对用户零价值，架构
            说明归开发者文档）。 */}

        {/* 复习横幅始终可见：队列为空时也保留“开始复习”入口，
            点击后由 startReviewSession 提示暂无到期题目，避免按钮凭空消失 */}
        <ReviewBanner
          reviews={reviews}
          courses={courses}
          allTags={allTags}
          reviewCourseFilter={reviewCourseFilter}
          reviewTagFilter={reviewTagFilter}
          busy={busyId === 'review-session'}
          checkin={checkin.status}
          expanded={bannerExpanded}
          celebrateToken={checkin.celebrateToken}
          dataVersion={dataVersion}
          onCourseFilterChange={setReviewCourseFilter}
          onTagFilterChange={setReviewTagFilter}
          onExpandedChange={setBannerExpanded}
          onStart={() => void reviewSession.startReviewSession()}
        />

        {/* 检测感知横幅（u7）：有 due 课程才渲染（无 due 整块缺席——与复习
            横幅常驻策略刻意不同，组件头注释）。行点击 = 直开该课程检测会话
            （u10 R2）：记下到站意图 + 跳课程页——路由到站后意图落位，
            QuizSession 经既有 renderQuizSession 在工作区上挂载（传统/图分支
            共用同一状态位，天然生效）；详情加载失败或提前离开时意图随对账
            清位（sf1 R-c，见 pendingQuizOpenRef 注释），不会在别的课程页上
            对旧课程自动开测；409 竞态由 QuizSession 既有 onConflict 通道兜
            （零新逻辑）。 */}
        <QuizOverviewBanner
          dataVersion={dataVersion}
          onOpenCourse={(courseId) => {
            pendingQuizOpenRef.current = courseId;
            navigate(`/learn/${courseId}`);
          }}
        />

        <section key='learn-tabs'>
          <Tabs activeTab={listTab} onChange={(key) => setListTab(key)} type='line' lazyload>
            <Tabs.TabPane key='courses' title={t('learning.courses')} destroyOnHide={false}>
              {/* 空态只在列表取到之后渲染（sf2 R-a）：列表从未取到时（首取
                  在途的换路由窗口）空数组不是「还没有课程」，出页内加载态。 */}
              {!coursesLoaded ? (
                <div className='flex justify-center py-32px'>
                  <Spin />
                </div>
              ) : courses.length === 0 ? (
                <Empty description={t('learning.noCourses')} />
              ) : (
                <div className='grid grid-cols-[repeat(auto-fill,minmax(280px,1fr))] gap-14px'>
                  {courseGrid}
                </div>
              )}
            </Tabs.TabPane>
            <Tabs.TabPane
              key='questions'
              title={t('learning.questionManagement')}
              destroyOnHide={false}
            >
              <Suspense fallback={<div className='flex justify-center py-32px'><Spin /></div>}>
                <QuestionManager
                  dataVersion={dataVersion}
                  onMutated={() => {
                    // 题目管理写点（sf6 R-a）：令牌 bump 让本表与常驻读数面
                    // 各重拉恰一次；页面四片照常重取（到期队列 / 课程卡跟上
                    // 归档 / 删除）。
                    void load();
                    bumpDataVersion();
                  }}
                  onEditTags={(entry) => void openTagEditor('question', entry)}
                />
              </Suspense>
            </Tabs.TabPane>
          </Tabs>
        </section>

        {/* 复习会话容器：u9 R3 起走共享的 renderReviewSession（三分支同一
            实例），此处为列表分支挂点。 */}
        {renderReviewSession()}
        {deletingCourse !== null && (
          <CourseDeleteDialog
            course={deletingCourse}
            onClose={() => setDeletingCourse(null)}
            onDeleted={() => {
              setDeletingCourse(null);
              // 删课是写点（sf6 R-a）：检测横幅 / 题目管理不再列已删课程。
              void load();
              bumpDataVersion();
            }}
          />
        )}

        {tagEditor !== null && (
          <Suspense fallback={null}>
            <TagEditorModal
              key={`${tagEditor.kind}:${tagEditor.kind === 'course' ? (tagEditor.target as CourseSummary).id : (tagEditor.target as QuestionEntry).question_id}`}
              title={
                tagEditor.kind === 'course'
                  ? t('learning.tagsEditCourseTitle', {
                      title: (tagEditor.target as CourseSummary).title,
                    })
                  : t('learning.tagsEditQuestionTitle')
              }
              initialTags={tagEditor.target.tags}
              allTags={allTags}
              busy={busyId === 'tag-editor'}
              showApplyToChildren={tagEditor.kind === 'course'}
              onConfirm={(tags, applyToChildren) => void saveTags(tags, applyToChildren)}
              onClose={() => setTagEditor(null)}
            />
          </Suspense>
        )}

        <Suspense fallback={null}>
          <CreateCourseDialog
            visible={creation.generateVisible}
            busy={busyId === 'generate'}
            knowledgeLoading={creation.knowledgeLoading}
            knowledgeBases={creation.knowledgeBases}
            selectedKnowledgeBaseIds={creation.selectedKnowledgeBaseIds}
            generationDomain={creation.generationDomain}
            modelChoice={creation.modelChoice}
            creationTab={creation.creationTab}
            creationDescription={creation.creationDescription}
            creationGoal={creation.creationGoal}
            graphBasis={creation.graphBasis}
            generation={creation.generation}
            creationPhase={creation.creationPhase}
            onClose={creation.closeGenerator}
            onOk={() => void creation.submitGeneration(creation.creationTab)}
            onSelectedBaseChange={creation.setSelectedKnowledgeBaseIds}
            onDomainChange={creation.setGenerationDomain}
            onModelChange={(choice) => void creation.setModelChoice(choice)}
            onTabChange={creation.setCreationTab}
            onDescriptionChange={creation.setCreationDescription}
            onGraphBasisChange={creation.setGraphBasis}
            onConfirmGraphCreation={() => void creation.confirmGraphCreation()}
            onGoalChange={creation.setCreationGoal}
            onRetry={creation.retryGeneration}
            onCancel={() => void creation.cancelGeneration()}
            onStartLearning={creation.startLearning}
            // completed 卡片结构态行（v4）：同一 structurePillWatch 快照派生，
            // 仅 learning_graph 卡片渲染；终态为 null 该行退场。
            structureLine={structureCardLineText}
          />
        </Suspense>

        {/* 后台生成指示条：对话框关闭后生成仍在继续，从这里查看进度或取消。
            副行文案（c3）：恢复态按快照 kind 走词典组装，后端中文 topic 不
            直达 UI；实时链 description 即用户输入，原样显示。
            图课程流分流（v3，G1）：HTTP 秒回 completed 后 Pill 绑 structure
            快照真值——running/queued 换新 label，落库即退场（不显示完成态），
            failed/cancelled 沿用既有终态语义；v2 描述流/知识库流零变化。
            单渲染块（F2）：graphPillFacet 定分流，pillProps 出条件 props。 */}
        {generation !== null && pillProps && (
          <CourseGenerationPill
            status={pillProps.status}
            label={pillProps.label}
            topic={
              generation.restoredTask
                ? restoredTaskTopic(generation.restoredTask, t)
                : generation.request.description ?? ''
            }
            sources={knowledgeBaseNames(
              generation.request.knowledge_base_ids ?? [],
              creation.knowledgeBases,
              t
            )}
            onView={() => void creation.openGenerator()}
            onCancel={() => {
              // 分流按相位不按 taskKey 空判：legacy 相取消走整任务端点；
              // structure 相走 per-key，首读在途 taskKey null = 守卫 no-op
              // （一次首读往返的窗口，行为与合并前双块逐字一致）。
              if (graphPillFacet.phase === 'structure') {
                if (pillProps.taskKey) void cancelStructureTask(pillProps.taskKey);
              } else {
                void creation.cancelGeneration();
              }
            }}
          />
        )}

        <Modal
          title={t('learning.importTitle')}
          visible={importVisible}
          confirmLoading={busyId === 'import'}
          onCancel={() => setImportVisible(false)}
          onOk={importCourse}
          style={{ width: 760 }}
        >
          <Paragraph className='mt-0 text-t-secondary'>{t('learning.importHint')}</Paragraph>
          <Input.TextArea
            value={packJson}
            placeholder={t('learning.importPlaceholder')}
            autoSize={{ minRows: 18, maxRows: 28 }}
            onChange={setPackJson}
          />
        </Modal>
      </div>
    </div>
  );
};

export default LearningPage;
