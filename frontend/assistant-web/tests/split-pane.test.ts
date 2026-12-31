import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import type { Task } from "../src/assistant-api/task";
import { fitTabs, MIN_TAB_WIDTH, TAB_GAP } from "../src/tasks/tool-tab-fit";
import {
  COMPACT_WIDTH,
  DEFAULT_PANE_RATIO,
  MAX_PANE_RATIO,
  MIN_PANE_RATIO,
  MIN_PANE_WIDTH,
  SEPARATOR_WIDTH,
  clampPaneRatio,
  closeTaskTab,
  computePaneMetrics,
  groupTasksForList,
  isCompactWorkspace,
  resolveReturnFocus,
  syncOpenTaskTabs,
} from "../src/tasks/tool-tasks";

const examples = JSON.parse(readFileSync("docs/contract-v1.examples.json", "utf8")).cases;
const d2Tasks: Task[] = examples.find((item: { caseId: string }) => item.caseId === "D2").response.data.tasks;
const h1Task: Task = examples.find((item: { caseId: string }) => item.caseId === "H1").response.data.tasks[0];

const romeFile = (path: string) =>
  readFileSync("frontend/rome/packages/web/src/" + path, "utf8").replaceAll("\r\n", "\n");
const appFile = (path: string) =>
  readFileSync("frontend/assistant-web/src/" + path, "utf8").replaceAll("\r\n", "\n");

test("V05 tool-tab-fit matches pinned Rome upstream and fits active tabs deterministically", () => {
  expect(appFile("tasks/tool-tab-fit.ts")).toBe(romeFile("pages/free/tool-tab-fit.ts"));

  const ids = ["a", "b", "c", "d", "e"];
  const widthFor = (count: number) => count * MIN_TAB_WIDTH + (count - 1) * TAB_GAP;

  expect(fitTabs(ids, "a", null)).toEqual(ids);
  expect(fitTabs(ids, "a", widthFor(3))).toEqual(["a", "b", "c"]);
  expect(fitTabs(ids, "a", widthFor(3) - 1)).toEqual(["a", "b"]);
  expect(fitTabs(ids, "e", widthFor(3))).toEqual(["a", "b", "e"]);
  expect(fitTabs(ids, "e", 10)).toEqual(["e"]);
  expect(fitTabs(ids, "missing", widthFor(2))).toEqual(["a", "b"]);

  const widths: Record<string, number> = { a: 60, b: 60, c: 60, d: 200, e: 60 };
  expect(fitTabs(ids, "d", 300, (id) => widths[id] ?? 0)).toEqual(["a", "d"]);
});

test("V05 split-pane geometry enforces MIN_PANE_WIDTH, ratio bounds and COMPACT_WIDTH", () => {
  expect(COMPACT_WIDTH).toBe(721);
  expect(MIN_PANE_WIDTH).toBe(360);
  expect(DEFAULT_PANE_RATIO).toBe(0.4);
  expect(SEPARATOR_WIDTH).toBe(1);

  expect(clampPaneRatio(0.05)).toBe(MIN_PANE_RATIO);
  expect(clampPaneRatio(0.95)).toBe(MAX_PANE_RATIO);
  expect(clampPaneRatio(Number.NaN)).toBe(DEFAULT_PANE_RATIO);
  expect(clampPaneRatio(0.55)).toBe(0.55);

  expect(isCompactWorkspace({ isDesktop: false, containerWidth: 767 })).toBe(true);
  expect(isCompactWorkspace({ isDesktop: false, containerWidth: 360 })).toBe(true);
  expect(isCompactWorkspace({ isDesktop: true, containerWidth: 320 })).toBe(true);
  expect(isCompactWorkspace({ isDesktop: true, containerWidth: 720 })).toBe(true);
  expect(isCompactWorkspace({ isDesktop: true, containerWidth: 721 })).toBe(false);
  expect(isCompactWorkspace({ isDesktop: true, containerWidth: 832 })).toBe(false);

  // Desktop 1280px without sidebar: available = 1279px
  const wide = computePaneMetrics(1280, DEFAULT_PANE_RATIO);
  expect(wide.available).toBe(1279);
  expect(wide.min).toBe(360);
  expect(wide.max).toBe(919);
  expect(wide.chatWidth).toBeCloseTo(1279 * 0.4, 5);
  expect(wide.sideWidth).toBeCloseTo(1279 * 0.6, 5);

  // Desktop 1280px with 448px sidebar open: usable = 832px -> default 40% clamps to 360px
  const withSidebar = computePaneMetrics(832, DEFAULT_PANE_RATIO);
  expect(withSidebar.min).toBe(360);
  expect(withSidebar.max).toBe(471);
  expect(withSidebar.chatWidth).toBe(360);
  expect(withSidebar.sideWidth).toBe(471);

  // Exact COMPACT_WIDTH boundary: 360 + 1 + 360 = 721
  const edge = computePaneMetrics(721, 0.5);
  expect(edge.min).toBe(360);
  expect(edge.max).toBe(360);
  expect(edge.chatWidth).toBe(360);
  expect(edge.sideWidth).toBe(360);

  // Ultrawide 2560px obeys ratio bounds [0.2, 0.8]
  const ultrawide = computePaneMetrics(2560, 0.9);
  expect(ultrawide.min).toBeCloseTo(2559 * 0.2, 5);
  expect(ultrawide.max).toBeCloseTo(2559 * 0.8, 5);
  expect(ultrawide.chatWidth).toBeCloseTo(2559 * 0.8, 5);
});

