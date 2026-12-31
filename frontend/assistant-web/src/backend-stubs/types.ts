export type BackendPhase = "H3" | "H4" | "H5" | "product-decision";

export type BackendGapId =
  | "BG-001"
  | "BG-002"
  | "BG-003"
  | "BG-004"
  | "BG-005"
  | "BG-006"
  | "BG-006D"
  | "BG-007"
  | "BG-008"
  | "BG-009"
  | "BG-010A"
  | "BG-010B"
  | "BG-010C"
  | "BG-011"
  | "BG-012"
  | "BG-013"
  | "BG-014"
  | "BG-015"
  | "BG-016"
  | "BG-017"
  | "BG-018"
  | "BG-019"
  | "BG-020"
  | "BG-021"
  | "BG-022"
  | "BG-023"
  | "BG-024"
  | "BG-025"
  | "BG-026"
  | "BG-027"
  | "BG-028"
  | "BG-029"
  | "BG-030"
  | "BG-031"
  | "BG-032"
  | "BG-033"
  | "BG-034"
  | "BG-035"
  | "BG-036"
  | "BG-037"
  | "BG-038"
  | "BG-039"
  | "BG-040"
  | "BG-041"
  | "BG-042"
  | "BG-043"
  | "BG-044"
  | "BG-045"
  | "BG-046"
  | "BG-047"
  | "BG-048"
  | "BG-049"
  | "BG-DOC";

export interface BackendGapMeta {
  readonly id: BackendGapId;
  readonly phase: BackendPhase;
  readonly module: string;
  readonly suggestedCommand: string;
  readonly action: string;
  readonly expected: string;
  readonly failureExample: string;
}

export interface StubUnavailableResult {
  readonly ok: false;
  readonly status: "unavailable";
  readonly gapId: BackendGapId;
  readonly phase: BackendPhase;
  readonly reason: string;
  readonly suggestedCommand: string;
}

export interface StubFailureResult {
  readonly ok: false;
  readonly status: "error";
  readonly gapId: BackendGapId;
  readonly code: string;
  readonly message: string;
}

export interface StubSuccessResult<T> {
  readonly ok: true;
  readonly status: "ok";
  readonly data: T;
}

export type StubResult<T> =
  | StubSuccessResult<T>
  | StubUnavailableResult
  | StubFailureResult;

export interface SlashSkillSummary {
  readonly id: string;
  readonly command: string;
  readonly title: string;
  readonly description: string;
  readonly group: string;
}

export interface TopicSummary {
  readonly topicId: string;
  readonly title: string;
  readonly channelId: string | null;
  readonly pinned: boolean;
  readonly archived: boolean;
  readonly updatedAt: string;
}

export interface ChannelSummary {
  readonly channelId: string;
  readonly name: string;
  readonly collapsed: boolean;
}

export interface RoutineSummary {
  readonly routineId: string;
  readonly title: string;
  readonly kind: "recurring" | "reminder";
  readonly scheduleLabel: string;
  readonly cronExpression: string | null;
  readonly enabled: boolean;
  readonly nextRunAt: string | null;
  readonly lastRunStatus: "idle" | "running" | "succeeded" | "failed";
}

export interface MemoryItem {
  readonly memoryId: string;
  readonly title: string;
  readonly path: string;
  readonly updatedAt: string;
  readonly content: string;
}

export interface WorkingFolderItem {
  readonly folderId: string;
  readonly label: string;
  readonly mode: "read" | "read_write";
}

export interface TraceRunSummary {
  readonly traceId: string;
  readonly turnId: string;
  readonly status: "running" | "completed" | "failed";
  readonly summary: string;
  readonly steps: readonly {
    readonly stepId: string;
    readonly kind: "thinking" | "tool" | "subagent";
    readonly title: string;
    readonly status: "running" | "done" | "error";
    readonly detail?: string;
  }[];
}

export interface OutputArtifactSummary {
  readonly outputId: string;
  readonly messageId: string;
  readonly taskId: string | null;
  readonly name: string;
  readonly revision: string;
  readonly mimeType: string | null;
  readonly byteSize: number | null;
  readonly updatedAt: string;
}

export interface ConnectionSummary {
  readonly serviceId: string;
  readonly name: string;
  readonly category: string;
  readonly status: "connected" | "disconnected" | "expired";
  readonly accountLabel: string | null;
}

export interface InstalledAppSummary {
  readonly appId: string;
  readonly name: string;
  readonly summary: string;
  readonly builtin: boolean;
  readonly route: string;
  readonly enabled: boolean;
}

export interface AssistantSummary {
  readonly assistantId: string;
  readonly name: string;
  readonly summary: string;
  readonly builtin: boolean;
  readonly skills: readonly string[];
}

export interface SessionActivitySummary {
  readonly sessionId: string;
  readonly title: string;
  readonly updatedAt: string;
  readonly turnCount: number;
  readonly toolCount: number;
}

export interface PinnedMessageItem {
  readonly messageId: string;
  readonly preview: string;
  readonly pinnedAt: string;
}

export interface BackendStubs {
  /** Check whether a backend gap is wired in the current host/adapter. */
  isSupported(gapId: BackendGapId): boolean;
  getGapMeta(gapId: BackendGapId): BackendGapMeta;

