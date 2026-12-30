import type { Task } from "../assistant-api/task";

export const DEFAULT_PANE_RATIO = 0.4;
export const MIN_PANE_RATIO = 0.2;
export const MAX_PANE_RATIO = 0.8;
export const MIN_PANE_WIDTH = 360;
export const SEPARATOR_WIDTH = 1;
export const COMPACT_WIDTH = MIN_PANE_WIDTH * 2 + SEPARATOR_WIDTH;

export function clampPaneRatio(value: number) {
  return Number.isFinite(value)
    ? Math.min(MAX_PANE_RATIO, Math.max(MIN_PANE_RATIO, value))
    : DEFAULT_PANE_RATIO;
}

export function isCompactWorkspace({isDesktop, containerWidth}: {isDesktop:boolean; containerWidth:number}) {
  return !isDesktop || containerWidth < COMPACT_WIDTH;
}

export function computePaneMetrics(width: number, ratio: number) {
  const available = Math.max(COMPACT_WIDTH, width) - SEPARATOR_WIDTH;
  const min = Math.max(MIN_PANE_WIDTH, available * MIN_PANE_RATIO);
  const max = available - min;
  const chatWidth = Math.max(min, Math.min(max, available * clampPaneRatio(ratio)));
  return {available, min, max, chatWidth, sideWidth:available-chatWidth};
}

// The tab strip is an ephemeral view of public task IDs, never a task store.
export function syncOpenTaskTabs(ids: string[], selected: string, tasks: Task[]) {
  const current = new Set(tasks.map(task => task.taskId));
  const open = ids.filter(id => current.has(id));
  if (current.has(selected) && !open.includes(selected)) open.push(selected);
  return open;
}

export function closeTaskTab(ids: string[], closing: string, selected: string): {openIds:string[]; nextSelected:string|null} {
  const openIds = ids.filter(id => id !== closing);
  const index = ids.indexOf(closing);
  const nextSelected = selected === closing ? openIds[index] ?? openIds[index-1] ?? null : selected;
  return {openIds, nextSelected};
}

export function groupTasksForList(tasks: Task[]) {
  const groups = {needs_you:[] as Task[], active:[] as Task[], paused:[] as Task[], ended:[] as Task[]};
  for (const task of tasks) {
    switch (task.state) {
      case "waiting": groups.needs_you.push(task); break;
      case "queued": case "running": groups.active.push(task); break;
      case "finished": case "failed": case "stopped": groups.ended.push(task); break;
      default: groups.paused.push(task);
    }
  }
  return Object.entries(groups).filter(([,items]) => items.length).map(([key,items]) => ({key,tasks:items}));
}

export function resolveReturnFocus<T extends {isConnected:boolean; disabled?:boolean}>(
  trigger:T|null, contains:(node:T)=>boolean, fallbacks:(T|null)[],
) {
  return [trigger,...fallbacks].find(el=>el?.isConnected && !el.disabled && contains(el)) ?? null;
}
