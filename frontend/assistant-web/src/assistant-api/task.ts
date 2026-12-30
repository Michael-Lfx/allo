import type { z } from "zod";
import type { success } from "./decode";
import type { Intent } from "./inputs";

export type Task = z.output<typeof success.pa_snapshot_get>["tasks"][number];
export function actions(task:Task):Intent["kind"][] {
  if (task.waiting && task.state!=="waiting") return [];
  switch (task.state) {
    case "queued":
    case "running": return ["message","pause","stop"];
    case "waiting":
      if (!task.waiting?.prompt.trim()) return [];
      if (task.waiting.kind==="approval") return ["approve","decline"];
      if (task.waiting.kind==="information") return ["message","pause","stop"];
      return [];
    case "paused": return ["message","resume","stop"];
    case "finished": return ["message"];
    default: return [];
  }
}

export function bindTask(task:Task,kind:Intent["kind"],text="",uploadIds:string[]=[]):Intent {
  if (!actions(task).includes(kind)) throw Error("Action unavailable");
  const answer = kind==="message" || kind==="approve" || kind==="decline";
  return {taskId:task.taskId,expectedRevision:task.revision,kind,text,uploadIds,
    waitId:answer ? task.waiting?.waitId ?? null : null};
}

export function matchesTarget(task:Task, input:Intent) {
  if (!actions(task).includes(input.kind)) return false;
  const expected = bindTask(task,input.kind);
  return expected.taskId===input.taskId && expected.expectedRevision===input.expectedRevision &&
    expected.waitId===input.waitId;
}
