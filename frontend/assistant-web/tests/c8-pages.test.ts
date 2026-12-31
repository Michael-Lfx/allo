import { describe, expect, test } from "bun:test";
import {
  listAssistants,
  readAssistantMessages,
  sendToAssistant,
} from "../src/assistants/lib/assistants-offline";
import {
  artifactLocalName,
  getRomeSession,
  getSessionMetrics,
  listRomeSessionMessages,
  listRomeSessions,
  modelDisplayName,
} from "../src/sessions/lib/sessions-offline";
import {
  costCoverage,
  formatCompactNumber,
  formatCost,
  formatOutcome,
  platformLabel,
} from "../src/sessions/sessions-format";
import { offlineOnboardRequest, z } from "../src/onboard/lib/onboard-offline";
import {
  ChatApiError,
  createDeviceFolder,
  desktopFolderPicker,
  getProjectDisplayName,
  getProjectsAutoSavePolicy,
  listDeviceFiles,
} from "../src/usage-dashboard/lib/projects-offline";

describe("C8 assistants, sessions, onboarding and projects offline helpers", () => {
  test("assistants offline queries stay empty and send fails closed with 501", async () => {
    expect(await listAssistants()).toEqual([]);
    expect(await readAssistantMessages("dot-1", null)).toEqual({ entries: [], nextCursor: null });
    await expect(sendToAssistant("dot-1", "hello")).rejects.toThrow("unavailable offline");
  });

  test("sessions formatting and offline queries stay pure and fail closed", async () => {
    expect(artifactLocalName("morning-brief:planner")).toBe("planner");
    expect(modelDisplayName("claude-sonnet-4")).toBe("claude sonnet 4");
    expect(formatCompactNumber(950)).toBe("950");
    expect(formatCompactNumber(15_000)).toMatch(/15|1\.5/);
    expect(formatCost(null)).toBe("Unavailable");
    expect(platformLabel(null)).toBe("Not in a chat");
    expect(platformLabel("webchat_handoff")).toBe("Webchat Handoff");
    expect(formatOutcome({ completed: 2, error: 1, interrupted: 0, unknown: 0 })).toBe(
      "2 completed · 1 failed",
    );
    expect(
      costCoverage(
        {
          inputTokens: 10,
          outputTokens: 5,
          cacheReadTokens: 0,
          cacheWriteTokens: 0,
          totalTokens: 15,
          costUsd: 0.01,
          costedRunCount: 1,
        },
        3,
      ),
    ).toBe("1 of 3 runs costed");
    expect((await listRomeSessions()).sessions).toEqual([]);
    expect(
      (await getSessionMetrics({ groupBy: "app", trendBy: "app", metric: "runs" })).projections,
    ).toEqual([]);
    expect(await getRomeSession("s-1")).toBeNull();
    expect(await listRomeSessionMessages("s-1")).toEqual([]);
  });

  test("onboarding validator and offline request fail closed without external auth writes", async () => {
    const schema = z.object({
      userId: z.string().trim().min(1, "required"),
      password: z.string().min(8, "too short"),
    });
    expect(schema.validate({ userId: "  ", password: "123" })).toEqual({
      userId: ["required"],
      password: ["too short"],
    });
    expect(schema.validate({ userId: "alice", password: "longpassword" })).toEqual({
      userId: [],
      password: [],
    });
    expect((await offlineOnboardRequest("/api/onboard/create-account")).status).toBe(501);
  });

  test("projects offline helpers keep manual autosave and reject device folder mutations", async () => {
    expect(getProjectDisplayName("projects/demo")).toBe("demo");
    expect(
      getProjectsAutoSavePolicy({
        assetUrl: null,
        content: "",
        editable: true,
        kind: "text",
        mimeType: "text/markdown",
        path: "projects/demo/notes.md",
        size: 0,
      }),
    ).toBe(false);
    expect(desktopFolderPicker()).toBeNull();
    await expect(listDeviceFiles("dev-1")).rejects.toBeInstanceOf(ChatApiError);
    await expect(createDeviceFolder("dev-1", "/tmp", "demo")).rejects.toBeInstanceOf(ChatApiError);
  });
});
