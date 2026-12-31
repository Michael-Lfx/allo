import type { Task } from "../assistant-api/task";
import { TaskGlyph } from "./TaskGlyph";

export function TaskLink({ task, label, onOpen }: {
  task: Task;
  label: string;
  onOpen: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onOpen}
      className="open-source-task text-left text-ui"
      data-task-link={task.taskId}
      data-status={task.state}
    >
      <span data-task-link-mark>
        <TaskGlyph state={task.state} className="size-3.5" />
      </span>
      <span data-task-link-name className="text-foreground">
        {label} · {task.title}
      </span>
    </button>
  );
}
