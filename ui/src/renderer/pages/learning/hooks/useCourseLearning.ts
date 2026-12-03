import { useCallback, useEffect, useRef, useState } from 'react';
import { AppMessage as Message } from '@/renderer/components/notifications';
import { useLearningAutogenModel } from '../components/LearningModelSelector';
import { learningApi } from '../api';
import { isActivitySkipResponse } from '../model';
import type {
  Activity,
  AttemptRecord,
  GenerateLessonRequest,
  Lesson,
  LessonStatus,
  SubmitAttemptRequest,
} from '../types';
import { errorMessage, isGenerationConflict, type Translate } from '../utils';

const LESSON_POLL_INTERVAL_MS = 2000;

/** 可中止休眠（ac1）：等待 ms 毫秒返回 true；期间收到 abort 立刻 clearTimeout 并返回 false。 */
function sleepAbortable(ms: number, signal?: AbortSignal): Promise<boolean> {
  return new Promise((resolve) => {
    if (signal?.aborted) {
      resolve(false);
      return;
    }
    const onAbort = () => {
      clearTimeout(timer);
      resolve(false);
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve(true);
    }, ms);
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

export interface UseCourseLearningOptions {
  /** 当前路由课程 id（ac1 / Q7）：LearningPage 在 `/learn/:id1` → `/learn/:id2`
   * 之间保持挂载；传入 courseId 让切课与卸载同样立刻中止旧课轮询与自动预生成。 */
  courseId?: string;
  load: () => Promise<void>;
  t: Translate;
  setBusyId: (id: string | null) => void;
  /** 课时生成吃到 409（同类任务其实已在跑，sf4 R-a）：任务门的在途面归工作区
   * 持有，这里只报信——调用方 bump 令牌，工作区据此重算注册表读数。 */
  onGenerationConflict?: () => void;
}

/** 课程学习域：课时进度、活动作答与按需生成（打开课程即自动加入） */
export function useCourseLearning({
  courseId,
  load,
  t,
  setBusyId,
  onGenerationConflict,
}: UseCourseLearningOptions) {
  const [attemptResults, setAttemptResults] = useState<Record<string, AttemptRecord>>({});
  // 学习页统一模型偏好：携带用户选择的 AI 模型批改反思题；未选择时后端回落默认模型
  const { choice: modelChoice } = useLearningAutogenModel();
  // 切课 / 组件卸载中止守卫（ac1 / Q7）：离开当前课程页（无论路由切课还是整页卸载）
  // 立刻中止前端轮询、状态写入、错误提示与下一课自动预生成；后台已入队的生成任务
  // 脱离请求生命周期照常完成，返回原课程页后由工作区按注册表与 WS 终态帧自动承接。
  const unmountedRef = useRef(false);
  const abortControllerRef = useRef<AbortController | null>(null);
  const prevCourseIdRef = useRef(courseId);
  const setBusyIdRef = useRef(setBusyId);
  setBusyIdRef.current = setBusyId;
  useEffect(() => {
    unmountedRef.current = false;
    return () => {
      unmountedRef.current = true;
    };
  }, []);
  useEffect(() => {
    if (prevCourseIdRef.current !== courseId) {
      prevCourseIdRef.current = courseId;
      setBusyIdRef.current(null);
    }
    const controller = new AbortController();
    abortControllerRef.current = controller;
    return () => {
      controller.abort();
      if (abortControllerRef.current === controller) {
        abortControllerRef.current = null;
      }
    };
  }, [courseId]);

  const attemptRequest = useCallback(
    (response: unknown): SubmitAttemptRequest => ({
      response,
      provider_id: modelChoice?.provider_id,
      model: modelChoice?.model,
    }),
    [modelChoice]
  );

  const generateRequest = useCallback(
    (): GenerateLessonRequest => ({
      provider_id: modelChoice?.provider_id,
      model: modelChoice?.model,
    }),
    [modelChoice]
  );

  // e4 异步臂轮询：任务键 → 终态。生成已脱离请求生命周期（断开连接不中
  // 断），前端轮询 generation-tasks 快照等 done；failed/cancelled 以任务
  // detail（后端结构化原因）抛错。快照短暂缺行（登记与查询的竞速窗口）
  // 继续等；总时长封顶 35 分钟 = 后端最坏路径对齐（3 次重试 × 单次尝试
  // 660s 死人开关 LESSON_ATTEMPT_DEADLINE ≈ 33 分钟，留 2 分钟轮询余量）
  // ——20 分钟会在后端仍在重试时前端先报超时假阴性。
  // ac1：组件卸载时经 signal 立刻唤醒并退出（返回 'aborted'），不留僵尸定时器，
  // 也不取消后台任务。
  const pollLessonTask = useCallback(
    async (taskKey: string, signal?: AbortSignal): Promise<'done' | 'aborted'> => {
      const aborted = () => unmountedRef.current || signal?.aborted === true;
      const deadline = Date.now() + 35 * 60_000;
      while (Date.now() < deadline) {
        if (aborted()) return 'aborted';
        const tasks = await learningApi.generationTasks();
        if (aborted()) return 'aborted';
        const task = tasks.find((item) => item.key === taskKey);
        if (task) {
          if (task.state === 'done') return 'done';
          if (task.state === 'failed') {
            throw new Error(task.detail || t('learning.lessonGenTaskFailed'));
          }
          if (task.state === 'cancelled') {
            throw new Error(t('learning.lessonGenTaskCancelled'));
          }
        }
        const slept = await sleepAbortable(LESSON_POLL_INTERVAL_MS, signal);
        if (!slept || aborted()) return 'aborted';
      }
      if (aborted()) return 'aborted';
      throw new Error(t('learning.lessonGenPollTimeout'));
    },
    [t]
  );

  // 预生成下一课时：尽力而为，失败不影响学习流程（用户仍可手动点击生成）；
  // 模型未就绪时直接跳过，绝不用后端默认模型发起隐式生成。e4：任务后台化
  // ——提交即入队，轮询终态后再刷新（预生成脱离本页生命周期，断连不中断）；
  // ac1：组件卸载后中止前端轮询与刷新，避免对已卸载页面发请求。
  const prefetching = useRef(new Set<string>());
  const prefetchLesson = useCallback(
    async (id: string) => {
      const signal = abortControllerRef.current?.signal;
      const aborted = () => unmountedRef.current || signal?.aborted === true;
      if (aborted() || !modelChoice || prefetching.current.has(id)) return;
      prefetching.current.add(id);
      try {
        const accepted = await learningApi.generateLesson(id, generateRequest());
        if (aborted()) return;
        const outcome = await pollLessonTask(accepted.task_key, signal);
        if (outcome !== 'done' || aborted()) return;
        await load();
      } catch {
        // 预生成失败可忽略
      } finally {
        prefetching.current.delete(id);
      }
    },
    [generateRequest, load, modelChoice, pollLessonTask]
  );

  // 按需生成单个课时：提交后台任务 → 轮询终态 → 刷新；随后尽力预生成紧随
  // 其后的未生成课时。模型未就绪时阻止无模型请求，不用后端默认模型代替用
  // 户选择。ac1：切页卸载后立刻中止前端轮询、跳过 load()/setBusyId/Message
  // 与下一课预生成，后台当前课时任务照常完成。
  const generateLesson = useCallback(
    async (lesson: Lesson, allLessons?: Lesson[]) => {
      const signal = abortControllerRef.current?.signal;
      const aborted = () => unmountedRef.current || signal?.aborted === true;
      if (aborted()) return;
      if (!modelChoice) {
        Message.warning(t('learning.form.modelPending'));
        return;
      }
      setBusyId(lesson.id);
      try {
        const accepted = await learningApi.generateLesson(lesson.id, generateRequest());
        if (aborted()) return;
        const outcome = await pollLessonTask(accepted.task_key, signal);
        if (outcome !== 'done' || aborted()) return;
        await load();
        if (aborted()) return;
        if (allLessons) {
          const index = allLessons.findIndex((item) => item.id === lesson.id);
          const next = allLessons.slice(index + 1).find((item) => !item.generated);
          if (next) void prefetchLesson(next.id);
        }
      } catch (actionError) {
        if (aborted()) return;
        Message.error(errorMessage(t, actionError));
        // 任一 409 之后重算任务门（sf4 R-a）：挡回的真相是这一课时的生成任务
        // 已在跑（别的页签 / 断线窗口里开的，注册表读数没跟上）。
        if (isGenerationConflict(actionError)) onGenerationConflict?.();
      } finally {
        if (!aborted()) setBusyId(null);
      }
    },
    [generateRequest, load, modelChoice, onGenerationConflict, pollLessonTask, prefetchLesson, setBusyId, t]
  );

  const updateProgress = useCallback(
    async (lesson: Lesson, status: LessonStatus) => {
      setBusyId(lesson.id);
      try {
        await learningApi.updateLessonProgress(lesson.id, status);
        await load();
      } catch (actionError) {
        Message.error(errorMessage(t, actionError));
      } finally {
        setBusyId(null);
      }
    },
    [load, t, setBusyId]
  );

  const submitAttempt = useCallback(
    async (activity: Activity, response: unknown) => {
      // 模型门只拦 AI 判分题型：谓词镜像后端 nomifun-learning 的
      // ActivityKind::is_ai_graded（Reflection | OpenQuestion），两端须同步改。
      // 客观题纯规则判分、零 AI 调用，未选模型照常提交。跳过提交豁免
      // （sq3）：跳过零 LLM 调用，是这个题型在模型门/判分失败前的逃生门
      // ——门自己把它锁死就名存实亡了。
      if (
        !modelChoice &&
        !isActivitySkipResponse(response) &&
        (activity.kind === 'reflection' || activity.kind === 'open_question')
      ) {
        Message.warning(t('learning.form.modelPending'));
        return;
      }
      setBusyId(activity.id);
      try {
        const result = await learningApi.submitAttempt(activity.id, attemptRequest(response));
        setAttemptResults((current) => ({ ...current, [activity.id]: { ...result, response } }));
        await load();
      } catch (actionError) {
        Message.error(errorMessage(t, actionError));
      } finally {
        setBusyId(null);
      }
    },
    [attemptRequest, load, modelChoice, t, setBusyId]
  );

  return {
    attemptResults,
    updateProgress,
    submitAttempt,
    generateLesson,
  };
}
