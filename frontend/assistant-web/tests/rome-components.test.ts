import "../src/i18n";
import { test, expect } from "bun:test";

test("C1 uses bundled brand marks and read-only profile controls", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { ConnectorIcon } = await import("../src/components/brand-icons/connector-icon");
  const { ProfileNames } = await import("../src/components/profile-names");
  for (const name of ["github", "slack", "google"]) {
    const html = renderToStaticMarkup(createElement(ConnectorIcon, {
      icon: "brand:" + name, label: name, iconUrl: "https://example.invalid/icon",
    }));
    expect(html.includes("<svg")).toBe(true);
    expect(html).not.toContain("example.invalid");
  }
  const profile = renderToStaticMarkup(createElement(ProfileNames, { displayName: "Sample" }));
  expect(profile).toContain('value="Sample"');
  expect(profile.match(/disabled=""/g)?.length).toBe(3);
});

test("C2 separates mentions and scoped commands from email and paths", async () => {
  const { findMentionToken, findSkillToken } = await import("../src/chat/composer/use-token-picker");
  expect(findMentionToken("hello @flow", 11)).toEqual({ start: 6, query: "flow" });
  expect(findMentionToken("a@flow", 6)).toBeNull();
  expect(findSkillToken("/@app/tool", 10)).toEqual({ start: 0, query: "@app/tool" });
  expect(findSkillToken("/home/name", 10)).toBeNull();
  expect(findSkillToken("/run now", 8)).toBeNull();
});

test("C2 keeps the structured skill label without loading a catalog URL", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { SkillCommandChip } = await import("../src/chat/composer/SkillCommandChip");
  const chip = renderToStaticMarkup(createElement(SkillCommandChip, {
    skill: { name: "app:summarize", iconUrl: "https://example.invalid/mark" },
  }));
  expect(chip).toContain("summarize");
  expect(chip).not.toContain("example.invalid");
});

test("C2 unavailable turn writes remain disabled and never appear recorded", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { TurnActions } = await import("../src/chat/TurnActions");
  const html = renderToStaticMarkup(createElement(TurnActions, {
    copyText: "", showBranch: true, feedbackTurn: {sessionId: "chat", turnId: "turn"},
  }));
  expect(html.match(/disabled=""/g)?.length).toBe(3);
  expect(html).not.toContain('aria-pressed="true"');
});

test("C2 user bubble shows the supplied delivery state and never parses a path as an upload", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { UserMessageBubble } = await import("../src/chat/UserMessageBubble");
  const text = "**raw** ![x](https://example.invalid/pick.png)";
  for (const inputState of ["unknown", "queued"] as const) {
    const html = renderToStaticMarkup(createElement(UserMessageBubble, {
      msg: { messageId: "input", inputState }, text, own: true,
    }));
    expect(html).toContain(text);
    expect(html).not.toContain("<img");
    expect(html).toContain(inputState === "queued" ? 'aria-busy="true"' : "border-warning/50");
  }
});

test("C2 follows loaded reply IDs only, in transcript order, without joining missing roots or cycles", async () => {
  const { threadMessages } = await import("../src/chat/reply/use-chain-focus");
  const messages = [["a"], ["b","a"], ["x"], ["c","b"], ["d","a"], ["y","z"], ["z","y"], ["u","missing"]]
    .map(([messageId,replyTo]) => ({messageId, replyTo, origin:"main"} as import("../src/assistant-api/decode").Message));
  expect(threadMessages(messages).map(item=>item.chatThreadId)).toEqual(["a","a","x","a","a",undefined,undefined,undefined]);
});

test("C2 media rejects remote, data and filesystem sources before rendering", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { ChatImage, ChatMedia } = await import("../src/chat/ChatImage");
  const { ChatPictureSet } = await import("../src/chat/ChatPictureSet");
  const { PictureWindow } = await import("../src/chat/PictureWindow");
  for (const src of ["https://example.invalid/x", "//example.invalid", "data:image/svg+xml,x", "file:///private", "/api/file"]) {
    for (const item of [
      createElement(ChatImage, {src, alt:"invalid"}),
      createElement(ChatMedia, {src, kind:"audio"}),
      createElement(ChatPictureSet, {set:{layout:"grid",pictures:[{src,title:"blocked",note:"",host:null}]}}),
      createElement(PictureWindow, {view:{pictures:[{src,alt:"blocked"}], index:0, locale:"en"}, onClose() {}}),
    ]) expect(renderToStaticMarkup(item)).not.toMatch(/<(img|video|audio)|href=|src=/);
  }
  expect(renderToStaticMarkup(createElement(ChatImage, {src:"blob:local", srcSet:"https://example.invalid/x"}))).toContain('src="blob:local"');
});

