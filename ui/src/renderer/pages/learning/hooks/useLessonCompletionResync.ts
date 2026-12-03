/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import { useEffect, useRef } from 'react';
import { ipcBridge } from '@/common';
import { PHASE, TERMINAL_PHASES } from '../phaseMeta';

/** 终态帧后的注册表再核节拍与上限（sf4 R-a / ac1）：后端先写库再广播终态帧、
 * 最后写注册表终态行，紧随帧的那次快照可能仍读到在途，隔拍有限次再核直至确认
 * 出队；若 completed 经全部再核仍读到在途，仍兜底触发一次 onRefresh，确保已落库
 * 正文不会因注册表迟滞卡在旧的 generated: false。 */
export const REGISTRY_SETTLE_DELAY_MS = 500;
export const REGISTRY_SETTLE_RECHECKS = 3;

export interface UseLessonCompletionResyncOptions {
  courseId: string;
  /** 判断终态帧所属 lessonId 是否归属于当前课程（每帧经 ref 读取最新集）。 */
  hasLesson: (lessonId: string) => boolean;
  /** 重算并返回本课程仍在途的 lessonId 集合（要求引用稳定，通常经 coalesceInFlight）。 */
  refreshBusyLessons: () => Promise<ReadonlySet<string>>;
  /** 课时 completed 后触发课程详情刷新。 */
  onRefresh: () => void;
}

/** 课时终态帧与重连后的任务门重同步（ac1 / sf4，供 LearningGraphWorkspace 与
 * CourseWorkspace 共享）：订阅只随 courseId 与 refreshBusyLessons 建一次，不因
 * 详情刷新重挂而打断再核循环。 */
export function useLessonCompletionResync({
  courseId,
  hasLesson,
  refreshBusyLessons,
  onRefresh,
}: UseLessonCompletionResyncOptions): void {
  const hasLessonRef = useRef(hasLesson);
  hasLessonRef.current = hasLesson;
  const onRefreshRef = useRef(onRefresh);
  onRefreshRef.current = onRefresh;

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
        const busyLessons = await refreshBusyLessons();
        if (disposed) return;
        if (!busyLessons.has(lessonId)) {
          if (isCompleted) onRefreshRef.current();
          return;
        }
      }
      // 兜底刷新（ac1）：后端严格先 persist_lesson_output 落库再发 COMPLETED，
      // 全部再核后若注册表仍显在途，仍需刷新一次详情，避免页面卡在 generated: false。
      if (isCompleted && !disposed) {
        onRefreshRef.current();
      }
    };

    const off = ipcBridge.learning.lessonGeneration.on((event) => {
      if (!TERMINAL_PHASES.has(event.phase)) return;
      const lessonId = event.lesson_id;
      if (lessonId === undefined || !hasLessonRef.current(lessonId)) return;
      void resyncLesson(lessonId, event.phase === PHASE.completed);
    });
    const offReconnected = ipcBridge.conversation.reconnected.on(() => {
      void refreshBusyLessons();
    });

    return () => {
      disposed = true;
      off();
      offReconnected();
      for (const timer of settleTimers) clearTimeout(timer);
      settleTimers.clear();
    };
  }, [courseId, refreshBusyLessons]);
}
