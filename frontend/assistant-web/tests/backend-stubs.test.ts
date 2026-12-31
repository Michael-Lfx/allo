import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { ALL_BACKEND_GAP_IDS, BACKEND_GAPS, createBackendStubs } from "../src/backend-stubs";

test("W0 backend gap registry defines action, expected outcome, and failure example for every gap", () => {
  expect(ALL_BACKEND_GAP_IDS.length).toBeGreaterThanOrEqual(30);
  const doc = readFileSync("docs/BACKEND-GAPS.md", "utf8");
  for (const id of ALL_BACKEND_GAP_IDS) {
    const meta = BACKEND_GAPS[id];
    expect(meta.id).toBe(id);
    expect(meta.module.trim().length).toBeGreaterThan(0);
    expect(meta.suggestedCommand.trim().length).toBeGreaterThan(0);
    expect(meta.action.trim().length).toBeGreaterThan(0);
    expect(meta.expected.trim().length).toBeGreaterThan(0);
    expect(meta.failureExample.trim().length).toBeGreaterThan(0);
    expect(doc).toContain("`" + id + "`");
  }
});

test("W0 default backend stubs explicitly return unavailable and never fake success", async () => {
  const stubs = createBackendStubs();
  for (const id of ALL_BACKEND_GAP_IDS) {
    expect(stubs.isSupported(id)).toBe(false);
  }

  const samples = await Promise.all([
    stubs.sendMessageWithReply({ target: "main", text: "hi", replyToMessageId: "m1" }),
    stubs.renameTask({ taskId: "t1", title: "new" }),
    stubs.archiveTask({ taskId: "t1", archived: true }),
    stubs.submitStructuredQuestion({ taskId: "t1", revision: "1", waitId: "w1", answers: { q1: "yes" } }),
    stubs.saveRoutine({ title: "Daily", kind: "recurring", scheduleLabel: "09:00", enabled: true }),
    stubs.saveRoutine({ title: "Cron", kind: "recurring", scheduleLabel: "custom", cronExpression: "*/5 * * * *", enabled: true }),
    stubs.saveRoutine({ title: "Ping", kind: "reminder", scheduleLabel: "tomorrow", enabled: true }),
    stubs.readControlledImage({ assetId: "a1" }),
    stubs.listSlashSkills(),
    stubs.listChatOutputs({}),
    stubs.exportOrOpenFile({ assetId: "a1", action: "export" }),
    stubs.readTurnTrace({ turnId: "turn-1" }),
    stubs.saveMemory({ title: "Pref", content: "zh-CN" }),
    stubs.mutateWorkingFolder({ action: "add" }),
    stubs.mutateWorkspaceFile({ action: "mkdir", targetId: "root", nextName: "docs" }),
    stubs.createTopic({ title: "Topic A" }),
    stubs.deleteTopicPermanently({ topicId: "topic-1" }),
    stubs.startVoiceInput(),
    stubs.mutateConnection({ serviceId: "calendar", action: "connect" }),
    stubs.exportDiagnostics(),
    stubs.mutateApp({ appId: "brief", action: "enable" }),
  ]);

  for (const result of samples) {
    expect(result.ok).toBe(false);
    expect(result.status).toBe("unavailable");
  }
  expect(samples[4].status === "unavailable" && samples[4].gapId).toBe("BG-010A");
  expect(samples[5].status === "unavailable" && samples[5].gapId).toBe("BG-010B");
  expect(samples[6].status === "unavailable" && samples[6].gapId).toBe("BG-010C");
  expect(samples[16].status === "unavailable" && samples[16].gapId).toBe("BG-006D");
});

test("W0 backend stubs support isolated test overrides for expected and failure verification", async () => {
  const stubs = createBackendStubs({
    supportedGaps: new Set(["BG-002", "BG-009"]),
    sendMessageWithReply: async ({ replyToMessageId }) =>
      replyToMessageId === "missing"
        ? { ok: false, status: "error", gapId: "BG-002", code: "NOT_FOUND", message: "Original message missing" }
        : { ok: true, status: "ok", data: { messageId: "m-reply-1" } },
  });

  expect(stubs.isSupported("BG-002")).toBe(true);
  expect(stubs.isSupported("BG-006")).toBe(false);

  const okRes = await stubs.sendMessageWithReply({ target: "main", text: "follow up", replyToMessageId: "m-1" });
  expect(okRes).toEqual({ ok: true, status: "ok", data: { messageId: "m-reply-1" } });

  const errRes = await stubs.sendMessageWithReply({ target: "main", text: "follow up", replyToMessageId: "missing" });
  expect(errRes).toEqual({
    ok: false,
    status: "error",
    gapId: "BG-002",
    code: "NOT_FOUND",
    message: "Original message missing",
  });
});

test("W4 memory and folder reads cannot imply an empty or authorized workspace", async () => {
  const stubs = createBackendStubs();
  expect(await stubs.listMemories()).toMatchObject({ok: false, status: "unavailable", gapId: "BG-022"});
  expect(await stubs.listWorkingFolders()).toMatchObject({ok: false, status: "unavailable", gapId: "BG-023"});
});

test("R15 five-column handoff agrees with every registry entry",()=>{
  const doc=readFileSync("docs/BACKEND-GAPS.md","utf8");
  const rows=doc.split(/\r?\n/).filter(line=>line.startsWith("| `BG-"));
  expect(rows.length).toBe(ALL_BACKEND_GAP_IDS.length);
  for(const id of ALL_BACKEND_GAP_IDS){
    const {module,phase,action,expected,failureExample}=BACKEND_GAPS[id];
    const row=rows.find(line=>line.startsWith("| `"+id+"` "));
    expect(row?.split("|").slice(1,-1).map(v=>v.trim())).toEqual(["`"+id+"` "+module,phase,action,expected,failureExample]);
  }
  for(const feature of ["Vault","Spaces","Favors","设备目录","链接预览","反馈与分支","资产归属"])
    expect(doc).toContain(feature);
});