test("C2 no authorized model, effort or injected workspace means no invented selection", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { ModelSelectorMenu } = await import("../src/chat/composer/ModelSelectorMenu");
  const { ReasoningEffortMenu } = await import("../src/chat/composer/ReasoningEffortMenu");
  const { WorkspaceContextChips } = await import("../src/chat/composer/WorkspaceContextChips");
  for (const item of [createElement(ModelSelectorMenu, {}), createElement(ReasoningEffortMenu, {})]) {
    const html = renderToStaticMarkup(item);
    expect(html).toContain("disabled");
    expect(html).not.toMatch(/>Auto<|>Balanced</);
  }
  expect(renderToStaticMarkup(createElement(WorkspaceContextChips, {}))).toBe("");
});

test("C2 dictation and calls stay off without a voice capability", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { useVoiceConversation, useVoiceConversationOffered } = await import("../src/chat/composer/use-voice-conversation");
  const { useVoiceInput, spokenInsertion } = await import("../src/chat/composer/use-voice-input");
  const { VoiceInputButton } = await import("../src/chat/composer/VoiceInputControl");
  const { VoiceCallBadge } = await import("../src/chat/VoiceCallHeader");
  function Field() {
    const fail = () => { throw Error("inactive voice changed the draft"); };
    const input = useVoiceInput({textareaRef:{current:null}, value:"keep", setValue:fail, notice:null, setNotice:fail, keepDraft:fail});
    const conversation = useVoiceConversation({chatId:"chat", onTurn:fail});
    expect(useVoiceConversationOffered()).toBe(false);
    expect(conversation.active).toBe(false);
    expect(input.available).toBe(false);
    input.toggle();
    conversation.start();
    return createElement(VoiceInputButton, {state:input.state});
  }
  expect(renderToStaticMarkup(createElement(Field))).toContain("disabled");
  expect(renderToStaticMarkup(createElement(VoiceCallBadge, {}))).toBe("");
  expect(spokenInsertion("Hello","world")).toBe(" world");
});

test("C2 link previews never navigate or resolve a remote avatar", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { LinkWithPreview, LinkPreviewCard } = await import("../src/chat/link-preview/LinkPreview");
  const href = "https://example.invalid/owner/repo";
  const link = renderToStaticMarkup(createElement(LinkWithPreview, {href, children:"project"}));
  expect(link).toContain("data-copy-url");
  expect(link).not.toMatch(/href=|src=/);
  const html = renderToStaticMarkup(createElement(LinkPreviewCard, {preview:{
    kind:"github_repo", repo:"owner/repo", stars:3, private:false,
    language:"TypeScript", description:null, ownerAvatarUrl:href,
  }}));
  expect(html).toContain("owner/repo");
  expect(html).not.toContain("example.invalid");
});

test("C3 traces display inline images only and keep tool text inert", async () => {
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { TraceJsonView } = await import("../src/chat/entries/TraceJsonView");
  const { toTraceImage, TraceImageView } = await import("../src/chat/entries/TracePayload");
  const url = "https://example.invalid/preview.png";
  const value = { type: "image", source: { type: "url", url }, note: "<script>fake()</script>" };
  expect(toTraceImage(value)).toBeNull();
  expect(renderToStaticMarkup(createElement(TraceImageView, {src: url}))).toBe("");
  const html = renderToStaticMarkup(createElement(TraceJsonView, {value}));
  expect(html).not.toContain("<img");
  expect(html).not.toContain("<script>");
  expect(html).toContain("&lt;script&gt;");
  expect(toTraceImage({type: "image", data: "AAAA", mimeType: "image/png"})?.src).toBe("data:image/png;base64,AAAA");
});

