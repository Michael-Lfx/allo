/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import {
  Alert,
  Button,
  Empty,
  Modal,
  Spin,
  Table,
  Tabs,
  Tag,
  Tooltip,
  Typography,
} from '@arco-design/web-react';
import { IconDown, IconRight } from '@arco-design/web-react/icon';
import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import { ipcBridge } from '@/common';
import { AppMessage as Message } from '@/renderer/components/notifications';
import NomiCollapse from '@/renderer/components/base/NomiCollapse';
import { lessonStatusTagColors } from '../model';
import { PHASE, TERMINAL_PHASES } from '../phaseMeta';
import { batchStatusMeta, buildSystemActionRows } from '../systemActions';
import { overloadedBadgeCount } from '../capacityFeedback';
import { contentColumnWidth, STANDARD_GRAPH_MAX_WIDTH } from '../layout';
import { statusLabel, errorMessage, isGenerationConflict, conflictReasonKind, coalesceInFlight } from '../utils';
import {
  clearInFlight,
  inFlightIdsWithPrefix,
  isInFlight,
  markInFlight,
} from '../learningInFlight';
import {
  loadStructurePresentedWatermark,
  saveStructurePresentedWatermark,
  shouldPresentStructure,
} from '../structurePresentation';
import {
  loadGraphHeaderCollapsed,
  saveGraphHeaderCollapsed,
} from '../headerCollapse';
import { resolveHeaderScrollCollapse } from '../headerCollapseScroll';
import {
  hasActiveStructureRow,
  startStructureReadoutPolling,
  structureBadgeCopy,
  type StructureReadout,
} from '../structureReadout';
import { useGraphGenerationEvents } from '../hooks/useGraphGenerationEvents';
import { useAutoRefill } from '../hooks/useAutoRefill';
import { learningApi } from '../api';
import type {
  Activity,
  AttemptRecord,
  BasisView,
  ConceptAuditReport,
  CourseDetail,
  GraphBatchView,
  GraphConceptRowView,
  LearningStructureView,
  Lesson,
  LessonStatus,
  QuizProgressView,
  SystemActionView,
} from '../types';
import { LessonBlock } from './LessonStudy';
import { QuizEntryCard } from './QuizEntryCard';
import { CourseArchivedBadge, CourseRenameButton } from './CourseCard';
import LearningModelSelector, { useLearningAutogenModel } from './LearningModelSelector';
import ContentWidthToggle, { useWideContentLayout } from './ContentWidthToggle';
import { StructureGraphTab } from './structure/StructureGraphTab';
import { StructureFindingsLoader } from './structure/StructureFindingsSection';
import { DeclarationWindow } from './structure/DeclarationWindow';

const { Text, Title, Paragraph } = Typography;

/** C1 检测读数失败重试的延时（2s）：首拉失败不立即按 not-due 收臂——
 * 给一次缓冲窗口内的重试，仍失败才落隐藏臂（命名常量，测试按同节拍推进）。 */
const QUIZ_PROGRESS_RETRY_DELAY_MS = 2_000;

/** 修补 / 挂载回合的终态帧（m2）：结构改了、挂载变了，结构投影随之重取。开始
 * 帧不在其中——那一刻投影还没变。 */
const STRUCTURE_ROUND_TERMINAL_FRAMES: ReadonlySet<string> = new Set([
  'structure_repair_completed',
  'structure_repair_failed',
  'structure_repair_cancelled',
  'structure_mount_completed',
  'structure_mount_failed',
  'structure_mount_cancelled',
]);

/** 终态帧后的注册表再核节拍与上限（sf4 R-a）：后端先广播终态帧、后写注册表
 * 终态行（lesson.rs：emit 在 run 内，finish 在 run 返回之后；completed 与 finish
 * 之间还隔着落盘），紧随帧的那次快照可能仍读到在途。仍报在途就隔一拍再核，
 * 有限次——再核期间真有新一轮在跑（快照如实报 running）则按上限停手，读数
 * 保持「在途」不说谎。 */
const REGISTRY_SETTLE_DELAY_MS = 500;
const REGISTRY_SETTLE_RECHECKS = 3;

/** 任务门读数：注册表快照行 ∪ 会话级在途标记（d6/d7）。 */
type RegistryBusy = {
  basis: boolean;
  structure: boolean;
  mount: boolean;
  repair: boolean;
  lessons: Set<string>;
};

/** 顶条在跑态徽章（o6 顶条单一状态；F7 去重）：同一枚 processing Tag 渲染
 * 结构生成（v2 实时读数徽章）/ 生长 / 自动准备三种态——文案由调用方渲染，
 * 数据源（structureBadge 等）留在调用处，徽章只负责外观。 */
const ProcessingStateTag: React.FC<{ children: React.ReactNode }> = ({ children }) => (
  <Tag size='small' color='processing' className='!mx-0'>
    {children}
  </Tag>
);

/**
 * 学习图课程工作区（beta，概念网 + 生长模型 ADR-0009）：
 * - 顶条：知识结构状态（生成中 / 已生成 / 失败重试）+ 手动补充节点
 *   （就绪 x/7）；
 * - 四个视图：学习（就绪集导航 + 节点课时内容）、学习记录（批次时间线，
 *   生长史即课程史）、概念表（概念 × 教/假定 × 档位 × 跨课程来源）、
 *   结构图（知识结构读侧投影，后续落地）。
 * 没有先修边、没有锁定态——发布即就绪。
 */
