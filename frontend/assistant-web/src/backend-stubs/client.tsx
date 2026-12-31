import { createContext, useContext, type ReactNode } from "react";
import { BACKEND_GAPS } from "./registry";
import type { BackendGapId, BackendStubs, StubUnavailableResult } from "./types";

function unavailable(gapId: BackendGapId): StubUnavailableResult {
  const meta = BACKEND_GAPS[gapId];
  return {
    ok: false,
    status: "unavailable",
    gapId,
    phase: meta.phase,
    reason: `${meta.module}（${gapId}）后端尚未接入`,
    suggestedCommand: meta.suggestedCommand,
  };
}

export type BackendStubsOverrides = Partial<Omit<BackendStubs, "getGapMeta">> & {
  supportedGaps?: ReadonlySet<BackendGapId>;
};

/**
 * Default frontend-first adapter: every unimplemented backend operation returns
 * an explicit `status: "unavailable"` response and NEVER fakes success.
 * Tests and preview harnesses may inject controlled overrides per gap.
 */
export function createBackendStubs(overrides: BackendStubsOverrides = {}): BackendStubs {
  const supported = overrides.supportedGaps ?? new Set<BackendGapId>();

  const defaults: BackendStubs = {
    isSupported: (gapId) => supported.has(gapId),
    getGapMeta: (gapId) => BACKEND_GAPS[gapId],

    // H3
    sendMessageWithReply: async () => unavailable("BG-002"),
    renameTask: async () => unavailable("BG-009"),
    archiveTask: async () => unavailable("BG-009"),
    submitStructuredQuestion: async () => unavailable("BG-020"),
    listRoutines: async () => unavailable("BG-010A"),
    saveRoutine: async (input) => {
      if (input.cronExpression) return unavailable("BG-010B");
      return unavailable(input.kind === "reminder" ? "BG-010C" : "BG-010A");
    },
    toggleRoutine: async () => unavailable("BG-010A"),

    // H4
    readControlledImage: async () => unavailable("BG-001"),
    listSlashSkills: async () => unavailable("BG-003"),
    listChatOutputs: async () => unavailable("BG-011"),
    readFileMetadata: async () => unavailable("BG-012"),
    exportOrOpenFile: async () => unavailable("BG-013"),
    readTurnTrace: async () => unavailable("BG-021"),
    listMemories: async () => unavailable("BG-022"),
    saveMemory: async () => unavailable("BG-022"),
    deleteMemory: async () => unavailable("BG-022"),
    listWorkingFolders: async () => unavailable("BG-023"),
    mutateWorkingFolder: async () => unavailable("BG-023"),
    mutateWorkspaceFile: async () => unavailable("BG-024"),
    readSyncStatus: async () => unavailable("BG-025"),
    listAssistants: async () => unavailable("BG-028"),

    // H5 & Product-Decision
    listTopics: async () => unavailable("BG-006"),
    createTopic: async () => unavailable("BG-006"),
    updateTopic: async () => unavailable("BG-006"),
    deleteTopicPermanently: async () => unavailable("BG-006D"),
    listChannels: async () => unavailable("BG-007"),
    saveChannel: async () => unavailable("BG-007"),
    searchMessages: async () => unavailable("BG-008"),
    listPinnedMessages: async () => unavailable("BG-019"),
    togglePinMessage: async () => unavailable("BG-019"),
    selectModelPreference: async () => unavailable("BG-005"),
    startVoiceInput: async () => unavailable("BG-004"),
    stopVoiceInput: async () => unavailable("BG-004"),
    saveGeneralPreferences: async () => unavailable("BG-014"),
    listConnections: async () => unavailable("BG-015"),
    mutateConnection: async () => unavailable("BG-015"),
    exportDiagnostics: async () => unavailable("BG-016"),
    checkForUpdates: async () => unavailable("BG-027"),
    listApps: async () => unavailable("BG-026"),
    mutateApp: async () => unavailable("BG-026"),
    listSessions: async () => unavailable("BG-029"),
    completeOnboarding: async () => unavailable("BG-030"),
    readUsageSources: async () => unavailable("BG-017"),
    readUsageTasksPage: async () => unavailable("BG-018"),
  };

  const { supportedGaps: _ignored, ...methodOverrides } = overrides;
  return { ...defaults, ...methodOverrides };
}

const defaultBackendStubs = createBackendStubs();

const BackendStubsContext = createContext<BackendStubs>(defaultBackendStubs);

export function BackendStubsProvider({
  value,
  children,
}: {
  value?: BackendStubs;
  children: ReactNode;
}) {
  return (
    <BackendStubsContext.Provider value={value ?? defaultBackendStubs}>
      {children}
    </BackendStubsContext.Provider>
  );
}

export function useBackendStubs(): BackendStubs {
  return useContext(BackendStubsContext);
}
