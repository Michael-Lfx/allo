import type { SessionController } from "../assistant-api/session";
import { Chat } from "../chat/Chat";
import { ToolWorkspace } from "../tasks/ToolWorkspace";

export function FreeGrid({app}:{app:SessionController}) {
  const selected=app.targetTask??null;
  const {snapshot}=app.view;
  const task=snapshot?.tasks.find(item=>item.taskId===selected);
  return <div data-fills-viewport className="free-grid" data-open={!!task}>
    <div className="chat-page">
      <Chat app={app}/>
    </div>
    {task && <ToolWorkspace key={task.taskId} task={task} app={app} close={()=>app.selectTask()}/>}
  </div>;
}