const LearningGraphWorkspace: React.FC<{
  detail: CourseDetail;
  busyId: string | null;
  attemptResults: Record<string, AttemptRecord>;
  /** 测验进度刷新令牌（u6）：与 CourseWorkspace 同款——进页初值，会话
   * 结束/冲突回调后 index.tsx bump，QuizEntryCard 随之重拉 N/K。 */
  quizProgressToken: number;
  /** 任务门重同步令牌（sf4 R-a）：课时生成吃到 409 后 index.tsx bump，工作区
   * 据此重算注册表在途面（挂载期那一次与首值 0 合并，不重复请求）。缺省 0 =
   * 无重同步信号。 */
  taskGateResyncToken?: number;
  onBack: () => void;
  onProgress: (lesson: Lesson, status: LessonStatus) => void;
  onAttempt: (activity: Activity, response: unknown) => void;
  onGenerate: (lesson: Lesson) => void;
  /** u6 接线位：打开测验会话容器（index.tsx 同步 setState；409 边界态
   * 归 QuizSession 容器处理，入口卡零 loading 态）。 */
  onStartQuiz: () => void;
  /** u9 R3 接线位：软闸主行动——开薄弱节点集 scoped 复习会话（index.tsx
   * 接 startScopedReviewSession；nodeIds = 供给节点集合，去重保序）。 */
  onStartWeakReview: (nodeIds: string[]) => void;
  onRefresh: () => void;
}> = ({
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
  onStartWeakReview,
  onRefresh,
}) => {
  const { t } = useTranslation();
  const model = useLearningAutogenModel();
  const { wide: wideContent } = useWideContentLayout();
  const graph = detail.graph;
  const [activeTab, setActiveTab] = useState('study');

  const lessons = useMemo(
    () => detail.modules.flatMap((module) => module.lessons),
    [detail.modules]
  );
  const lessonsById = useMemo(
    () => new Map(lessons.map((lesson) => [lesson.id, lesson])),
    [lessons]
  );
  // 最新节点集（sf4）：课时通道订阅只按课程 id 建一次，帧到来时经 ref 判
  // 「这个课时属不属于本课」——页面每次刷新 detail 都会换一张新 Map，放进
  // 订阅的依赖里会让再核循环随刷新中途失效。
  const lessonsByIdRef = React.useRef(lessonsById);
  lessonsByIdRef.current = lessonsById;
  // 最新刷新回调（ac1）：课时完成帧经注册表确认出队后调用，通过 ref 取最新
  // 闭包，保持任务门订阅只随课程 id 建一次、不随渲染重挂。
  const onRefreshRef = React.useRef(onRefresh);
  onRefreshRef.current = onRefresh;
  // 零节点 = 首批未生长（e3 声明窗分支；原读点在早退之后，f3 因检测区
  // 渲染门与检测读数拉取都挂在它上，上提到 hooks 区——hooks 不可跨早退）。
  const zeroNodes = lessons.length === 0;

  // ── 知识检测 due 判定上提（f3 Q4）：渲染条件从「恒渲染、卡内自降级」改
  // 为「due 才整段渲染」——not-due 时语境句 + 入口卡 ≈100px 纯死空间，整
  // 段不渲染；「已就绪」主信号由学习首页横幅承担。数据源照抄 QuizEntryCard
  // （quizProgress + 进页/令牌 bump 各拉一次、无轮询），读数经 progress 外
  // 供下发，避免同端点双请求。C1：拉取失败 ≠ not-due——按 not-due 同臂静
  // 默消失会让真 due 的检测入口蒸发（临时抖动即永久丢卡），故失败先延时
  // 重试恰一次（2s 节拍），仍失败才落隐藏臂（不为检测读数另设失败面）。
  // 存在性语义沿用：归档 / 零节点不拉不渲染。
  const [quizProgress, setQuizProgress] = useState<QuizProgressView | null>(null);
  const quizEntryRenderable = !zeroNodes && detail.course.enabled;
  useEffect(() => {
    if (!quizEntryRenderable) return;
    let cancelled = false;
    let retryTimer: ReturnType<typeof setTimeout> | null = null;
    const pull = (isRetry: boolean) => {
      learningApi
        .quizProgress(detail.course.id)
        .then((view) => {
          if (!cancelled) setQuizProgress(view);
        })
        .catch(() => {
          if (cancelled) return;
          if (isRetry) {
            setQuizProgress(null);
            return;
          }
          retryTimer = setTimeout(() => pull(true), QUIZ_PROGRESS_RETRY_DELAY_MS);
        });
    };
    pull(false);
    return () => {
      cancelled = true;
      if (retryTimer !== null) clearTimeout(retryTimer);
    };
  }, [quizEntryRenderable, detail.course.id, quizProgressToken]);

  // ── 头部折叠（f3 Q5；a3 修订）：标题块 + 目标段 + 知识结构/生长控制条收
  // 进一行摘要条；默认展开、per-course 持久化（localStorage，存取注入式可
  // 降级——headerCollapse.ts）。processing（结构生成 / 生长 / 自动准备）
  // **不进折叠判定**——后台运行不剥夺用户折叠控制权；徽章在展开/折叠两态
  // 照常渲染（信息不丢），processingPrimary 只作徽章/次要行渲染源。返回
  // 行 / 检测区 / Tabs 常驻折叠区之外；折叠区是 Tabs 之上的自然流（shrink-0
  // 语义保留，d1 高链不受影响）。折叠态含模型选择等右列控件一并收起——
  // 展开即回，不在摘要条复刻（摘要条只留课程名 + 结构摘要 + processing
  // 徽章 + 展开钮）。
  const [headerCollapsed, setHeaderCollapsed] = useState<boolean>(() =>
    loadGraphHeaderCollapsed(detail.course.id)
  );
  // ── 滚动自动折叠临时层（a1）：auto 折叠 + 用户否决臂。**不落盘**——滚动
  // 深度是视口语境不是偏好，存储层（headerCollapse.ts）只承载手动 chevron
  // 的 f3 持久语义；有效折叠 = persisted ∪ auto（a3 修订：processing 不进
  // 判定）。触发源只挂学习 Tab 正文阅读容器（rAF 节流，输出变化才
  // setState）；否决臂 = auto 折叠态点展开钮，滚回顶部阈值区由状态机复位；
  // 切课 / 切 TabPane / 卸载清零。
  const [scrollAuto, setScrollAuto] = useState({ collapsed: false, override: false });
  // 课程切换重读持久值（useState 初始化只在挂载跑一次）；a1：切课同步清
  // 滚动临时态（临时层不跨课存活）。
  useEffect(() => {
    setHeaderCollapsed(loadGraphHeaderCollapsed(detail.course.id));
    setScrollAuto({ collapsed: false, override: false });
  }, [detail.course.id]);
  // rAF 回调读现态用 ref（事件闭包可能滞后一拍——点击展开与待发 rAF 竞态
  // 时不得用过期 persisted 覆盖否决臂）。
  const headerCollapsedRef = React.useRef(headerCollapsed);
  useEffect(() => {
    headerCollapsedRef.current = headerCollapsed;
  }, [headerCollapsed]);
  const scrollRafRef = React.useRef<number | null>(null);
  const handleReadingScroll = React.useCallback((event: React.UIEvent<HTMLDivElement>) => {
    if (scrollRafRef.current !== null) return;
    // currentTarget 在事件处理外即失效，scrollTop 必须同步捕获。
    const { scrollTop } = event.currentTarget;
    scrollRafRef.current = requestAnimationFrame(() => {
      scrollRafRef.current = null;
      setScrollAuto((prev) => {
        const next = resolveHeaderScrollCollapse({
          scrollTop,
          persisted: headerCollapsedRef.current,
          collapsed: prev.collapsed,
          override: prev.override,
        });
        // 输出不变即复用现态对象——滚动流不逐帧重渲染。
        return next.collapsed === prev.collapsed && next.override === prev.override
          ? prev
          : next;
      });
    });
  }, []);
  // 卸载兜底：取消待发 rAF（组件亡则临时态随之亡）。
  useEffect(
    () => () => {
      if (scrollRafRef.current !== null) cancelAnimationFrame(scrollRafRef.current);
    },
    []
  );
  // 切 TabPane 清临时态（阅读语境切走即弃；学习页签回来后由下一次滚动
  // 重新起步）。
  useEffect(() => {
    setScrollAuto({ collapsed: false, override: false });
  }, [activeTab]);

  // 后台结构生成/生长的 WS 事件触发刷新：结构启动翻出「生成中」徽章、
  // 画完立即上屏、终结（完成/失败/取消）落定状态——思考化之后结构与生长
  // 都要跑分钟级，不刷新用户会以为什么都没发生。
  useGraphGenerationEvents(detail.course.id, () => onRefresh());

  // 自动补批触发②（m10）：工作区加载 → 纯读裁决 → Due 自动补一批（后台）。
  // autoPreparing 是派发窗口的诚实读数，批次运行期仍由 growth_running 表达。
  const { autoPreparing } = useAutoRefill(detail.course.id, onRefresh, model.choice);

  const [selectedLessonId, setSelectedLessonId] = useState<string | null>(
    () => graph?.recommended[0] ?? null
  );

  const isRecommended = useCallback(
    (lessonId: string) => graph?.recommended.includes(lessonId) ?? false,
    [graph]
  );
  const primaryReadyId = graph?.recommended[0] ?? null;
  const primaryLesson = primaryReadyId ? lessonsById.get(primaryReadyId) ?? null : null;

  // 完成节点后推荐首位会推进：内容区自动跟随到下一个应学节点；
  // 用户手动点选不被覆盖（与普通课程工作区的跟随策略一致）。
  const lastRecommendedIdRef = React.useRef<string | null>(primaryReadyId);
  useEffect(() => {
    if (primaryReadyId && primaryReadyId !== lastRecommendedIdRef.current) {
      lastRecommendedIdRef.current = primaryReadyId;
      setSelectedLessonId(primaryReadyId);
    }
  }, [primaryReadyId]);

  // 选中的课时在前端数据里消失时（生长后课程刷新）回退到推荐首位
  const selectedLesson = useMemo(
    () =>
      (selectedLessonId ? lessonsById.get(selectedLessonId) : null) ??
      (primaryReadyId ? lessonsById.get(primaryReadyId) : null) ??
      null,
    [lessonsById, selectedLessonId, primaryReadyId]
  );

  // 任意节点进入学习视图（u8）：软闸建议条「重读正文」次行动与学习记录页签
  // 节点行共用的同一条路径——主推荐卡「点击即进内容」的选中机制原样复用。
  // 选中不限就绪集：lessonsById 覆盖全部节点，被挡/已完成节点照常渲染正文
  // （CONTEXT.md 软闸词条「学习者仍可从历史记录进入任何节点」）；不在本课的
  // id（跨课程供给）no-op，不做假跳转。
  const openNode = useCallback(
    (lessonId: string) => {
      if (!lessonsById.has(lessonId)) return;
      setSelectedLessonId(lessonId);
      setActiveTab('study');
    },
    [lessonsById]
  );

  // ── 软闸行动闭环（u9 R3/R4）：多条 blocked 聚合为一 + 双行动 + 降噪 ──────
  // 薄弱节点 = blocked 的供给节点集（后端已按最差 r 升序、≤3 截断）；多候选
  // 可能共享同一供给节点，按首次出现去重保序。行动裁决（票面机制结论）：
  // r 回升唯一途径 = 复习队列真实推进——主行动开节点集 scoped 复习会话
  // （due_only=false 早练语义），重读正文只是辅助记忆、不推卡，降为次行动。
  const weakNodes = useMemo(() => {
    const seen = new Set<string>();
    const nodes: Array<{ id: string; title: string; r: number; dueCount: number }> = [];
    for (const blocked of graph?.blocked ?? []) {
      if (seen.has(blocked.supplier_lesson_id)) continue;
      seen.add(blocked.supplier_lesson_id);
      nodes.push({
        id: blocked.supplier_lesson_id,
        title: blocked.supplier_title,
        r: blocked.r,
        dueCount: blocked.due_count,
      });
    }
    return nodes;
  }, [graph?.blocked]);
  const weakNodeIds = useMemo(() => weakNodes.map((node) => node.id), [weakNodes]);
  const weakDueTotal = weakNodes.reduce((sum, node) => sum + node.dueCount, 0);
  // 列表首位即最差 r 的供给节点（后端排序保序）——「重读正文」落点。
  const weakestNode = weakNodes[0] ?? null;
  // 降噪（R4）：当前选中节点已在薄弱集里（正在重读正文）时建议条收起——
  // 同一提醒不重复打扰；离开该节点后建议条随选中态恢复。
  const weakBarCollapsed =
    selectedLessonId !== null && weakNodeIds.includes(selectedLessonId);

  // ── 知识结构状态（读侧投影 + 生成中/失败态）─────────────────────────────
  const [structure, setStructure] = useState<LearningStructureView | null>(null);
  const [structureError, setStructureError] = useState<string | null>(null);
  // WS 帧驱动的运行旗（best-effort，不重放——刷新即丢）；对外呈现用下方
  // 与注册表快照行取并集后的 structureRunning。
  const [structureRunningWs, setStructureRunningWs] = useState(false);
  const [regenerating, setRegenerating] = useState(false);
  const [mounting, setMounting] = useState(false);
  const [repairing, setRepairing] = useState(false);
  // 快照轮询终态的接棒柄：指向下方 WS 效应内的 load 闭包（保留课程切换的
  // cancelled 守卫——装载路径只此一份，快照终态面不另写第二条）。
  const structureLoadRef = React.useRef<() => void>(() => undefined);
  // 任务门重算入口（sf4）：身份恒定，多路触发——挂载 / 课程帧 / 课时终态帧再核 /
  // 快照终态 / 409 / 重连——都走它，并在途合并：在途时来的触发不另起请求，合并
  // 成收尾一次，免得同刻重复请求、也免得先发后到的旧快照盖掉新读数。真正的
  // 落定体定义在下方「在途恢复」段，经 ref 取最新：写在它前面的结构生成 / 挂载
  // / 修补三个回调，与只依赖课程 id 的订阅 effect，闭包里捕获的永远是这个恒定
  // 入口——落定体加了依赖，它们也不会读到旧闭包。
  const commitRegistryBusyRef = React.useRef<() => Promise<RegistryBusy>>(async () => ({
    basis: false,
    structure: false,
    mount: false,
    repair: false,
    lessons: new Set(),
  }));
  const [refreshRegistryBusy] = useState(
    () => coalesceInFlight((): Promise<RegistryBusy> => commitRegistryBusyRef.current())
  );

  useEffect(() => {
    let cancelled = false;
    const load = () =>
      learningApi
        .graphStructure(detail.course.id)
        .then((view) => {
          if (cancelled) return;
          setStructure(view);
          setStructureError(null);
          if (view.structure) setStructureRunningWs(false);
          presentStructureOnce(view);
        })
        .catch((loadError) => {
          if (!cancelled) {
            // o1：state 只存 errorMessage 单源映射句，原始报文不进人面。
            setStructureError(errorMessage(t, loadError));
          }
        });
    structureLoadRef.current = load;
    load();
    // 结构生成的开始/终结帧驱动「生成中」状态机，终结即重取投影。
    // 失败必须显式清 running——否则首次生成失败会永久停在「生成中…」
    // （快照仍为 null，load 里无法自行消解）。
    // 修补 / 挂载的终态帧同样重取投影（m2）：定时臂跑起来之后，修补与修补后
    // 重挂会在后台改结构、改挂载——只听生成帧的话，结构图页签会停在修补前
    // 的图和过期的「待重新检查」横幅上，直到用户手动做点什么。这里只重取投
    // 影，不动运行旗（修补 / 挂载的在跑态另有注册表快照与会话旗）。
    const off = ipcBridge.learning.courseGeneration.on((event) => {
      if (event.course_id !== detail.course.id) return;
      if (event.event === 'structure_started') setStructureRunningWs(true);
      if (event.event === 'structure_completed') load();
      if (event.event === 'structure_failed' || event.event === 'structure_cancelled') {
        setStructureRunningWs(false);
        load();
      }
      if (STRUCTURE_ROUND_TERMINAL_FRAMES.has(event.event ?? '')) load();
    });
    // 重连重取（sf4 R-b）：帧不重放，断线期间结构生成 / 修补 / 挂载落地的
    // 改动只能重读投影追上。重连触发的重取走在途合并：抖动期不叠着发。
    const refetch = coalesceInFlight(load);
    const offReconnected = ipcBridge.conversation.reconnected.on(() => void refetch());
    return () => {
      cancelled = true;
      off();
      offReconnected();
    };
  }, [detail.course.id, t]);

  const regenerateStructure = useCallback(async () => {
    setRegenerating(true);
    try {
      setStructureRunningWs(true);
      await learningApi.regenerateGraphStructure(detail.course.id, {
        provider_id: model.choice?.provider_id,
        model: model.choice?.model,
      });
    } catch (actionError) {
      setStructureRunningWs(false);
      // g3 冲突显性化：生成进行中重复触发 = 后端 409 → 非阻塞 toast 明确
      // 反馈（此前 200 kicked=true 静默吞掉，「生成中」Tag 卡死到刷新）；
      // 其余失败同样走非阻塞 toast（c2 口径，o1 收编：错误文案由
      // errorMessage 单源映射，不再强弹窗打断）。
      // sf5：专门句只给「同类生成确实在跑」（isGenerationConflict，报文含
      // already running）；其它 409（已归档 / 未配置 / 已取消…）走 errorMessage
      // 按原因码映射——此前任何 409 都说「结构生成已在进行中」。
      if (isGenerationConflict(actionError)) {
        Message.warning(t('learning.learningGraphStructureConflict'));
        // 任一 409 之后重算任务门（sf4 R-a）：挡回的真相多半是结构任务已在
        // 跑（别的页签 / 断线窗口里开的）——注册表行跟上，徽章回到「生成中」，
        // 而不是留着「尚未生成 + 可点」等人再点一次。
        void refreshRegistryBusy();
      } else {
        // F2：失败 toast 带各自动作标题（notify 面原生 title 两行），不再
        // 五处同文分不清哪个动作失败；正文仍是 errorMessage 单源映射句。
        Message.error({
          title: t('learning.learningGraphStructureFailed'),
          content: errorMessage(t, actionError),
        });
      }
    } finally {
      setRegenerating(false);
    }
  }, [detail.course.id, model.choice, t]);

  // 结构投影重取（回合命令完成后的刷新面）；失败静默保留旧投影。
  const refetchStructure = useCallback(async () => {
    await learningApi
      .graphStructure(detail.course.id)
      .then((view) => setStructure(view))
      .catch(() => undefined);
  }, [detail.course.id]);

  // ── 结构图自动呈现（c5）：「生成完成后至少呈现给用户一次」───────────────
  // 在场臂：WS structure_completed 到达时呈现（建课跳转后生长跑完的路径）；
  // 离场臂：挂载拉到「零节点 + 有新结构」时呈现（用户在生成期间退出，回来
  // 只走 HTTP 的路径）。水位 = localStorage 持久的结构 generated_at——重生成
  // 出新结构（时间戳更新）值得再呈现一次，同一次生成绝不重复抢焦点；用户
  // 已在结构图 Tab 视为已呈现。
  const structurePresentingRef = React.useRef(false);
  const presentStructureOnce = useCallback(
    (view: LearningStructureView) => {
      const generatedAt = view.generated_at;
      if (!shouldPresentStructure(loadStructurePresentedWatermark(detail.course.id), generatedAt)) {
        return;
      }
      if (generatedAt !== null) saveStructurePresentedWatermark(detail.course.id, generatedAt);
      if (structurePresentingRef.current) return;
      structurePresentingRef.current = true;
      setActiveTab((current) => {
        if (current === 'structure') return current;
        Message.info(t('learning.learningGraphStructureReadyToast'));
        return 'structure';
      });
    },
    [detail.course.id, t]
  );

  // 离场兜底臂（见 presentStructureOnce 注释）：仅当本课没有任何节点（零节
  // 点 = 首批未生长 = 生成期最可能离场的形态）且拉到新结构时触发一次。

  // 结构挂载回合（j08）：同步命令，完成后重取投影（挂载三态段随之刷新）。
  const mountStructure = useCallback(async () => {
    setMounting(true);
    markInFlight(`mount:${detail.course.id}`);
    try {
      await learningApi.mountStructure(detail.course.id);
      await refetchStructure();
    } catch (actionError) {
      if (isGenerationConflict(actionError, `learning-mount-${detail.course.id}`)) {
        // 槽锁 409（sf4 R-a）：挡回的真相是挂载任务已在跑——非阻塞提示 +
        // 重拉投影，注册表读数由下方 finally 的落定重算跟上。
        Message.info(t('learning.inflightTaskToast'));
        await refetchStructure();
      } else {
        // 强弹窗降级为非阻塞 toast（o1 收编，与同文件其它动作一致）；
        // F2：带各自动作标题。
        Message.error({
          title: t('learning.learningGraphMountFailed'),
          content: errorMessage(t, actionError),
        });
      }
    } finally {
      clearInFlight(`mount:${detail.course.id}`);
      setMounting(false);
      // 落定重算（sf4 并入 sf6，declareBasis 同款收尾）：终态帧可能先于本
      // 响应到达——帧触发的重算读到未清的会话在途标记，把 registryBusy.mount
      // 钉在「在途」；这里清标记后补一次重算，否则按钮转圈到重挂。409 臂的
      // 重算需求也由它覆盖（标记已清，注册表行照常并入）。
      void refreshRegistryBusy();
    }
  }, [detail.course.id, refetchStructure, refreshRegistryBusy, t]);

  // 结构修补回合（j09）：按留痕与观察修补结构；皆空时后端如实 skipped。
  const repairStructure = useCallback(async () => {
    setRepairing(true);
    markInFlight(`repair:${detail.course.id}`);
    try {
      const summary = await learningApi.repairStructure(detail.course.id);
      if (summary.status === 'noop') {
        Modal.info({ title: t('learning.learningGraphRepairNoop') });
      }
      await refetchStructure();
    } catch (actionError) {
      if (isGenerationConflict(actionError, `learning-repair-${detail.course.id}`)) {
        // 槽锁 409（sf4 R-a）：同挂载——提示 + 重拉投影，读数由 finally 跟上。
        Message.info(t('learning.inflightTaskToast'));
        await refetchStructure();
      } else {
        // 强弹窗降级为非阻塞 toast（o1 收编，与同文件其它动作一致）；
        // F2：带各自动作标题。
        Message.error({
          title: t('learning.learningGraphRepairFailed'),
          content: errorMessage(t, actionError),
        });
      }
    } finally {
      clearInFlight(`repair:${detail.course.id}`);
      setRepairing(false);
      // 落定重算（sf4 并入 sf6）：同挂载——终态帧先到时帧触发的重算读到
      // 未清的会话标记，这里清标记后补算一次。
      void refreshRegistryBusy();
    }
  }, [detail.course.id, refetchStructure, refreshRegistryBusy, t]);

  // ── 在途恢复（d6/d7）：组件本地在途态随路由卸载即丢——服务端真相（生成
  // 任务注册表快照）∪ 会话级 pending 标记取并集，挂载与课程事件帧时重算。
  // 声明（d6 起 basis_declare 也进注册表）/挂载/修补按 course 匹配，课时内容
  // 生成按 node_id（= lessonId）匹配。
  const [registryBusy, setRegistryBusy] = useState<RegistryBusy>({
    basis: false,
    structure: false,
    mount: false,
    repair: false,
    lessons: new Set(),
  });
  // 重算的请求-落定体：会话级在途先同步置位，快照回来再并上注册表行；落定后
  // 返回读数（终态帧后的再核要判「这个课时是否仍在途」，见下方订阅）。
  const commitRegistryBusy = useCallback(async (): Promise<RegistryBusy> => {
    const courseId = detail.course.id;
    const sessionBasis = isInFlight(`basis:${courseId}`);
    const sessionMount = isInFlight(`mount:${courseId}`);
    const sessionRepair = isInFlight(`repair:${courseId}`);
    const sessionLessons = inFlightIdsWithPrefix(`lesson:${courseId}:`);
    const sessionOnly: RegistryBusy = {
      basis: sessionBasis,
      structure: false,
      mount: sessionMount,
      repair: sessionRepair,
      lessons: sessionLessons,
    };
    setRegistryBusy(sessionOnly);
    try {
      const tasks = await learningApi.generationTasks();
      const active = tasks.filter(
        (task) =>
          task.course_id === courseId && (task.state === 'running' || task.state === 'queued')
      );
      const settled: RegistryBusy = {
        basis: sessionBasis || active.some((task) => task.kind === 'basis_declare'),
        // structure 类补位（G3 失忆面）：d7 的 active 过滤四类恰好漏了本尊
        // ——刷新后结构明明在跑却呈现「尚未生成 + 可点生成按钮（点了才
        // 409）」。快照行即服务端真相，用与读数轮询同源的判定。
        structure: hasActiveStructureRow(tasks, courseId),
        mount: sessionMount || active.some((task) => task.kind === 'structure_mount'),
        repair: sessionRepair || active.some((task) => task.kind === 'structure_repair'),
        lessons: new Set([
          ...sessionLessons,
          ...active
            .filter((task) => task.kind === 'lesson' && task.node_id)
            .map((task) => task.node_id as string),
        ]),
      };
      setRegistryBusy(settled);
      return settled;
    } catch {
      // 快照不可达：保留会话级 pending（上方已先按 session 置位）。
      return sessionOnly;
    }
  }, [detail.course.id]);
  // 落定体交给恒定入口（定义见上方 refreshRegistryBusy 处）。
  commitRegistryBusyRef.current = commitRegistryBusy;
  // 挂载即重算；令牌 bump（课时生成吃到 409）同样重算（sf4 R-a）。
  useEffect(() => {
    void refreshRegistryBusy();
  }, [refreshRegistryBusy, taskGateResyncToken]);
  // 任务门重同步订阅（sf4 R-a / R-b + ac1）：
  // - 课时通道终态帧 → 重算 + 注册表落定前的有限再核。课时生成在跑时离开再返
  //   回，挂载时按注册表记为忙；任务落定后只有这一路通知到达（轮询随页面卸载
  //   已中止）——听到即重算，否则失败 / 取消后按钮一直转圈到重挂；若是
  //   `completed` 终态帧，后端保证先 `persist_lesson_output` 落库再广播，
  //   注册表确认该课时已出队后立即触发 `onRefresh()` 让 `lesson.generated` 翻真。
  // - 重连成功 → 重算：断线期间的帧不重放，注册表行只能重取追上。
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
        const busy = await refreshRegistryBusy();
        if (disposed) return;
        if (!busy.lessons.has(lessonId)) {
          if (isCompleted) onRefreshRef.current();
          return;
        }
      }
    };
    const off = ipcBridge.learning.lessonGeneration.on((event) => {
      if (!TERMINAL_PHASES.has(event.phase)) return;
      const lessonId = event.lesson_id;
      // 课时帧不带 course_id：按本课节点集归属过滤，别的课的终态帧不重算。
      if (lessonId === undefined || !lessonsByIdRef.current.has(lessonId)) return;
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
  }, [detail.course.id, refreshRegistryBusy]);

  // structureRunning 三源并集（G3）：WS 旗（不重放，刷新即丢）∪ 注册表快照
  // 行（上字段补位）。既有 load() 消解不动（投影非空才清 WS 旗）；快照源
  // 随终态行出集自然落定（WS 终态帧触发的注册表重算 + 下方轮询终态接棒）。
  const structureRunning = structureRunningWs || registryBusy.structure;

  // ── 结构生成实时读数（G2 哑巴面修复）：running 期间 5s 轮询任务快照，
  // attempt/elapsed 全取服务端真相（不自算钟）；快照缺行或 attempt 未回写
  // → 回退静态「生成中…」；快照不可达保留现值不臆造（c2 收敛轮询纪律）。
  // 快照终态接棒语义对齐 WS 终态臂：failed/cancelled 显式清旗（快照 null
  // 无法自行消解），done 由 load 按投影非空消解；注册表并集随终态行出集
  // 同步重算。
  const [structureReadout, setStructureReadout] = useState<StructureReadout | null>(null);
  useEffect(() => {
    if (!structureRunning) {
      setStructureReadout(null);
      return undefined;
    }
    return startStructureReadoutPolling({
      courseId: detail.course.id,
      fetchTasks: () => learningApi.generationTasks(),
      onReadout: setStructureReadout,
      onTerminal: (state) => {
        if (state === 'failed' || state === 'cancelled') setStructureRunningWs(false);
        void refreshRegistryBusy();
        structureLoadRef.current();
      },
    });
  }, [structureRunning, detail.course.id, refreshRegistryBusy]);
  // 徽章文案机面（c3 契约）：读数在 → 插值键；缺 → 静态「生成中…」。
  const structureBadge = structureBadgeCopy(structureReadout);

  // ── 已会声明（Declared Known，m2）：读数 + 一次性声明（c3 起产品面无撤销
  // 入口；后端 DELETE /basis 留作纠错通道）──────────────────────────────
  const [basis, setBasis] = useState<BasisView | null>(null);
  const [declaringBasis, setDeclaringBasis] = useState(false);
  // 声明在途合成（d6）：本地发起态 ∪ 会话 pending ∪ 注册表快照——切页重挂
  // 载后三者任一为真即恢复 loading/不可点，竞态双击不再发生。
  const basisDeclareBusy =
    declaringBasis ||
    registryBusy.basis ||
    isInFlight(`basis:${detail.course.id}`);
  // 草稿勾选（c1）：工作区单持，学习 Tab 声明窗口与结构图 Tab 两个过门自检
  // 挂载点共享同一份——切 Tab 不丢；声明成功后清空，失败保留。
  const [basisDraftChecked, setBasisDraftChecked] = useState<string[]>([]);

  useEffect(() => {
    let cancelled = false;
    const load = () =>
      learningApi
        .basisView(detail.course.id)
        .then((view) => {
          if (!cancelled) setBasis(view);
        })
        .catch(() => {
          // 读数缺席不挡结构 Tab：保留 null（声明入口按未声明渲染）。
          if (!cancelled) setBasis(null);
        });
    load();
    // 声明/生长经 WS course-generation 流（basis_declared 复用既有事件面）
    // 驱动重拉；后端纠错通道撤销（basis_revoked）同样会被读数接住。
    const off = ipcBridge.learning.courseGeneration.on((event) => {
      if (event.course_id === detail.course.id) {
        load();
        // 任一课程帧都可能改变注册表在途面（basis_declared / mount/repair
        // 终态帧等）——重算派生（d6/d7）。重算入口身份恒定（见其定义处）：
        // 本 effect 只随课程 id 重建，不会读到旧闭包。
        void refreshRegistryBusy();
      }
    });
    // 重连重取（sf4 R-b）：同上，声明 / 撤销若落在断线窗口里只能重读追上
    // （重连触发的重取走在途合并）。
    const refetch = coalesceInFlight(load);
    const offReconnected = ipcBridge.conversation.reconnected.on(() => void refetch());
    return () => {
      cancelled = true;
      off();
      offReconnected();
    };
  }, [detail.course.id, refreshRegistryBusy]);

  const declareBasis = useCallback(
    async (doors: string[]) => {
      setDeclaringBasis(true);
      markInFlight(`basis:${detail.course.id}`);
      try {
        const result = await learningApi.declareBasis(detail.course.id, doors, model.choice);
        setBasisDraftChecked([]);
        // 声明反馈走非阻塞 toast（c2）：阻塞弹窗叠在冻结展示上是二次打断；
        // 失败保持 Modal——需要用户看见并处置。
        if (result.noop) {
          Message.info(t('learning.learningGraphBasisDeclareNoop'));
        } else {
          // o4：成功 toast 只报数量——门口 id 串与块 slug 串不再内插上屏
          // （与 GateCoverage 已声明行同口径；铸出/复用计数随 o2 口语化版
          // 本文退出用户面）。
          Message.success(
            t('learning.learningGraphBasisDeclareDone', {
              doorsCount: result.doors.length,
              blocksCount: result.blocks.length,
            })
          );
        }
        const view = await learningApi.basisView(detail.course.id);
        setBasis(view);
        // 声明改就绪集/推荐集（声明概念按能教计）：立即重拉课程详情，调度
        // 效果当场可见，而不是等下次无关刷新。
        onRefresh();
      } catch (actionError) {
        if (conflictReasonKind(actionError) === 'generation.cancelled') {
          // 用户取消（sf10 R-c）：queued 排队取消与 running 真取消（任务体认
          // token）都以此收尾——中性提示「未写入、可重发」，不弹红色失败；
          // 读数重拉由取消帧（basis_declare_cancelled）与 finally 的注册表
          // 重算接手，这里再兜一次读数。
          Message.info(t('learning.learningGraphBasisDeclareCancelled'));
          const view = await learningApi.basisView(detail.course.id).catch(() => null);
          if (view) setBasis(view);
        } else if (isGenerationConflict(actionError, `basis-declare-${detail.course.id}`)) {
          // 槽锁 409（d6）：原始请求还在后台跑（切页重挂载后的竞态双击）——
          // 非阻塞提示 + 重拉读数，不弹原始 JSON 错误。
          Message.info(t('learning.inflightBasisToast'));
          const view = await learningApi.basisView(detail.course.id).catch(() => null);
          if (view) setBasis(view);
        } else {
          // 强弹窗降级为非阻塞 toast（o1 收编，与同文件其它动作一致）；
          // F2：带各自动作标题。
          Message.error({
            title: t('learning.learningGraphBasisDeclareFailed'),
            content: errorMessage(t, actionError),
          });
        }
      } finally {
        clearInFlight(`basis:${detail.course.id}`);
        setDeclaringBasis(false);
        void refreshRegistryBusy();
      }
    },
    [detail.course.id, model.choice, onRefresh, refreshRegistryBusy, t]
  );

  // 声明取消（sf10 R-c）：复用按任务键取消端点。键取自取消时刻的快照（终态
  // 行会被重发替换，不持旧键）；queued 与 running 都能取消——排队取消由
  // 等闸等待者醒来收口（零执行），在跑取消由任务体的检查点/竞速收口（整单
  // 零写入）。
  const [cancellingBasis, setCancellingBasis] = useState(false);
  const cancelBasisDeclare = useCallback(async () => {
    setCancellingBasis(true);
    try {
      const tasks = await learningApi.generationTasks();
      const task = tasks.find(
        (row) =>
          row.course_id === detail.course.id &&
          row.kind === 'basis_declare' &&
          (row.state === 'running' || row.state === 'queued')
      );
      if (task) await learningApi.cancelGenerationTask(task.key);
    } catch (cancelError) {
      Message.error(errorMessage(t, cancelError));
    } finally {
      setCancellingBasis(false);
      void refreshRegistryBusy();
    }
  }, [detail.course.id, refreshRegistryBusy, t]);

  // ── 手动补充节点 ────────────────────────────────────────────────────────
  const [growing, setGrowing] = useState(false);
  const grow = useCallback(async () => {
    setGrowing(true);
    markInFlight(`grow:${detail.course.id}`);
    try {
      await learningApi.growGraph(detail.course.id, undefined, model.choice);
      onRefresh();
    } catch (actionError) {
      if (isGenerationConflict(actionError, `graph-growth-${detail.course.id}`)) {
        Message.info(t('learning.inflightTaskToast'));
        onRefresh();
      } else {
        // 强弹窗降级为非阻塞 toast（o1 收编，与同文件其它动作一致）；
        // F2：带各自动作标题。
        Message.error({
          title: t('learning.learningGraphGrowFailed'),
          content: errorMessage(t, actionError),
        });
      }
    } finally {
      clearInFlight(`grow:${detail.course.id}`);
      setGrowing(false);
    }
  }, [detail.course.id, model.choice, onRefresh, t]);

  if (!graph) {
    return <Empty description={t('learning.learningGraphEmpty')} />;
  }
  const readyCount = graph.ready_count;
  const readyStockFull = readyCount >= graph.ready_target;
  // sf20 前置缺口：选中课时的 (候选, 供给) 缺口行——只提示不挡（不进就绪
  // 谓词、零重排）。`?? []` 是对旧快照/强转夹具的宽容读取（DTO 镜像手工
  // 维护，字段自 sf20 起才下发）。
  const selectedGaps = (graph.prerequisite_gaps ?? []).filter(
    (gapRow) => gapRow.lesson_id === selectedLesson?.id
  );

  // ── 空态分叉（sf22 R-a）：推荐集为空时的如实分诊 ──────────────────────
  // 零节点走 DeclarationWindow，不在此列。旧句「暂无可学的节点」一句兜三种
  // 情况且无出路——按真实原因分诊（影响面复核订正节）：
  // ① 全部 completed → 「本课已学完」（终态最强，优先级最高）；
  // ② 被 R 软闸挡住（graph.blocked 非空——订正节：数据源是 blocked 而非
  //    sf20 的 prerequisite_gaps，后者只提示不挡）→ 指向薄弱供给节点 +
  //    「复习薄弱节点」行动入口（行动口在内容区主推荐卡内，不依赖可折叠
  //    头部可见——折叠头部藏不住出路）；
  // ③ 满足集含 skipped（satisfies = Completed ∨ Skipped，models.rs）→
  //    中性兜底（R11：如实，不说「学完」）；
  // ④ 兜底旧句：以上皆非的残局（图数据在途 / 不一致）照旧如实呈现。
  const lessonStatuses = lessons.map((lesson) => lesson.status);
  const allLessonsCompleted =
    lessonStatuses.length > 0 && lessonStatuses.every((status) => status === 'completed');
  const allLessonsSatisfied =
    lessonStatuses.length > 0 &&
    lessonStatuses.every((status) => status === 'completed' || status === 'skipped');
  const readyEmptyBlocked =
    !allLessonsCompleted && graph.blocked.length > 0 && weakNodes.length > 0;
  const readyEmptyDescription = allLessonsCompleted
    ? t('learning.learningGraphReadyCompleted')
    : readyEmptyBlocked
      ? t('learning.learningGraphReadyBlocked', {
          nodes: weakNodes.map((node) => node.title).join(t('learning.listSeparator')),
        })
      : allLessonsSatisfied
        ? t('learning.learningGraphReadySkipped')
        : t('learning.learningGraphReadyEmpty');

  // ── 顶条单一状态徽章（o6 呈现收敛）：结构生成 / 生长 / 自动准备三个
  // processing 态此前可并排亮三个 Tag——现在按优先级（结构生成 > 生长 >
  // 自动准备）只亮一个，一行只讲一件事。v2 的实时读数徽章仍是结构态的
  // 呈现载体；v3 Pill、v4 卡片结构态行零回改。被压后的态与静态结构摘要
  // 转顶条下方次要行——只收纳不删信息。
  const processingPrimary: 'structure' | 'growth' | 'auto' | null = structureRunning
    ? 'structure'
    : graph.growth_running
      ? 'growth'
      : autoPreparing
        ? 'auto'
        : null;
  const structureSummaryText = structure?.structure
    ? t('learning.learningGraphStructureSummary', {
        spines: structure.structure.spines.length,
        blocks: structure.structure.blocks.length,
        doors: structure.terrain?.doors.length ?? 0,
      }) +
      (structure.generated_at
        ? ` · ${new Date(structure.generated_at).toLocaleString()}`
        : '')
    : null;
  const processingSecondaryParts: string[] = [];
  if (processingPrimary !== null) {
    if (graph.growth_running && processingPrimary !== 'growth') {
      processingSecondaryParts.push(t('learning.learningGraphAddingNodes'));
    }
    if (autoPreparing && processingPrimary !== 'auto') {
      processingSecondaryParts.push(t('learning.learningGraphAutoPreparing'));
    }
    // 处理徽章在场时加载失败句让位降级为次要行（仍可见，不丢）。
    if (structureError) {
      processingSecondaryParts.push(t('learning.learningGraphStructureLoadFailed'));
    }
    if (structureSummaryText) processingSecondaryParts.push(structureSummaryText);
  }
  const processingSecondaryLine = processingSecondaryParts.join(' · ');

  // S2 共享徽章渲染面：processingPrimary 三分支（结构生成实时读数徽章 /
  // 生长 / 自动准备）的 Tag 装配——展开头部与折叠摘要条两处消费同一份，
  // 不再复制三元级联。null = 无 processing 态（展开臂落到结构读数链，
  // 折叠臂不渲染）。渲染结果与抽离前逐字节一致。
  const processingBadge =
    processingPrimary === 'structure' ? (
      // v2 实时读数徽章：文案与插值仍出自 structureBadge（数据源不动）。
      <ProcessingStateTag>
        {t(structureBadge.key, 'vars' in structureBadge ? structureBadge.vars : undefined)}
      </ProcessingStateTag>
    ) : processingPrimary === 'growth' ? (
      <ProcessingStateTag>{t('learning.learningGraphAddingNodes')}</ProcessingStateTag>
    ) : processingPrimary === 'auto' ? (
      <ProcessingStateTag>{t('learning.learningGraphAutoPreparing')}</ProcessingStateTag>
    ) : null;

  // ── 头部折叠派生面（f3 Q5；a3 修订 + a1 临时层合并）：processing 不再是
  // 否决输入——后台运行（结构生成 / 生长 / 自动准备，含本地 growing 在途）
  // 不强制展开、不禁用折叠钮；徽章两态照常渲染（强制展开的初衷已由摘要条
  // 自身兜底徽章满足），processingPrimary 保留作徽章/次要行渲染源。
  // 有效折叠 = persisted ∪ auto（滚动临时层，a1）。
  const headerExpanded = !(headerCollapsed || scrollAuto.collapsed);
  const collapseHeader = () => {
    if (headerExpanded) {
      // 展开 → 折叠：手动 chevron 走 f3 持久层语义（偏好落盘），临时态清零。
      saveGraphHeaderCollapsed(detail.course.id, true);
      setHeaderCollapsed(true);
      setScrollAuto({ collapsed: false, override: false });
    } else {
      // 折叠 → 展开：清持久条目；从 auto 折叠态点出 → 否决臂置位（本滚动
      // 周期压制自动折叠，滚回顶部阈值区由状态机复位）。
      saveGraphHeaderCollapsed(detail.course.id, false);
      setHeaderCollapsed(false);
      setScrollAuto((prev) =>
        prev.collapsed ? { collapsed: false, override: true } : { ...prev, collapsed: false }
      );
    }
  };
  // 摘要条文本：结构就绪 → structureSummaryText；读侧其余态（失败 / 拉取
  // 中 / 未生成）复用结构条同名案文——折叠不吞状态，只收版面。
  const headerSummaryText =
    structureSummaryText ??
    (structureError
      ? t('learning.learningGraphStructureLoadFailed')
      : structure === null
        ? t('learning.learningGraphStructureTitle')
        : t('learning.learningGraphStructureMissing'));

  // 离场兜底臂挂载（零节点 + 拉到新结构 → 呈现一次；见 presentStructureOnce）。
  const zeroNodesAutoPresentedRef = React.useRef(false);
  useEffect(() => {
    if (!zeroNodes || zeroNodesAutoPresentedRef.current || structure === null) return;
    zeroNodesAutoPresentedRef.current = true;
    presentStructureOnce(structure);
  }, [zeroNodes, structure, presentStructureOnce]);

  return (
    <div className='app-page-shell h-full w-full box-border overflow-y-auto'>
      <div
        className={`mx-auto flex h-full w-full flex-col gap-10px ${contentColumnWidth(wideContent, STANDARD_GRAPH_MAX_WIDTH)}`}
      >
      {/* 头部：返回 + 标题/Beta + 学习目标 + 模型选择（对齐传统课程工作区）。
          f3 Q5：标题块 + 目标段 + 知识结构/生长控制条（含软闸 Alert）收进可
          折叠头部——默认展开、per-course 持久化（a3 修订：processing 不再
          强制展开，徽章两态照常渲染）；收起后一行摘要条（课程名 + 结构摘要
          + 展开钮）。返回行常驻折叠区之外。 */}
      <Button type='text' className='self-start !px-0' onClick={onBack}>
        {t('learning.back')}
      </Button>
      {headerExpanded ? (
      <React.Fragment>
      <div className='flex flex-wrap items-start justify-between gap-12px'>
        <div className='min-w-0 flex-1'>
          <div className='flex items-center gap-8px'>
            {/* a2 重修（真机 FAIL 教训）：收起钮从标题左侧裸图标移到行尾
                右侧控件排 + 文字标签「收起头部」（icon+text，与折叠态展
                开钮同处行尾——两钮同侧，位置规则「切换恒在行尾」）。 */}
            <Title heading={3} className='!m-0'>
              {detail.course.title}
            </Title>
            <Tag size='small' color='orangered' className='!mx-0 shrink-0'>
              {t('learning.learningGraphBeta')}
            </Tag>
            {!detail.course.enabled && <CourseArchivedBadge />}
            {/* 容量聚合（y07）：图课程同样可见「N 节超载」；0 = 零版面
                （内容级纯读计数，不暴露任何用户的选择） */}
            {overloadedBadgeCount(detail.overloaded_lessons) !== null && (
              <Tooltip content={t('learning.capacityOverloadedHint')}>
                <Tag color='orange' className='!mx-0 shrink-0'>
                  {t('learning.capacityOverloadedCount', {
                    count: detail.overloaded_lessons,
                  })}
                </Tag>
              </Tooltip>
            )}
          </div>
          {/* f3 Q6 目标段去重：goal trim 后与 title 逐字相同（建课时逐字
              复读标题的常见形态）不渲染——白占一行 ~60px；不做相似度阈值。 */}
          {graph.goal.trim() !== '' && graph.goal.trim() !== detail.course.title.trim() && (
            <Paragraph className='!mb-0 !mt-4px text-t-secondary'>{graph.goal}</Paragraph>
          )}
        </div>
        <div className='flex shrink-0 items-center gap-8px'>
          {/* a2 重修：收起钮=行尾控件排首位的文字钮（icon+text）——裸图标
              真机 FAIL（不显眼），文字标签根治发现性；展开态与折叠态的
              切换钮统一行尾右侧。 */}
          <Button
            size='small'
            type='text'
            aria-label={t('learning.learningGraphHeaderCollapse')}
            aria-expanded={true}
            onClick={collapseHeader}
          >
            <span className='flex items-center gap-4px'>
              <IconDown className='shrink-0 text-14px' />
              {t('learning.learningGraphHeaderCollapse')}
            </span>
          </Button>
          {!detail.course.enabled && (
            <Button
              size='small'
              type='primary'
              onClick={() => {
                learningApi
                  .restoreCourse(detail.course.id)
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
          <CourseRenameButton course={detail.course} onChanged={onRefresh} size='small' />
          <ContentWidthToggle />
          <LearningModelSelector
            choice={model.choice}
            onChange={(choice) => void model.setChoice(choice)}
            size='small'
          />
        </div>
      </div>

      {/* 知识结构状态 + 补充节点（生长控制条） */}
      <div className='flex flex-col gap-8px rounded-10px border-1 border-solid border-[var(--color-border-2)] bg-[var(--color-bg-2)] p-12px'>
        <div className='flex flex-wrap items-center gap-8px'>
          <Text bold className='text-13px'>
            {t('learning.learningGraphStructureTitle')}
          </Text>
          {processingBadge !== null ? (
            processingBadge
          ) : structureError ? (
            <Text type='secondary' className='text-12px'>
              {t('learning.learningGraphStructureLoadFailed')}
            </Text>
          ) : structure === null ? (
            <Spin size={12} />
          ) : structure.structure ? (
            <Text type='secondary' className='text-12px'>
              {structureSummaryText}
            </Text>
          ) : (
            <Text type='secondary' className='text-12px'>
              {t('learning.learningGraphStructureMissing')}
            </Text>
          )}
          {/* 重生成已从产品面移除（d3，用户裁决：重生成遗留问题太多）——仅在
              结构缺失/失败时保留首次「生成」入口（失败重试路径）；后端
              regenerate 端点保留作纠错通道。 */}
          {structure !== null && !structure.structure && (
            <Button
              size='mini'
              type='text'
              loading={regenerating}
              disabled={regenerating || structureRunning || busyId !== null}
              onClick={() => void regenerateStructure()}
            >
              {t('learning.learningGraphStructureGenerate')}
            </Button>
          )}
          <span className='flex-1' />
          <Button
            size='small'
            type='primary'
            loading={growing || graph.growth_running}
            // growth_running 是服务端真相（d7）：切页往返后本地 growing 已丢，
            // 服务端在跑的生长批次照样禁用补充节点（防槽锁 409 双击）。
            // structureRunning 同防呆（G5）：结构生成期间显式生长恒过后端
            // 零节点停摆臂（e3/m10 只拦自动臂），按钮侧先关闸。
            disabled={growing || graph.growth_running || busyId !== null || structureRunning}
            onClick={() => void grow()}
          >
            {readyStockFull
              ? t('learning.learningGraphGrowReady')
              : t('learning.learningGraphGrow', {
                  ready: readyCount,
                  target: graph.ready_target,
                })}
          </Button>
        </div>
        {/* o6 次要行：主徽章占用顶条后，被压后的 processing 态与静态结构
            摘要转纯文字次要行——信息不丢，但不再与主徽章抢一行。 */}
        {processingSecondaryLine !== '' && (
          <Text type='secondary' className='text-12px'>
            {processingSecondaryLine}
          </Text>
        )}
        {/* 尚未生成时的说明（生成按钮在上一行；生成中不显示） */}
        {!structureRunning && structure !== null && !structure.structure && !structureError && (
          <Text type='secondary' className='text-12px'>
            {t('learning.learningGraphStructureHint')}
          </Text>
        )}
        {/* R 软闸建议条（u9 R3 聚合为一）：结构就绪但供给节点已遗忘
            （ADR-0009 Amendment 1）。多条 blocked 合并一条——薄弱节点按最差
            r 升序列名（listSeparator 随语言）；主行动「复习薄弱节点」开节点
            集 scoped 复习会话（due_only=false 早练语义——r 回升唯一途径是
            复习队列真实推进）；次行动「重读正文」= u8 既有 openNode 跳转
            （辅助记忆不推卡，降为次钮；最差供给节点不在本课——跨课程供给
            ——时不出，不做假跳转，主行动不受此限）。文案事实分支（R4）：
            due_count 求和 > 0 报到期数，= 0 呈早练语境。降噪：选中节点已在
            薄弱集（正在重读正文）时整条收起。 */}
        {!weakBarCollapsed && weakestNode !== null && (
          <Alert
            type='warning'
            content={t('learning.learningGraphWeakAdvice', {
              nodes: weakNodes.map((node) => node.title).join(t('learning.listSeparator')),
              percent: Math.round(weakestNode.r * 100),
              dueText:
                weakDueTotal > 0
                  ? t('learning.learningGraphWeakAdviceDue', { count: weakDueTotal })
                  : t('learning.learningGraphWeakAdviceNotDue'),
            })}
            action={
              <span className='flex items-center gap-4px'>
                <Button
                  size='mini'
                  type='primary'
                  className='!px-6px'
                  loading={busyId === 'review-session'}
                  disabled={busyId !== null && busyId !== 'review-session'}
                  onClick={() => onStartWeakReview(weakNodeIds)}
                >
                  {t('learning.learningGraphWeakReviewAction')}
                </Button>
                {lessonsById.has(weakestNode.id) && (
                  <Button
                    size='mini'
                    type='text'
                    className='!px-0'
                    onClick={() => openNode(weakestNode.id)}
                  >
                    {t('learning.learningGraphWeakRereadAction')}
                  </Button>
                )}
              </span>
            }
          />
        )}
      </div>
      </React.Fragment>
      ) : (
      /* 折叠摘要条（f3 Q5；a3 修订；a2 重修）：一行收纳标题块 + 目标段 +
          结构/生长控制条。课程名（truncate）+ 结构摘要（structureSummaryText；
          读侧其余态复用结构条文案，折叠不吞状态）+ processing 徽章（后台
          运行时在此兜底渲染——徽章不被折叠吞）+ 展开钮。a2 重修（真机
          FAIL 教训）：裸图标改 icon+text 文字钮「展开头部」置于行尾——
          与展开态收起钮同处行尾右侧，切换恒在行尾；文字标签根治发现性。
          shrink-0 自然流于 Tabs 之上（d1 高链不变）；钮恒可点（a3：后台
          运行不禁用）。 */
      <div className='flex shrink-0 flex-wrap items-center gap-8px'>
        <span className='min-w-0 max-w-360px truncate text-[var(--color-text-1)]'>
          {detail.course.title}
        </span>
        {processingBadge}
        <Text type='secondary' className='min-w-0 text-12px'>
          {headerSummaryText}
        </Text>
        <Button
          type='text'
          size='small'
          aria-label={t('learning.learningGraphHeaderExpand')}
          aria-expanded={false}
          onClick={collapseHeader}
        >
          <span className='flex items-center gap-4px'>
            <IconRight className='shrink-0 text-14px' />
            {t('learning.learningGraphHeaderExpand')}
          </span>
        </Button>
      </div>
      )}

      {/* 知识检测入口（u10 R5 上移页签头部区；f3 Q4 改版——due 判定上提，
          not-due 整段不渲染）：未到期时语境句 + 入口卡 ≈100px 纯死空间，
          无任何可执行动作，整段让位正文；due 时整卡自然出现，「已就绪」
          主信号由学习首页横幅承担（u10 R2 点行直开检测会话）。正式替代
          u10 R5「入口恒可见」摆位。读数经 progress 外供下发（工作区已拉，
          卡内不再双请求）；QuizEntryCard 本体语义不动（CourseWorkspace 挂
          点原样）。存在性语义沿用：归档 / 零节点不渲染也不拉读数。挂点
          仍在折叠区之外、Tabs 之上（shrink-0 自然流，d1 高链不变）。 */}
      {quizEntryRenderable && quizProgress?.due === true && (
        <section className='flex shrink-0 flex-col gap-4px'>
          <Text type='secondary' className='text-12px'>
            {t('learning.quizGraphEntryContext')}
          </Text>
          <QuizEntryCard
            courseId={detail.course.id}
            refreshToken={quizProgressToken}
            onStartQuiz={onStartQuiz}
            progress={quizProgress}
          />
        </section>
      )}

      {/* 内容区确定高链（d1，二轮修正）：arco 默认 .arco-tabs-content
          overflow:hidden + content-inner 高度 auto + content-item-active
          height:auto——超高内容被静默裁掉且全链无滚动条。三层都要钉高：
          content（flex-1 min-h-0，槽高）→ inner（h-full；缺这层时下一层的
          百分比高度对 auto 父级解析失效，首轮修复即漏于此）→ 激活 item
          （h-full + 自滚）。各 TabPane 在固定视口内自管滚动（学习 Tab 两栏
          行 h-full 后由内部各自滚）。 */}
      <Tabs
        activeTab={activeTab}
        onChange={setActiveTab}
        type='line'
        className='flex min-h-0 flex-1 flex-col [&_.arco-tabs-content]:min-h-0 [&_.arco-tabs-content]:flex-1 [&_.arco-tabs-content]:pt-8px [&_.arco-tabs-content-inner]:h-full [&_.arco-tabs-content-item-active]:h-full [&_.arco-tabs-content-item-active]:overflow-y-auto'
      >
        <Tabs.TabPane key='study' title={t('learning.learningGraphTabStudy')}>
          {zeroNodes ? (
            <DeclarationWindow
              view={structure}
              structureRunning={structureRunning}
              structureError={structureError}
              basis={basis}
              declaring={basisDeclareBusy}
              basisChecked={basisDraftChecked}
              onBasisCheckedChange={setBasisDraftChecked}
              onDeclare={(doors) => void declareBasis(doors)}
              cancellingBasis={cancellingBasis}
              onCancelDeclareBasis={() => void cancelBasisDeclare()}
              starting={growing}
              growthRunning={graph.growth_running}
              onStart={() => void grow()}
            />
          ) : (
          /* 学习视图主列（u6）：两栏区 flex-1 自管滚动。知识检测入口已于
             u10 R5 上移页签头部区（本 TabPane 之外、Tabs 之前）——两栏区
             滚动语义不变（h-full min-h-0 + 内部各自滚）。 */
          <div className='flex h-full min-h-0 flex-col gap-10px'>
            <div className='flex min-h-0 flex-1 gap-12px'>
            <aside className='flex max-h-full w-280px shrink-0 flex-col gap-10px overflow-y-auto'>
              {/* 主推荐卡：当前应学的节点——最重要的学习入口，点击即进入学习 */}
              <div
                className='cursor-pointer rounded-10px border-1 border-solid border-[var(--color-border-2)] bg-[var(--color-bg-2)] p-12px transition-colors hover:border-[var(--color-primary-6)]'
                onClick={() => primaryReadyId && setSelectedLessonId(primaryReadyId)}
              >
                <Text bold className='text-13px'>
                  {t('learning.learningGraphContinueTitle')}
                </Text>
                {/* 空态臂判据用 primaryLesson（非裸 id）：推荐首位不在节点
                    集时不再落进「?? 10」潜伏兜底（sf22 R-b：兜底不上屏），
                    而是走 sf22 R-a 的分诊空态。 */}
                {primaryLesson ? (
                  <>
                    <div className='mt-6px text-14px font-600 leading-20px text-[var(--color-text-1)]'>
                      {primaryLesson.title}
                    </div>
                    <div className='mt-4px text-11px text-t-tertiary'>
                      {t('learning.learningGraphNodeMinutes', { min: primaryLesson.est })}
                    </div>
                    {!primaryLesson.generated && (
                      <div className='mt-10px'>
                        <Button
                          type='primary'
                          size='small'
                          loading={
                            busyId === primaryLesson.id ||
                            registryBusy.lessons.has(primaryLesson.id)
                          }
                          onClick={(event) => {
                            event.stopPropagation();
                            onGenerate(primaryLesson);
                          }}
                        >
                          {t('learning.learningGraphGenerateContent')}
                        </Button>
                      </div>
                    )}
                  </>
                ) : (
                  /* sf22 R-a：分诊空态 + 软闸臂的内容区行动入口（软闸建议条
                      在可折叠头部里，折叠时这里是唯一出路）。 */
                  <div className='flex flex-col items-start gap-10px'>
                    <Empty description={readyEmptyDescription} />
                    {readyEmptyBlocked && (
                      <Button
                        size='small'
                        type='primary'
                        loading={busyId === 'review-session'}
                        disabled={busyId !== null && busyId !== 'review-session'}
                        onClick={() => onStartWeakReview(weakNodeIds)}
                      >
                        {t('learning.learningGraphWeakReviewAction')}
                      </Button>
                    )}
                  </div>
                )}
              </div>
              {/* 其他可学节点 */}
              {graph.recommended.slice(1).map((lessonId) => {
                const lesson = lessonsById.get(lessonId);
                if (!lesson) return null;
                return (
                  <button
                    key={lessonId}
                    type='button'
                    onClick={() => setSelectedLessonId(lessonId)}
                    className={`rd-6px flex cursor-pointer items-center justify-between gap-8px border-none bg-transparent px-6px py-6px text-left font-inherit text-13px transition-colors hover:bg-[var(--color-fill-1)] ${
                      selectedLessonId === lessonId
                        ? 'bg-primary-1 font-500 text-primary-6'
                        : 'text-[var(--color-text-1)]'
                    }`}
                  >
                    <span className='min-w-0 truncate'>{lesson.title}</span>
                    <span className='shrink-0 text-11px text-t-tertiary'>
                      {t('learning.learningGraphNodeMinutes', { min: lesson.est })}
                    </span>
                  </button>
                );
              })}
            </aside>

            {/* 中央内容区：选中节点的完整课时学习（正文/练习题/完成/追加练习） */}
            <section className='flex min-w-0 flex-1 flex-col overflow-hidden rounded-10px border-1 border-solid border-[var(--color-border-2)] bg-[var(--color-bg-2)]'>
              {!selectedLesson ? (
                <div className='flex h-full flex-1 items-center justify-center'>
                  <Empty description={t('learning.learningGraphContentEmpty')} />
                </div>
              ) : (
                <div className='h-full overflow-y-auto p-16px' onScroll={handleReadingScroll}>
                  {/* a1 触发源唯一挂点（见上方容器 onScroll）：正文阅读容器
                      的滚动深度驱动头部自动折叠；大纲列表 / 其它页签滚动不
                      触发。 */}
                  <div className='flex flex-wrap items-center gap-8px'>
                    <Title heading={4} className='!m-0'>
                      {selectedLesson.title}
                    </Title>
                    <Tag
                      size='small'
                      color={lessonStatusTagColors[selectedLesson.status]}
                      className='!mx-0'
                    >
                      {statusLabel(selectedLesson.status, t)}
                    </Tag>
                    {isRecommended(selectedLesson.id) && (
                      <Tag size='small' color='gold' className='!mx-0'>
                        {t('learning.learningGraphRecommendedShort')}
                      </Tag>
                    )}
                    <span className='flex-1' />
                    {selectedLesson.status !== 'completed' && (
                      <Button
                        size='small'
                        disabled={busyId !== null}
                        onClick={() =>
                          onProgress(
                            selectedLesson,
                            selectedLesson.status === 'skipped' ? 'not_started' : 'skipped'
                          )
                        }
                      >
                        {selectedLesson.status === 'skipped'
                          ? t('learning.learningGraphUnskip')
                          : t('learning.learningGraphSkip')}
                      </Button>
                    )}
                  </div>
                  {/* sf20 前置缺口行内标签（R6 默认裁决：课时级、上限 3 条 +
                      「还有 N 条」；情形 A「建议先学 X」，零 LLM 零重排）。与
                      薄弱条分开：weakNodes 语义是「去复习供给节点」（有卡），
                      缺口的供给从未学过（无卡），不并入。点击供给标签 =
                      openNode 原位跳转；跨课程供给不在本课 lessonsById，
                      openNode no-op——标签带课程名，不做假跳转（同软闸守卫）。 */}
                  {selectedGaps.length > 0 && (
                    <div className='mt-4px flex flex-wrap items-center gap-4px'>
                      <Text type='secondary' className='text-12px'>
                        {t('learning.learningGraphGapLead')}
                      </Text>
                      {selectedGaps.slice(0, 3).map((gapRow) => (
                        <Tag
                          key={`${gapRow.lesson_id}:${gapRow.supplier_lesson_id}`}
                          size='small'
                          color='orange'
                          className='!mx-0 cursor-pointer'
                          onClick={() => openNode(gapRow.supplier_lesson_id)}
                        >
                          {gapRow.supplier_course_title === null
                            ? gapRow.supplier_title
                            : t('learning.learningGraphGapCrossCourse', {
                                node: gapRow.supplier_title,
                                course: gapRow.supplier_course_title,
                              })}
                        </Tag>
                      ))}
                      {selectedGaps.length > 3 && (
                        <span className='text-11px text-t-tertiary'>
                          {t('learning.learningGraphGapMore', {
                            count: selectedGaps.length - 3,
                          })}
                        </span>
                      )}
                    </div>
                  )}
                  <div className='mt-12px'>
                    <LessonBlock
                      lesson={selectedLesson}
                      sourceKbId={detail.course.source_kb_id}
                      busyId={busyId}
                      externalBusy={registryBusy.lessons.has(selectedLesson.id)}
                      attemptResults={attemptResults}
                      onProgress={onProgress}
                      onAttempt={onAttempt}
                      onGenerate={(target) => onGenerate(target)}
                      onRefresh={onRefresh}
                    />
                  </div>
                </div>
              )}
            </section>
            </div>
          </div>
          )}
        </Tabs.TabPane>
        <Tabs.TabPane key='history' title={t('learning.learningGraphTabHistory')}>
          <GraphHistory
            courseId={detail.course.id}
            enrollmentKey={detail.enrollment_id}
            onOpenNode={openNode}
          />
        </Tabs.TabPane>
        <Tabs.TabPane key='concepts' title={t('learning.learningGraphTabConcepts')}>
          <ConceptTable courseId={detail.course.id} />
        </Tabs.TabPane>
        <Tabs.TabPane key='structure' title={t('learning.learningGraphTabStructure')}>
          <StructureGraphTab
            view={structure}
            basis={basis}
            onMount={() => void mountStructure()}
            mounting={mounting || registryBusy.mount}
            onRepair={() => void repairStructure()}
            repairing={repairing || registryBusy.repair}
            basisChecked={basisDraftChecked}
            onBasisCheckedChange={setBasisDraftChecked}
            onDeclareBasis={(doors) => void declareBasis(doors)}
            declaringBasis={basisDeclareBusy}
            cancellingBasis={cancellingBasis}
            onCancelDeclareBasis={() => void cancelBasisDeclare()}
          />
          {/* 评审留痕（m1）：独立自取数的默认折叠段，紧跟结构图——不放进上面
              Tab 的挂载卡「详情」折叠（挂载卡只在有挂载行时存在，没跑过挂载的
              课程会永远看不到留痕）。纯读面：零 LLM、不推水位、不触发回合。 */}
          <StructureFindingsLoader courseId={detail.course.id} />
        </Tabs.TabPane>
      </Tabs>
      </div>
    </div>
  );
};

/** 学习记录：批次时间线（倒序）——生长史即课程史；顶部「系统动作」折叠节
 * 是自主/后台动作的终态留痕（y04：进行中看任务 pill，终态看账本）。
 * 节点行可点（u8）：点击经 onOpenNode 进该节点课时——被软闸挡下的节点与
 * 已完成节点都可进（models.rs 图视图注释「仍可从学习记录进入」的现实面）。 */
const GraphHistory: React.FC<{
  courseId: string;
  enrollmentKey: string | null;
  onOpenNode: (lessonId: string) => void;
}> = ({ courseId, onOpenNode }) => {
  const { t } = useTranslation();
  const [batches, setBatches] = useState<GraphBatchView[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      learningApi
        .graphHistory(courseId)
        .then((view) => {
          if (!cancelled) setBatches(view.batches);
        })
        .catch((loadError) => {
          // o1：state 只存 errorMessage 单源映射句，原始报文不进人面。
          if (!cancelled) setError(errorMessage(t, loadError));
        });
    };
    load();
    // 只有生长回合改批次时间线（开始落 pending 行、终结落定状态）——生长
    // 全程之外的帧（basis_declared 等）与本账本无关，过滤掉避免无意义闪刷
    // （c2：声明不该让历史列表重拉）。
    const off = ipcBridge.learning.courseGeneration.on((event) => {
      if (event.course_id !== courseId) return;
      if ((event.event ?? '').startsWith('growth_')) load();
    });
    return () => {
      cancelled = true;
      off();
    };
  }, [courseId, t]);

  if (error) {
    return <Alert type='error' content={error} />;
  }
  if (batches === null) {
    return (
      <div className='flex justify-center py-32px'>
        <Spin />
      </div>
    );
  }
  return (
    <div className='flex flex-col gap-12px overflow-y-auto pb-16px'>
      <SystemActionsSection courseId={courseId} />
      {batches.length === 0 ? (
        <Empty description={t('learning.learningGraphHistoryEmpty')} />
      ) : (
        batches.map((batch) => {
          const statusMeta = batchStatusMeta(batch.status);
          return (
            <div
              key={batch.batch_id}
              className='rounded-10px border-1 border-solid border-[var(--color-border-2)] bg-[var(--color-bg-2)] p-12px'
            >
              <div className='flex flex-wrap items-baseline gap-8px'>
                <Text bold className='text-13px'>
                  {t('learning.learningGraphBatchLabel', { seq: batch.seq })}
                </Text>
                {statusMeta && (
                  <Tag size='small' color={statusMeta.color} className='!mx-0'>
                    {t(statusMeta.labelKey)}
                  </Tag>
                )}
                <Text type='secondary' className='text-11px'>
                  {new Date(batch.created_at).toLocaleString()}
                </Text>
                {batch.note.trim() !== '' && (
                  <Text type='secondary' className='text-12px'>
                    {batch.note}
                  </Text>
                )}
              </div>
              <div className='mt-8px flex flex-col'>
                {batch.nodes.map((node) => (
                  <button
                    key={node.lesson_id}
                    type='button'
                    onClick={() => onOpenNode(node.lesson_id)}
                    className='flex w-full cursor-pointer items-center justify-between gap-8px border-none bg-transparent text-left font-inherit rd-6px px-6px py-6px hover:bg-[var(--color-fill-1)]'
                  >
                    <span className='min-w-0 truncate text-13px text-[var(--color-text-1)]'>
                      {node.title}
                    </span>
                    <span className='flex shrink-0 items-center gap-8px text-11px text-t-tertiary'>
                      <span>{t('learning.learningGraphNodeMinutes', { min: node.est })}</span>
                      <Tag
                        size='small'
                        color={lessonStatusTagColors[node.status]}
                        className='!mx-0'
                      >
                        {statusLabel(node.status, t)}
                      </Tag>
                      {node.completed_at ? (
                        <span>{new Date(node.completed_at).toLocaleDateString()}</span>
                      ) : null}
                    </span>
                  </button>
                ))}
              </div>
            </div>
          );
        })
      )}
    </div>
  );
};

/** 系统动作（y04）：折叠节的读侧。行 = 时间 + 类型 + 触发源 + basis + 结果
 * 徽标；失败红色 role=alert 带原因分类句（原文悬停 Tooltip 可见）；空态
 * 「暂无系统动作」。 */
const SystemActionsSection: React.FC<{ courseId: string }> = ({ courseId }) => {
  const { t } = useTranslation();
  const [actions, setActions] = useState<SystemActionView[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      learningApi
        .systemActions(courseId)
        .then((view) => {
          if (!cancelled) setActions(view);
        })
        .catch((loadError) => {
          // o1：state 只存 errorMessage 单源映射句，原始报文不进人面。
          if (!cancelled) setError(errorMessage(t, loadError));
        });
    };
    load();
    // 账本行只由生长回合（auto_refill 补批）与结构维护回合（挂载/修补）写
    // ——只听这三组帧（c2）：basis_declared 等其余事件不添行，不过滤会
    // 假刷新。
    const off = ipcBridge.learning.courseGeneration.on((event) => {
      if (event.course_id !== courseId) return;
      const name = event.event ?? '';
      if (name.startsWith('growth_') || name.startsWith('structure_mount_') || name.startsWith('structure_repair_')) {
        load();
      }
    });
    return () => {
      cancelled = true;
      off();
    };
  }, [courseId, t]);

  const model = actions ? buildSystemActionRows(actions) : null;
  return (
    <NomiCollapse bordered={false}>
      <NomiCollapse.Item
        name='system-actions'
        header={<span className='text-12px'>{t('learning.learningGraphSystemActions')}</span>}
      >
        {error ? (
          <Alert type='error' content={error} />
        ) : !model ? (
          <div className='flex justify-center py-16px'>
            <Spin />
          </div>
        ) : model.empty ? (
          <Empty description={t('learning.learningGraphSystemActionsEmpty')} />
        ) : (
          <div className='flex flex-col'>
            {model.rows.map((row) => {
              // 失败原因：分类句为主显示；诊断原文只经 Tooltip 收纳（同波
              // GrowthTaskPill failed detail 先例——收纳不删信息），无原文
              // 不出 Tooltip。
              const reasonLine =
                row.reasonKey.trim() !== '' ? (
                  <Text type='error' className='min-w-0 basis-full truncate text-11px'>
                    {t(row.reasonKey)}
                  </Text>
                ) : null;
              return (
                <div
                  key={row.key}
                  role={row.resultRole}
                  className='flex flex-wrap items-baseline gap-8px border-b border-b-solid border-b-[var(--color-border-1)] px-4px py-6px last:border-b-0'
                >
                  <span className='text-11px text-t-tertiary'>{new Date(row.at).toLocaleString()}</span>
                  <Tag size='small' className='!mx-0'>
                    {t(row.kindKey)}
                  </Tag>
                  <span className='text-11px text-t-tertiary'>{t(row.triggerKey)}</span>
                  {row.basis.trim() !== '' && (
                    <span className='text-11px text-t-tertiary'>{row.basis}</span>
                  )}
                  <span className='flex-1' />
                  <Tag size='small' color={row.resultColor} className='!mx-0'>
                    {t(row.resultKey)}
                  </Tag>
                  {reasonLine && row.reasonDetail !== '' ? (
                    <Tooltip content={row.reasonDetail}>{reasonLine}</Tooltip>
                  ) : (
                    reasonLine
                  )}
                </div>
              );
            })}
          </div>
        )}
      </NomiCollapse.Item>
    </NomiCollapse>
  );
};