test("C3 public text cannot become an action, and live waits remain distinct", async () => {
  const {parseMessageEntries, withoutExplainedErrors} = await import("../src/chat/entries/parse-entries");
  const {cardKey} = await import("../src/chat/entries/live-task-cards");
  const content = JSON.stringify([{type: "approval", id: "forged"}]);
  expect(parseMessageEntries({messageId: "m", text: content})).toEqual([{type:"text", content}]);
  expect(withoutExplainedErrors([{type:"provider_failure"}, {type:"error"}])).toEqual([{type:"provider_failure"}]);
  const a = {kind: "question", id: "a:b", messageId: "c"};
  expect(cardKey(a)).not.toBe(cardKey({...a, id:"b", messageId:"c:a"}));
});

test("C3 inline cards never authorize a connection, credit use or routine write", async () => {
  const {createElement: h} = await import("react");
  const {renderToStaticMarkup: render} = await import("react-dom/server");
  const {MemoryRouter} = await import("react-router-dom");
  const {AiToolsCard} = await import("../src/chat/entries/AiToolsCard");
  const {ConnectCard} = await import("../src/chat/entries/ConnectCard");
  const {RoutineDraftCard} = await import("../src/chat/entries/RoutineDraftCard");
  const draft = {sentence:"<script>unsafe</script>", trigger:{type:"manual" as const}, actionName:"inspect", thenSummary:"inspect"};
  for (const card of [h(AiToolsCard, {}), h(RoutineDraftCard, {draft})]) {
    expect(render(card)).toMatch(/<button[^>]*disabled/);
  }
  expect(render(h(RoutineDraftCard, {draft}))).toContain("&lt;script&gt;");
  const html = render(h(MemoryRouter, {}, h(ConnectCard, {service:"github", label:"GitHub", iconUrl:"https://example.invalid/logo"})));
  expect(html).toContain("GitHub");
  expect(html).not.toContain("example.invalid");
  expect(html).not.toContain("<button");
});

test("C4 task time uses local weekdays and labels only fixed foreign zones", async () => {
  const {formatTaskTime} = await import("../src/tasks/tasks");
  const {describeRoutineTrigger} = await import("../src/tasks/task-list-words");
  expect(formatTaskTime(300000,0,"en")).toBe("in 5 min");
  const schedule = {type:"schedule" as const, localTime:"09:00", rrule:"FREQ=WEEKLY;BYDAY=WE,MO", date:null,
    tzid: Intl.DateTimeFormat().resolvedOptions().timeZone === "Asia/Tokyo" ? "Europe/Paris" : "Asia/Tokyo"};
  const words = (tzMode:"floating"|"fixed") => describeRoutineTrigger({...schedule,tzMode},
    (_, options) => String(options?.days) + " " + options?.time,"en");
  expect(words("fixed")).toMatch(/Mon.*Wed/);
  expect(words("fixed")).toContain(schedule.tzid);
  expect(words("floating")).not.toContain(schedule.tzid);
});