  // H3 · Reply, Task Management, Structured Questions/Approvals, Routines
  sendMessageWithReply(input: {
    target: string;
    text: string;
    replyToMessageId: string;
  }): Promise<StubResult<{ messageId: string }>>;
  renameTask(input: { taskId: string; title: string }): Promise<StubResult<{ taskId: string; title: string }>>;
  archiveTask(input: { taskId: string; archived: boolean }): Promise<StubResult<{ taskId: string; archived: boolean }>>;
  submitStructuredQuestion(input: {
    taskId: string;
    revision: string;
    waitId: string;
    answers: Record<string, string | readonly string[]>;
  }): Promise<StubResult<{ accepted: true }>>;
  listRoutines(): Promise<StubResult<readonly RoutineSummary[]>>;
  saveRoutine(input: {
    routineId?: string;
    title: string;
    kind: "recurring" | "reminder";
    scheduleLabel: string;
    cronExpression?: string | null;
    enabled: boolean;
  }): Promise<StubResult<RoutineSummary>>;
  toggleRoutine(input: { routineId: string; enabled: boolean }): Promise<StubResult<RoutineSummary>>;

  // H4 · Controlled Images, Skills, Outputs, File Ops, Traces, Memory, Workspace Folders, Sync, Assistants
  readControlledImage(input: {
    assetId: string;
    revision?: string;
  }): Promise<StubResult<{ mimeType: string; dataUrl: string }>>;
  listSlashSkills(): Promise<StubResult<readonly SlashSkillSummary[]>>;
  listChatOutputs(input: {
    cursor?: string | null;
    query?: string;
    kind?: string;
  }): Promise<StubResult<{ items: readonly OutputArtifactSummary[]; nextCursor: string | null }>>;
  readFileMetadata(input: {
    assetId: string;
    revision?: string;
  }): Promise<StubResult<{ byteSize: number | null; mimeType: string | null; updatedAt: string | null }>>;
  exportOrOpenFile(input: {
    assetId: string;
    revision?: string;
    action: "export" | "open_system";
  }): Promise<StubResult<{ completed: true }>>;
  readTurnTrace(input: { turnId: string }): Promise<StubResult<TraceRunSummary>>;
  listMemories(): Promise<StubResult<readonly MemoryItem[]>>;
  saveMemory(input: { memoryId?: string; title: string; content: string }): Promise<StubResult<MemoryItem>>;
  deleteMemory(input: { memoryId: string }): Promise<StubResult<{ deleted: true }>>;
  listWorkingFolders(): Promise<StubResult<readonly WorkingFolderItem[]>>;
  mutateWorkingFolder(input: {
    action: "add" | "remove";
    folderId?: string;
  }): Promise<StubResult<readonly WorkingFolderItem[]>>;
  mutateWorkspaceFile(input: {
    action: "mkdir" | "rename" | "move";
    targetId: string;
    nextName?: string;
  }): Promise<StubResult<{ updated: true }>>;
  readSyncStatus(): Promise<StubResult<{ status: "idle" | "syncing" | "conflict"; changedCount: number }>>;
  listAssistants(): Promise<StubResult<readonly AssistantSummary[]>>;

  // H5 · Topics, Channels, Search, Pins, Models, Apps, Connections, Settings, Diagnostics, Updates, Usage, Sessions, Onboard
  listTopics(): Promise<StubResult<readonly TopicSummary[]>>;
  createTopic(input: { title?: string; channelId?: string | null }): Promise<StubResult<TopicSummary>>;
  updateTopic(input: {
    topicId: string;
    title?: string;
    pinned?: boolean;
    archived?: boolean;
    channelId?: string | null;
  }): Promise<StubResult<TopicSummary>>;
  deleteTopicPermanently(input: { topicId: string }): Promise<StubResult<{ deleted: true }>>;
  listChannels(): Promise<StubResult<readonly ChannelSummary[]>>;
  saveChannel(input: { channelId?: string; name: string }): Promise<StubResult<ChannelSummary>>;
  searchMessages(input: { query: string; scope?: "all" | "topics" | "messages" | "tasks" }): Promise<
    StubResult<readonly { id: string; kind: string; title: string; snippet: string; timestamp: string }[]>
  >;
  listPinnedMessages(input: { chatId: string }): Promise<StubResult<readonly PinnedMessageItem[]>>;
  togglePinMessage(input: { chatId: string; messageId: string; pinned: boolean }): Promise<StubResult<{ pinned: boolean }>>;
  selectModelPreference(input: {
    modelId: string;
    reasoningEffort?: "low" | "medium" | "high";
  }): Promise<StubResult<{ modelId: string }>>;
  startVoiceInput(): Promise<StubResult<{ sessionId: string }>>;
  stopVoiceInput(input: { sessionId: string }): Promise<StubResult<{ transcript: string }>>;
  saveGeneralPreferences(input: Record<string, boolean | string>): Promise<StubResult<{ saved: true }>>;
  listConnections(): Promise<StubResult<readonly ConnectionSummary[]>>;
  mutateConnection(input: {
    serviceId: string;
    action: "connect" | "disconnect" | "refresh";
  }): Promise<StubResult<ConnectionSummary>>;
  exportDiagnostics(): Promise<StubResult<{ exported: true }>>;
  checkForUpdates(): Promise<StubResult<{ currentVersion: string; latestVersion: string | null }>>;
  listApps(): Promise<StubResult<readonly InstalledAppSummary[]>>;
  mutateApp(input: { appId: string; action: "install" | "enable" | "disable" }): Promise<StubResult<InstalledAppSummary>>;
  listSessions(input: { period?: string }): Promise<StubResult<readonly SessionActivitySummary[]>>;
  completeOnboarding(input: { completed: boolean }): Promise<StubResult<{ completed: true }>>;
  readUsageSources(input: { period: string }): Promise<StubResult<readonly { source: string; tokens: number; cost: number }[]>>;
  readUsageTasksPage(input: {
    period: string;
    cursor?: string | null;
  }): Promise<StubResult<{ items: readonly { taskId: string; title: string; tokens: number }[]; nextCursor: string | null }>>;
}