/** 概念表：本课程涉及的概念（教/假定 × 档位 × 节点）+ 跨课程来源 + 定义审计
 * 行级标记 + 概念定义（c6：判断「是不是这个意思」的一手材料，行内常驻）。
 * 审计与行表是两个请求两份错误（c6）：审计失败只降级审计列，不打翻整表。 */
const ConceptTable: React.FC<{ courseId: string }> = ({ courseId }) => {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [rows, setRows] = useState<GraphConceptRowView[] | null>(null);
  const [audit, setAudit] = useState<ConceptAuditReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [auditUnavailable, setAuditUnavailable] = useState(false);

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      learningApi
        .graphConcepts(courseId)
        .then((view) => {
          if (!cancelled) {
            setRows(view);
            setError(null);
          }
        })
        .catch((loadError) => {
          // o1：state 只存 errorMessage 单源映射句，原始报文不进人面。
          if (!cancelled) setError(errorMessage(t, loadError));
        });
      // 定义审计（m9 只读）：与行表并行拉取；失败只降级审计列并明示
      // （审计缺席是静默误导——缺口看不见不等于没有缺口），不打翻概念表。
      learningApi
        .conceptAudit(courseId)
        .then((report) => {
          if (!cancelled) {
            setAudit(report);
            setAuditUnavailable(false);
          }
        })
        .catch(() => {
          if (!cancelled) setAuditUnavailable(true);
        });
    };
    load();
    // 生长落库会铸新概念入登记表、结构回合改节点引用、声明给概念打已会标
    // ——听这三组（c2）；其余帧（如 basis_revoked，UI 已无入口）不重拉。
    const off = ipcBridge.learning.courseGeneration.on((event) => {
      if (event.course_id !== courseId) return;
      const name = event.event ?? '';
      if (name.startsWith('growth_') || name.startsWith('structure_') || name === 'basis_declared') {
        load();
      }
    });
    return () => {
      cancelled = true;
      off();
    };
  }, [courseId, t]);

  // 行级标记索引（concept_id → 缺口片段 / 自指 / 互指对手名——互指可多组，
  // 收集全部而不是只剩最后一个 partner（c6 修覆盖写 bug））。
  const auditMarkers = useMemo(() => {
    const fragments = new Map<string, string[]>();
    const selfRefs = new Set<string>();
    const mutualWith = new Map<string, string[]>();
    if (audit) {
      for (const entry of audit.flagged) fragments.set(entry.concept_id, entry.fragments);
      for (const entry of audit.self_refs) selfRefs.add(entry.concept_id);
      for (const pair of audit.mutual_cycles) {
        const aPartners = mutualWith.get(pair.a_concept_id) ?? [];
        aPartners.push(pair.b_name);
        mutualWith.set(pair.a_concept_id, aPartners);
        const bPartners = mutualWith.get(pair.b_concept_id) ?? [];
        bPartners.push(pair.a_name);
        mutualWith.set(pair.b_concept_id, bPartners);
      }
    }
    return { fragments, selfRefs, mutualWith };
  }, [audit]);

  if (error) {
    return <Alert type='error' content={error} />;
  }
  if (rows === null) {
    return (
      <div className='flex justify-center py-32px'>
        <Spin />
      </div>
    );
  }
  // 课程内概念表只是全局概念的本课切片（c8）：表头常驻全局总览入口，行点击
  // 进概念详情（定义全文 / 关联关系 / 跨课程应用）。
  const header = (
    <div className='flex flex-wrap items-center gap-8px'>
      <Text type='secondary' className='text-12px leading-18px'>
        {t('learning.conceptTableHint')}
      </Text>
      <span className='flex-1' />
      <Button size='small' onClick={() => navigate('/learn/concepts')}>
        {t('learning.conceptsOverviewTitle')}
      </Button>
    </div>
  );
  if (rows.length === 0) {
    return (
      <div className='flex flex-col gap-6px'>
        {header}
        <Empty description={t('learning.learningGraphConceptsEmpty')} />
      </div>
    );
  }
  const renderAuditMarkers = (row: GraphConceptRowView) => {
    const fragments = auditMarkers.fragments.get(row.concept_id) ?? [];
    const isSelfRef = auditMarkers.selfRefs.has(row.concept_id);
    const mutualPartners = auditMarkers.mutualWith.get(row.concept_id) ?? [];
    if (fragments.length === 0 && !isSelfRef && mutualPartners.length === 0) {
      return <span className='text-12px text-t-tertiary'>—</span>;
    }
    return (
      <div className='flex flex-wrap items-center gap-4px'>
        {isSelfRef && (
          <Tooltip content={t('learning.learningGraphAuditSelfRefTooltip')}>
            <Tag size='small' color='red' className='!mx-0'>
              {t('learning.learningGraphAuditSelfRef')}
            </Tag>
          </Tooltip>
        )}
        {mutualPartners.map((partner) => (
          <Tooltip
            key={partner}
            content={t('learning.learningGraphAuditMutualTooltip', { name: partner })}
          >
            <Tag size='small' color='purple' className='!mx-0'>
              {t('learning.learningGraphAuditMutual', { name: partner })}
            </Tag>
          </Tooltip>
        ))}
        {fragments.length > 0 && (
          <Tooltip
            content={t('learning.learningGraphAuditFragmentsTooltip', {
              fragments: fragments.join(t('learning.listSeparator')),
            })}
          >
            <Tag size='small' color='orange' className='!mx-0'>
              {t('learning.learningGraphAuditFragments', { count: fragments.length })}
            </Tag>
          </Tooltip>
        )}
      </div>
    );
  };
  return (
    <div className='flex flex-col gap-6px'>
      {header}
      {auditUnavailable && (
        <Text type='warning' className='text-12px leading-18px'>
          {t('learning.learningGraphAuditUnavailable')}
        </Text>
      )}
      <Table
        size='small'
        border={{ wrapper: true, cell: true }}
        pagination={false}
        scroll={{ x: true }}
        data={rows}
        rowKey='concept_id'
        rowClassName={() => 'cursor-pointer'}
        onRow={(row: GraphConceptRowView) => ({
          onClick: () => navigate(`/learn/concepts/${encodeURIComponent(row.concept_id)}`),
        })}
        columns={[
        {
          title: t('learning.learningGraphConceptCanonical'),
          dataIndex: 'canonical',
          width: 200,
          render: (_: unknown, row: GraphConceptRowView) => (
            <div className='min-w-0'>
              <div className='flex items-center gap-4px'>
                <span className='min-w-0 truncate font-500 text-[var(--color-text-1)]'>
                  {row.canonical}
                </span>
                {row.source === 'basis-declaration' && (
                  <Tag size='small' color='green' className='!mx-0 shrink-0'>
                    {t('learning.learningGraphConceptSourceDeclaration')}
                  </Tag>
                )}
              </div>
              {/* 概念定义常驻副行（c6）：两行截断 + 悬浮看全文——判断
                  「是不是这个意思」不必离开表格。 */}
              {row.definition.trim() !== '' && (
                <Tooltip content={row.definition}>
                  <div className='mt-2px text-11px leading-16px text-t-secondary [display:-webkit-box] [-webkit-box-orient:vertical] [-webkit-line-clamp:2] overflow-hidden'>
                    {row.definition}
                  </div>
                </Tooltip>
              )}
              {row.aliases.length > 0 && (
                <div className='truncate text-11px text-t-tertiary'>
                  {row.aliases
                    .map((alias) =>
                      alias.definition
                        ? t('learning.learningGraphConceptAliasWithDefinition', {
                            name: alias.name,
                            definition: alias.definition,
                          })
                        : alias.name
                    )
                    .join(t('learning.listSeparator'))}
                </div>
              )}
            </div>
          ),
        },
        {
          title: t('learning.learningGraphConceptRefs'),
          dataIndex: 'refs',
          render: (_: unknown, row: GraphConceptRowView) => (
            <div className='flex flex-col gap-2px'>
              {row.refs.length === 0 && row.declared && (
                <span className='text-12px text-t-tertiary'>
                  {t('learning.learningGraphConceptDeclaredOnly')}
                </span>
              )}
              {row.refs.map((reference) => (
                <div key={`${reference.lesson_id}:${reference.role}`} className='flex items-center gap-6px text-12px'>
                  <Tag
                    size='small'
                    color={reference.role === 'teaches' ? 'green' : 'orange'}
                    className='!mx-0 shrink-0'
                  >
                    {reference.role === 'teaches'
                      ? t('learning.learningGraphRoleTeaches', {
                          tier: t(`learning.learningGraphTier_${reference.tier}`),
                        })
                      : t('learning.learningGraphRoleAssumes', {
                          tier: t(`learning.learningGraphTier_${reference.tier}`),
                        })}
                  </Tag>
                  <span className='min-w-0 truncate text-[var(--color-text-1)]'>{reference.title}</span>
                  {reference.ref_name && reference.ref_name !== row.canonical && (
                    <span className='shrink-0 text-11px text-t-tertiary'>
                      {t('learning.learningGraphRefAs', { name: reference.ref_name })}
                    </span>
                  )}
                  <span className='shrink-0 text-11px text-t-tertiary'>
                    {statusLabel(reference.status, t)}
                  </span>
                </div>
              ))}
            </div>
          ),
        },
        {
          title: t('learning.learningGraphConceptOtherCourses'),
          dataIndex: 'other_courses',
          width: 180,
          render: (_: unknown, row: GraphConceptRowView) =>
            row.other_courses.length > 0 ? (
              <div className='flex flex-wrap items-center gap-x-8px'>
                {row.other_courses.map((course) => (
                  <Button
                    key={course.course_id}
                    type='text'
                    size='mini'
                    className='!px-0 text-12px'
                    onClick={(event) => {
                      // 行点击 = 进概念详情；课程链接不冒泡，直接去该课程。
                      event.stopPropagation();
                      navigate(`/learn/${encodeURIComponent(course.course_id)}`);
                    }}
                  >
                    {course.title}
                  </Button>
                ))}
              </div>
            ) : (
              <span className='text-12px text-t-tertiary'>—</span>
            ),
        },
        {
          title: t('learning.learningGraphConceptAudit'),
          dataIndex: 'audit',
          width: 200,
          render: (_: unknown, row: GraphConceptRowView) =>
            auditUnavailable ? (
              <span className='text-12px text-t-tertiary'>—</span>
            ) : (
              renderAuditMarkers(row)
            ),
        },
        ]}
      />
    </div>
  );
};

export default LearningGraphWorkspace;