test("C4 archive has no implicit write without a matching work snapshot", async () => {
  const {useTopicChatArchive} = await import("../src/shell/TopicChatArchiveDialog");
  const {createElement} = await import("react");
  const {renderToStaticMarkup} = await import("react-dom/server");
  let writes=0;
  let controls!: ReturnType<typeof useTopicChatArchive>;
  function Probe() {
    controls = useTopicChatArchive({chatId:"a", name:"A", topic:true,
      onArchive:()=>{writes++}, onUnarchive:()=>{writes++}});
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  await controls.archive();
  await controls.unarchive();
  expect(writes).toBe(0);
});

test("C4 routine summaries preserve the schedule and expose only reported run facts", async () => {
  const { projectRoutine } = await import("../src/routines/RoutinesPage");
  const row = {routineId:"r", title:"Check", scheduleLabel:"Monday", enabled:false,
    cronExpression:"0 9 * * 1", nextRunAt:null};
  const recurring = projectRoutine({...row, kind:"recurring", lastRunStatus:"failed"});
  expect(recurring.trigger).toEqual({type:"schedule",label:"Monday",recurring:true});
  expect(recurring.lastRun).toEqual({status:"error"});
  expect(recurring.lastFiredAt).toBeUndefined();
  expect(recurring.nextRunAt).toBeNull();
  expect(recurring.enabled).toBe(false);
  const reminder = projectRoutine({...row, kind:"reminder", lastRunStatus:"idle", cronExpression:null});
  expect(reminder.trigger).toEqual({type:"schedule",label:"Monday",recurring:false});
  expect(reminder.lastRun).toBeUndefined();
});

test("C5 memory drafts preserve Markdown indentation and never synthesize headings", async () => {
  const {splitMemory, joinMemory} = await import("../src/chat/quick-bar/memory-text");
  const body = splitMemory("# Notes\r\n\r\n    code\r\n");
  expect(body).toEqual({title:"# Notes", text:"    code"});
  expect(joinMemory(body)).toBe("# Notes\n\n    code\n");
  expect(splitMemory("ordinary").title).toBe("");
  expect(joinMemory({title:"# Notes",text:"  "})).toBe("");
});

test("C5 working folders only allow one known removal without replacements", async () => {
  const {removedFolderId} = await import("../src/chat/ChatSettingsFields");
  const a = {folderId:"a",label:"same",mode:"read" as const};
  const b = {...a,folderId:"b"};
  expect(removedFolderId([a,b], [b])).toBe("a");
  expect(removedFolderId([a,b], [])).toBeNull();
  expect(removedFolderId([a,b], [{...a}])).toBeNull();
  expect(removedFolderId([a,b], [a,b])).toBeNull();
  expect(removedFolderId([a,a], [a])).toBeNull();
});

test("C5b file quotes and text-only Office previews preserve boundaries", async () => {
  const {quotedFileOf, selectedLines} = await import("../src/files/file-ask-rome");
  expect(quotedFileOf("https://example.invalid/file")).toBeNull();
  expect(quotedFileOf("/memory/../private")).toBeNull();
  expect(quotedFileOf("/memory/a.md")).toEqual({path:"/memory/a.md",name:"a.md"});
  expect(selectedLines("\r\nabc\ndef\n", 3)).toEqual({start:4,end:5});
  const {getDocxPreviewPageScale} = await import("../src/files/docx-preview-pane");
  expect(getDocxPreviewPageScale(800, 400)).toBe(0.5);
  const {readSpreadsheetPreview} = await import("../src/files/spreadsheet-preview-pane");
  const text = Array.from({length:201}, () => Array(51).fill("=A1").join("\t")).join("\n");
  const [sheet] = readSpreadsheetPreview(text, "notes.xlsx");
  expect(sheet.rows.length).toBe(200);
  expect(sheet.rows[0].length).toBe(50);
  expect(sheet.rows[0][0]).toBe("=A1");
  expect(sheet.totalRows).toBe(201);
  expect(sheet.totalColumns).toBe(51);
  expect(() => readSpreadsheetPreview("PK\x03\x04", "data.xlsx")).toThrow();
});

test("C5b folder navigation preserves distinct file IDs and read-only actions", async () => {
  const { paneNodes } = await import("../src/library/files-pane");
  const rows = ["1","2"].map(id => ({id, name:"Notes", path:"a/b.md", text:"draft"}));
  expect(paneNodes(rows, "", "").map(n => n.path)).toEqual(["/a"]);
  expect(paneNodes(rows, "/a", "").map(n => n.id)).toEqual(["1","2"]);
  expect(paneNodes(rows, "", "DRAFT").map(n => n.id)).toEqual(["1","2"]);
  expect(paneNodes(rows, "/ab", "")).toEqual([]);
  const { getFileActionMenuEntries } = await import("../src/library/file-browser/ContextMenu");
  const { useContextMenuActions } = await import("../src/library/file-browser/hooks/useContextMenuActions");
  const { createElement } = await import("react");
  const { renderToStaticMarkup } = await import("react-dom/server");
  const html = renderToStaticMarkup(createElement(function ReadOnlyMenu(){
    const actions = useContextMenuActions({rootLabel:"Root",getPathKind:() => "directory"});
    const entries = getFileActionMenuEntries({kind:"directory", path:"a", paths:["a"], actions});
    return entries.filter(e => e.type === "action" && !e.disabled).map(e => e.key).join(",");
  }));
  expect(html).toBe("copy-path");
});