test("V05 open tabs track authoritative snapshot tasks and pick neighbour on close", () => {
  expect(syncOpenTaskTabs([], "task-a", d2Tasks)).toEqual(["task-a"]);
  expect(syncOpenTaskTabs(["task-a"], "task-b", d2Tasks)).toEqual(["task-a", "task-b"]);
  expect(syncOpenTaskTabs(["task-a", "task-b"], "task-a", d2Tasks)).toEqual(["task-a", "task-b"]);
  // Unknown task IDs are never fabricated into open tabs
  expect(syncOpenTaskTabs(["task-a"], "ghost", d2Tasks)).toEqual(["task-a"]);
  // Tasks dropped from the authoritative snapshot leave the strip
  expect(syncOpenTaskTabs(["task-a", "task-b"], "task-b", [d2Tasks[1]])).toEqual(["task-b"]);

  expect(closeTaskTab(["task-a", "task-b"], "task-a", "task-a")).toEqual({
    openIds: ["task-b"],
    nextSelected: "task-b",
  });
  expect(closeTaskTab(["task-a", "task-b"], "task-b", "task-b")).toEqual({
    openIds: ["task-a"],
    nextSelected: "task-a",
  });
  expect(closeTaskTab(["task-a", "task-b"], "task-a", "task-b")).toEqual({
    openIds: ["task-b"],
    nextSelected: "task-b",
  });
  expect(closeTaskTab(["task-b"], "task-b", "task-b")).toEqual({
    openIds: [],
    nextSelected: null,
  });
});

test("V05 TaskList groups all 8 authoritative PA states without inventing lifecycle", () => {
  const make = (id: string, state: Task["state"]): Task => ({
    ...d2Tasks[0],
    taskId: id,
    title: id,
    state,
    waiting: state === "waiting" ? h1Task.waiting : null,
    latest: null,
  });
  const tasks: Task[] = [
    make("t-fin", "finished"),
    make("t-run", "running"),
    make("t-wait", "waiting"),
    make("t-pause", "paused"),
    make("t-queue", "queued"),
    make("t-stop", "stopped"),
    make("t-unk", "unknown"),
    make("t-fail", "failed"),
  ];
  const groups = groupTasksForList(tasks);
  expect(groups.map((g) => g.key)).toEqual(["needs_you", "active", "paused", "ended"]);
  expect(groups.map((g) => g.tasks.map((t) => t.taskId))).toEqual([
    ["t-wait"],
    ["t-run", "t-queue"],
    ["t-pause", "t-unk"],
    ["t-fin", "t-stop", "t-fail"],
  ]);
  expect(groupTasksForList([make("only-run", "running")]).map((g) => g.key)).toEqual(["active"]);
  expect(groupTasksForList([])).toEqual([]);
});

test("V05 focus restoration picks connected non-disabled trigger inside chat container first", () => {
  const inside = { isConnected: true, disabled: false, id: "trigger" };
  const detached = { isConnected: false, disabled: false, id: "old" };
  const disabled = { isConnected: true, disabled: true, id: "disabled" };
  const fallbackA = { isConnected: true, disabled: false, id: "quick" };
  const fallbackB = { isConnected: true, disabled: false, id: "composer" };
  const contains = (el: unknown) => el !== detached;

  expect(resolveReturnFocus(inside, contains, [fallbackA, fallbackB])).toBe(inside);
  expect(resolveReturnFocus(detached, contains, [fallbackA, fallbackB])).toBe(fallbackA);
  expect(resolveReturnFocus(disabled, contains, [disabled, fallbackB])).toBe(fallbackB);
  expect(resolveReturnFocus(null, contains, [disabled])).toBeNull();
});

test("V05 FreeGrid, ToolWorkspace and TaskList uphold B↔C contract, B1-FE-03 and stable hooks", () => {
  const freeGrid = appFile("shell/FreeGrid.tsx");
  const workspace = appFile("tasks/ToolWorkspace.tsx");
  const taskList = appFile("tasks/TaskList.tsx");
  const glyph = appFile("tasks/TaskGlyph.tsx");

  // Reuses read-only use-pane-resize and avoids direct localStorage access (B1-FE-03)
  expect(freeGrid).toContain("usePaneResize");
  expect(freeGrid + workspace + taskList + glyph).not.toMatch(/\blocalStorage\b/);
  expect(freeGrid + workspace + taskList + glyph).not.toMatch(/from\s+["']lucide-react["']/);

  // Frozen DOM hooks for existing suites + visual-e (#16, #24)
  expect(freeGrid).toContain("free-grid");
  expect(freeGrid).toContain("data-open");
  expect(freeGrid).toContain("chat-page");
  expect(freeGrid).toContain("data-pane-resizer");

  expect(workspace).toContain("task-workspace");
  expect(workspace).toContain("aria-label");
  expect(workspace).toContain("data-tool-tab");
  expect(workspace).toContain("fitTabs");

  expect(taskList).toContain("task-list");
  expect(taskList).toContain("data-task-list-row");
  expect(taskList).toContain("variant");
  expect(taskList).toContain("onOpenAll");
  expect(taskList).toContain("TaskGlyph");
});

test("BP01 quick rows retain the PA projection without Rome queries, filters or caps", () => {
  const list = appFile("tasks/QuickTaskList.tsx");
  const parts = appFile("tasks/QuickListParts.tsx");
  expect(appFile("tasks/TaskList.tsx")).toContain("<QuickTaskList");
  expect(list).toContain("open(task.taskId)");
  expect(list).toContain("task.received");
  expect(list + parts).not.toMatch(/\.(slice|filter)\(|useChatTaskList|TASKS_SHOWN|@rome\//);
  expect(parts).toContain('role="status"');
  expect(parts).toContain("data-quick-tasks-all");
});
