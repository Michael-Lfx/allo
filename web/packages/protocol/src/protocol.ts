/**
 * Agent Store App Server Protocol types.
 *
 * The chat surface uses only opaque public conversation/message IDs. Internal
 * execution/session/step/attempt IDs never appear in this module.
 */

/**
 * A contract **fingerprint**, not a version number: it must differ from the
 * previous value on any wire change at all, additive included. The shape is
 * `fp-<n>` — a plain counter, so a bump just increments it and no value is ever
 * reused by accident.
 *
 * So it is a **label, not a version**: neither a release number nor a date.
 * Until `fp-1` the values were date stamps (kept below as history), and those
 * dates were **not** the day of the change: consecutive changes advanced the
 * stamp a day each, so they ran ahead of the calendar. The list below is keyed
 * by *value* — read it as "which wire change is this?", never as "when did this
 * ship".
 *
 * `2026-09-16` carried `StoreItem.published_at`; `2026-09-17` added the two MCP
 * declaration write methods (`config/set-mcp`, `config/set-mcp-enabled`);
 * `2026-09-18` adds `config/get-mcp`, the file editor's read of the same file;
 * `2026-09-19` adds the `conversation/list-changed` notification; `2026-09-20`
 * adds the Skill **file tree** read face (`skill/files`, `skill/file`) so a
 * Skill's companion files are readable, not just its bounded manifest summary;
 * `2026-09-21` adds the connector **call proxy** (`connector/call`), so a third
 * party can run an installed MCP tool while the connection and its credentials
 * stay on the host. **`fp-1` changes the shape only** (date stamp → counter): a
 * `2026-…` value invites being read as a release date, and no wire behaviour
 * changed with the rename. **`fp-2` carries the tools' parameters**
 * (`ConnectorTool.input_schema`, plus `tools_truncated` on `ConnectorDetail`
 * and `ConnectorProbeResult`): a caller that must *name* a tool to be granted it
 * should be able to read what that tool takes. It is the counterpart of the
 * host's `[connector_proxy]` grant moving from one tool at a time to the
 * connector (doc `26`). **`fp-3` makes a Skill selectable per turn**:
 * `conversation/send` gains an optional `mentions` list whose only honoured kind
 * is `skill`, so one turn can mount a Skill's instructions without rewriting the
 * conversation's create-time snapshot (doc `27` 阶段 1). **`fp-4` lets a
 * conversation be created as an installed expert**: `conversation/create` gains
 * an optional `agent_id`, whose Definition supplies the chat's preset identity
 * plus its own Skill and Connector fences — frozen at creation, since none of
 * those keys is mutable afterwards (doc `27` 阶段 2a). **`fp-5` opens a Team's
 * Leader the same way**: an optional `team_id` runs the `team/run` orchestration
 * (members, template, fences) but stops before the goal turn, so the client
 * speaks first; `agent_id` and `team_id` are mutually exclusive (阶段 2b).
 * **`fp-6` makes the model and the reasoning level selectable per call**:
 * `conversation/send` and `agent/run` each gain an optional `model` and
 * `reasoning_effort`. The scope is deliberately the **conversation** (send) and
 * the **run** (agent/run), not "just this turn": the Nomi runtime is built from
 * the persisted row, so a send-carried value is a sticky switch that takes
 * effect on that very turn (doc `29` §4). `ConversationView` also gains
 * `reasoning_effort`, because a setting that can be written by three methods but
 * read back by none is not a setting a client can honour (doc `29` §5.5).
 * **`fp-7` adds the `zip` marketplace source kind**: `market/add` accepts
 * `source_kind: "zip"`, one archive whose root *is* the market root. The
 * official bundles move to it because the old `url` form made a first fetch
 * mirror 14,714 files (611 MiB) for `experts` alone (doc `30`).
 * **`fp-8` adds expert definition export**: `agent/export` and `team/export`
 * return an {@link ExpertPack} — the persona, model hints, skill references and
 * (for a team) the roster with every member expanded. Nothing existing changes
 * shape, but the response carries the Agent Markdown body, which the catalog
 * faces deliberately never do; both methods are WebSocket-only, so the
 * documented route split becomes `48 / 73` (doc `32`).
 * **`fp-13` adds the market policy face** (doc `37`): `market/settings` reads the
 * host's effective sweep cadence, auto-upgrade kind whitelist and last-sweep
 * reading, and `market/settings-set` writes the named keys through to the host's
 * `config.toml`. The same change makes the background sweep able to upgrade
 * entries installed from an `auto_update` market (official sources only, and
 * never a `connector` or a component the user switched off by hand). Both
 * methods are mapped, so the documented route split becomes `55 / 80`.
 * **`fp-14` gives the expert pack its plugin-level assets** (doc `38`):
 * `import/assets` lists the `avatars/`, `bin/` and `scripts/` files of an
 * immutable snapshot (sorted, sha256-digested) and `import/asset` serves one of
 * them base64; `ExpertPack` gains an `assets` list and a declared `avatar` path
 * (`pack_format 2`), so an exported team can materialize a directory the
 * package's own scripts recognize as the plugin root. Both methods are
 * WebSocket-only, so the documented route split becomes `55 / 82`.
 * **`fp-15` exposes market categories and tags over the wire** (doc `43`):
 * `store/categories` returns the category dictionaries of all enabled markets
 * plus the market-level tag vocabulary; `StoreItem` gains `category_id` /
 * `category` (the host joins the dictionary); `AgentSummary` gains `tags` /
 * `category_id` — moved up from `AgentDetail`, which loses those two fields. A
 * mapped method, so the documented route split becomes `56 / 83`.
 * **`fp-16` closes the remaining category gaps** (doc `44`): `TeamSummary` gains
 * `tags` / `category_id` and `SkillSummary` gains `tags`, so the installed
 * catalogs show what the store shows. No method changes, so the documented route
 * split stays `56 / 83`; the expert pack's own version moves independently
 * (`pack_format 2 → 3`, same doc).
 * **`fp-17` renames the connector summary's auth field** (doc `47`):
 * `ConnectorSummary.auth_mode` becomes `auth_transport`. The field is derived
 * from the transport and says nothing about what the connector needs — the
 * declaration answers that through `credential.mode` (`34` §6.1), and a client
 * must never pick an auth affordance from a shape. No method changes, so the
 * documented route split stays `56 / 83`.
 * **`fp-23` closes the connector category face** (doc `50` / doc `44`):
 * `ConnectorSummary` gains `category_id` (and fills the `tags` it already had
 * from the installed component, not only from the market index row), so the
 * installed connector list shows the same organization structure as agents and
 * teams; `ExpertConnectorRef` gains `tags` / `category_id`, which travels as
 * `pack_format 5`. Raw references only — resolution stays on
 * `store/categories`, exactly like `AgentSummary` / `TeamSummary`. No method
 * changes, so the documented route split stays `57 / 84`.
 */
export const APP_SERVER_PROTOCOL_VERSION = "fp-23";

export interface JsonRpcRequest {
  jsonrpc: "2.0";
  id: number | string;
  method: string;
  params?: unknown;
}

export interface JsonRpcNotification {
  jsonrpc: "2.0";
  method: string;
  params?: unknown;
}

export interface JsonRpcResponse {
  jsonrpc: "2.0";
  id: number | string | null;
  result?: unknown;
  error?: WireError;
}

export interface JsonRpcEventNotification {
  jsonrpc: "2.0";
  method: "event";
  params: RunEvent;
}

export interface ResyncRequiredNotification {
  jsonrpc: "2.0";
  method: "run/resync-required";
  params: { run_ids: string[]; reason: string };
}

export interface ConversationEventNotification {
  jsonrpc: "2.0";
  method: "conversation/event";
  params: ConversationEvent;
}

export interface ConversationResyncRequiredNotification {
  jsonrpc: "2.0";
  method: "conversation/resync-required";
  params: { conversation_ids: string[]; reason: string };
}

/**
 * 会话**列表**投影变更（`conversation/list-changed`，2026-09-19 加入）。
 *
 * 与 `conversation/event` 是两件事：那些是某条被订阅会话的转写帧、带 `sequence`；
 * 这一条改的是侧栏那一整份列表（自动标题、重命名、删除），所以：
 *   - 不要求订阅该会话（用户此刻可能正看着另一个会话）；
 *   - **不带 `sequence`**，客户端不得据此推进 `lastSeenSequence`；
 *   - 尽力而为：丢一条只是让界面晚一步刷新，`conversation/list` 始终是权威。
 */
export interface ConversationListChangedNotification {
  jsonrpc: "2.0";
  method: "conversation/list-changed";
  params: { conversation_id: string; action: "created" | "updated" | "deleted" };
}

export type ServerNotification =
  | JsonRpcEventNotification
  | ResyncRequiredNotification
  | ConversationEventNotification
  | ConversationResyncRequiredNotification
  | ConversationListChangedNotification;

export interface WireError {
  code: string;
  message: string;
  retryable: boolean;
  details: Record<string, unknown>;
  request_id?: string | number | null;
}

export interface ClientInfo {
  name: string;
  version: string;
}

export interface ClientCapabilities {
  events?: boolean;
  approvals?: boolean;
  team_runtime?: boolean;
  artifacts?: boolean;
}

export interface InitializeRequest {
  protocol_version: string;
  client: ClientInfo;
  auth?: { mode?: string; credential?: string };
  capabilities?: ClientCapabilities;
}

export interface InitializeResult {
  protocol_version: string;
  server: { name: string; version: string };
  auth_context: { principal_id: string; issuer: string; audience: string; scopes: string[] };
  capabilities: Capabilities;
  connection_id: string;
}

export interface Capabilities {
  agents: boolean;
  teams: boolean;
  team_runtime: boolean;
  skills: boolean;
  /**
   * The Skill **file tree** read face (`skill/files` / `skill/file`).
   *
   * Separate from `skills` on purpose: a host can wire the catalog without the
   * file provider, so `skills: true` alone does not mean `skill/files` will
   * answer. Check this before offering file access.
   */
  skill_files: boolean;
  connectors: boolean;
  /**
   * The connector **call proxy** (`connector/call`, doc 24 §5).
   *
   * Separate from `connectors` on purpose: the catalog can be wired without the
   * proxy, and a host may wire the proxy while its `[connector_proxy]` table is
   * absent or disabled, in which case every call answers `policy_denied`. This
   * flag says the *method* exists, not that any tool is callable; the host
   * operator's own config decides that (doc `26` §4).
   */
  connector_calls: boolean;
  run_notifications: boolean;
  approvals: boolean;
  artifacts: boolean;
  oauth: boolean;
  imports: boolean;
  installs: boolean;
  marketplaces: boolean;
  store: boolean;
  models: boolean;
  /**
   * The expert **definition export** face (`agent/export` / `team/export`,
   * doc 32).
   *
   * Reports the *seam*, not the policy — same split as `connector_calls`. A host
   * wires it and then decides per request whether its `[expert_export]` table
   * allows the id, so this flag says the methods exist, not that any given
   * expert is exportable: a refusal arrives as `policy_denied`. Do not use it to
   * grey out a button and assume that is the whole answer.
   */
  expert_export: boolean;
  /**
   * The plugin-level **snapshot asset** read face (`import/assets` /
   * `import/asset`, doc 38) — and, because they are the same provider, the
   * guarantee that an `ExpertPack.assets` list is meaningful. Separate from
   * `expert_export` on purpose: a host can serve asset bytes without the
   * export seam, and an export host without this provider emits packs with an
   * empty `assets` list.
   */
  snapshot_assets: boolean;
  /**
   * The installed-resource **manifest** face (`store/resources`, doc 53 §3.3).
   * Independent of `installs`: a read-only host can publish where installed
   * bytes already are without running the install pipeline, so a client must
   * not infer this from `installs`.
   */
  resources: boolean;
}

export interface WorkspaceRef { id: string }
export interface WorkspaceRegistration { id: string }

/** Owner-scoped workspace projection returned by `workspace/list` / `workspace/create`. */
export interface WorkspaceView {
  workspace_id: string;
  /** Display label derived server-side from the directory basename (not a path). */
  name: string;
  /** Absolute canonical path. Only present on the same owner's authenticated connection. */
  canonical_path: string;
  created_at: number;
  updated_at: number;
}

export interface WorkspaceCreateInput {
  /** Absolute local directory path chosen by the owner; validated server-side. */
  path: string;
}

/** Result of revoking (soft-deleting) an owner's active workspace. */
export interface WorkspaceRevokeResult {
  workspace_id: string;
  /** false when the workspace is foreign, missing, or already revoked. */
  revoked: boolean;
}

/** `GET /api/fs/browse` — one directory listing entry (directories only by default). */
export interface BrowseEntry {
  name: string;
  path: string;
  isDirectory: boolean;
  isFile: boolean;
  size?: number | null;
  modified?: number | null;
}

/** `GET /api/fs/browse` response. */
export interface BrowseDirectoryResult {
  currentPath: string;
  parentPath?: string | null;
  items: BrowseEntry[];
  canGoUp: boolean;
  truncated: boolean;
  isRoot?: boolean | null;
}

/** `POST /api/fs/list` — one flat file entry under a workspace root (host file service). */
export interface WorkspaceFlatFile {
  name: string;
  full_path: string;
  relative_path: string;
}

/** `POST /api/fs/metadata` response (host file service). */
export interface FileMetadata {
  name: string;
  path: string;
  size: number;
  /** Server-reported MIME type. */
  type: string;
  last_modified: number;
  is_directory?: boolean | null;
}

export type RunStatus =
  | "planning" | "running" | "completed" | "completed_with_failures"
  | "failed" | "cancelled" | "paused" | "waiting_input"
  | "awaiting_approval" | "recovery_required";

export type MentionKind = "agent" | "skill" | "connector";

export interface MentionRef {
  kind: MentionKind;
  id: string;
}

export interface AgentRunInput {
  agentId: string;
  agentVersion?: string;
  goal?: string;
  input?: { text?: string } | Record<string, unknown>;
  workspaceId?: string;
  steps?: unknown[];
  commandId?: string;
  idempotencyKey?: string;
  /** Structured `@` mentions resolved by the composer (docs/agent-store/05 §4.7). */
  mentions?: MentionRef[];
  /**
   * Run-scoped model (doc `29` §6.1). Wins over the preset's own model **and**
   * over the host default: explicit > preset > `~/.agent-store/config.toml`.
   */
  model?: ProviderWithModel;
  /** Run-scoped OpenAI-style reasoning effort (doc `29` §6.1); applies to every attempt of the run. */
  reasoningEffort?: ReasoningEffort | string;
}

export interface AgentRunRequestWire {
  agent_id: string;
  agent_version?: string;
  goal?: string;
  input?: unknown;
  work_dir?: string;
  workspace?: WorkspaceRef;
  steps?: unknown[];
  command_id?: string;
  idempotency_key?: string;
  mentions?: MentionRef[];
  model?: ProviderWithModel;
  reasoning_effort?: string;
}

export interface RunReceipt {
  run_id: string;
  status: RunStatus;
  version: number;
  preset_revision: number;
  content_digest: string;
}

/**
 * `team/run` — Leader Conversation + planned delegation (docs/agent-store/05
 * §5.2, `16` §7 决策 3).
 *
 * There is deliberately **no** `planning` field: member pool, concurrency
 * ceiling, routing constraints and authority come from the bound Team template
 * and server policy. The wire DTO is `deny_unknown_fields`, so sending one is
 * `invalid_request` rather than a silently ignored parameter.
 */
export interface TeamRunInput {
  teamId: string;
  teamVersion?: string;
  goal?: string;
  input?: { text?: string } | Record<string, unknown>;
  workspaceId?: string;
  commandId?: string;
  idempotencyKey?: string;
}

export interface TeamRunRequestWire {
  team_id: string;
  team_version?: string;
  goal?: string;
  input?: unknown;
  workspace?: WorkspaceRef;
  command_id?: string;
  idempotency_key?: string;
}

/**
 * Deliberately **not** `RunReceipt`: a Team Run has no lead preset to report a
 * revision/digest for — its authority is the Team's mutable execution template.
 * Only what the server can honestly answer is on the wire.
 */
export interface TeamRunReceipt {
  run_id: string;
  status: RunStatus;
}

export interface RunView {
  run_id: string;
  status: RunStatus;
  version: number;
  summary?: string | null;
  output_files: string[];
  preset_revision?: number | null;
  content_digest?: string | null;
}
export type RunResult = RunView;
export interface CancelRunInput { runId: string; expectedVersion: number; commandId?: string; idempotencyKey?: string }
export interface SteerRunInput { runId: string; text: string; expectedVersion: number; commandId?: string; idempotencyKey?: string }
export type AnswerDecisionInput = {
  runId: string;
  stepId: string;
  attemptId: string;
  answer: string;
  /**
   * The engine's three-way CAS tokens. They are mandatory: an answer that does
   * not name the exact execution/step/attempt version it was written against is
   * refused with a `Conflict` instead of being applied. `run/events` projects
   * the current three onto every pending `approval.requested`, so a client
   * echoes those rather than inventing versions.
   */
  expectedExecutionVersion: number;
  expectedStepVersion: number;
  expectedAttemptVersion: number;
};
/**
 * One projected run event.
 *
 * `step_id` / `attempt_id` are present when the engine scoped the event to an
 * attempt (notably `approval.requested`). A pending decision additionally
 * carries the three CAS versions an accepted answer must echo; they are read
 * from the authoritative rows when the event is projected, so an answer built
 * from them races safely (a concurrent change turns it into a `Conflict`).
 *
 * There is deliberately no `always_allow` counterpart on the wire: answering a
 * decision never widens a tool policy.
 */
export interface RunEvent {
  run_id: string;
  sequence: number;
  event_type: string;
  payload: Record<string, unknown>;
  step_id?: string | null;
  attempt_id?: string | null;
  expected_execution_version?: number | null;
  expected_step_version?: number | null;
  expected_attempt_version?: number | null;
}
export interface RunEventsQuery { runId: string; afterSequence?: number; limit?: number }
export interface RunSubscriptionParams { run_id: string }

/**
 * W4 / W6 (doc 16 R10/R11, resolves D-W6-1): the authoritative plan snapshot.
 *
 * `run/events` is an append-only log of markers — step titles, failure reasons
 * and timings never appear there. This projection reads the engine's own rows,
 * so each step exists once with its current facts. Internal participant ids are
 * deliberately not on the wire: member attribution is `role` + `model`.
 */
export interface RunPlan {
  run_id: string;
  status: RunStatus;
  version: number;
  steps: RunPlanStep[];
  dependencies: RunPlanDependency[];
}
export interface RunPlanStep {
  step_id: string;
  title: string;
  kind: string;
  status: string;
  role?: string | null;
  model?: string | null;
  introduced_in_revision: number;
  superseded_in_revision?: number | null;
  created_at: number;
  updated_at: number;
  attempts: RunPlanAttempt[];
}
export interface RunPlanAttempt {
  attempt_id: string;
  attempt_no: number;
  status: string;
  trigger_reason: string;
  role?: string | null;
  model?: string | null;
  question?: string | null;
  error?: string | null;
  output_summary?: string | null;
  output_files: string[];
  tokens?: number | null;
  started_at?: number | null;
  finished_at?: number | null;
}
export interface RunPlanDependency { blocker_step_id: string; blocked_step_id: string }

export interface ProviderWithModel { provider_id: string; model: string; use_model?: string }
export interface ConversationCreateInput { name?: string; model?: ProviderWithModel; workspaceId?: string; reasoningEffort?: string; agentId?: string; teamId?: string }
export interface ConversationUpdateInput { name?: string; model?: ProviderWithModel; reasoningEffort?: string }
export type ReasoningEffort = "low" | "medium" | "high" | "xhigh" | "max";
export interface ConversationModelOption {
  name: string;
  display_name?: string | null;
  context_limit?: number | null;
  /**
   * models.dev catalog facts (W9 / R14). All of them are **absent** when the
   * registry has no entry for this provider+model (an unmapped platform, e.g.
   * the bundled `mimo`, never gets zeros standing in for "unknown").
   */
  cost_input?: number | null;
  cost_output?: number | null;
  catalog_context_window?: number | null;
  supports_vision?: boolean | null;
}
export interface ProviderModelOption { name: string; models: ConversationModelOption[] }
export interface ConversationModelSelection { provider: string; model: string }
export interface ConversationModelOptions {
  default?: ConversationModelSelection | null;
  providers: ProviderModelOption[];
  reasoning_efforts: ReasoningEffort[];
}
export interface ConversationView {
  conversation_id: string;
  name: string;
  model: ProviderWithModel;
  /**
   * The conversation's current reasoning effort (doc `29` §5.5). Absent = not
   * specified. `create` / `update` / `send` can all write it, so the view has to
   * say what it is — otherwise the setting is write-only.
   */
  reasoning_effort?: string | null;
  status: string;
  created_at: number;
  modified_at: number;
  is_processing: boolean;
  /** Opaque owner-scoped workspace id; absent for legacy chats (UI groups them under "未归类"). */
  workspace_id?: string | null;
  /** Last server-measured context occupancy; null/absent = unknown. */
  context_usage?: ContextUsage | null;
}

/** Measured context occupancy for one chat. `percent` is null when the engine reported no window. */
export interface ContextUsage {
  used_tokens: number;
  window_tokens: number;
  percent?: number | null;
  /**
   * W9 / R14 ③: the runtime's own per-turn report for the **most recent**
   * completed turn, persisted server-side next to the gauge so a reloaded
   * WebUI can still show last turn's tokens (and catalog-priced cost). Both are
   * absent when the runtime reported nothing — never a `0` standing in for
   * "unknown". They are not occupancy: `used_tokens` is the last request's
   * prompt size and must never be substituted for these.
   */
  last_turn_input_tokens?: number | null;
  last_turn_output_tokens?: number | null;
  updated_at: number;
  source: "measured" | string;
}

/**
 * Per-turn token accounting for ONE completed turn (W9 / R14, additive).
 *
 * The runtime's own report (`TurnCompleted`), projected onto the conversation
 * event stream — field names mirror the Run-side `TurnUsage` so one vocabulary
 * covers both surfaces. It is **not** context occupancy: `ContextUsage` is a
 * gauge (the last request's prompt size) and cannot express what one turn
 * cost. Absent whenever the runtime reported nothing (never a zero).
 */
export interface TurnUsage {
  input_tokens: number;
  output_tokens: number;
  total_tokens: number;
}

export interface ConversationDeleteResult {
  conversation_id: string;
  deleted: boolean;
}
export type ConversationMessageRole = "user" | "assistant" | "activity";
export interface ConversationMessage {
  message_id: string;
  conversation_id: string;
  role: ConversationMessageRole;
  content: unknown;
  message_type: string;
  status?: string | null;
  created_at: number;
}
export interface ConversationSendReceipt {
  conversation_id: string;
  message_id: string;
  turn_id?: string | null;
  accepted: boolean;
  replayed: boolean;
  completed: boolean;
  result_ok?: boolean | null;
  result_text?: string | null;
  result_error?: string | null;
  result_error_code?: string | null;
  result_error_retryable?: boolean | null;
}
/**
 * The closed set of conversation event kinds the server emits (`05` §4).
 *
 * Deliberately **not** widened with `| string` (doc `16` R1): the escape made
 * the union collapse to `string`, so exhaustive switches and type guards were
 * impossible. A newer server kind reaches a client as a runtime value the
 * switch does not match — which is handled by falling through — and widening
 * this union is the deliberate, reviewable act that changes the contract.
 */
export type ConversationEventType =
  | "message.created"
  | "message.delta"
  | "message.thinking"
  | "message.tips"
  | "message.tool"
  | "message.error"
  | "message.activity"
  | "turn.status"
  | "context.usage";

export interface ConversationEvent {
  conversation_id: string;
  sequence: number;
  event_type: ConversationEventType;
  payload: Record<string, unknown>;
}
export interface ConversationMessagesQuery { conversationId: string; page?: number; pageSize?: number; cursor?: string }
export interface ConversationMessagesPage {
  items: ConversationMessage[];
  /** Exact server-computed flag: `true` when an older page still exists. */
  has_more: boolean;
}
export interface ConversationSubscription { conversation_id: string }

// ---------------------------------------------------------------------------
// Agent Store Skill / Connector catalog (docs/agent-store/01-domain-model.md)
// ---------------------------------------------------------------------------

export type CompatibilityStatus =
  | "compatible"
  | "compatible-with-adapter"
  | "manual-review"
  | "unsupported"
  | "pending-legal-review";

export interface SkillSummary {
  id: string;
  name: string;
  description?: string | null;
  version: string;
  source: string;
  /**
   * Finer on-disk owner than `source` (`16` R17 / W12): `user` | `shared` |
   * `companion` | `draft` | `marketplace` | `builtin` | `unmanaged`.
   *
   * `source` alone cannot separate a user skill from an installed marketplace
   * product — both are `custom`.
   *
   * Optional so a client compiled against this package keeps working against a
   * host that predates the field; treat a missing value as "unknown owner".
   */
  origin?: SkillOrigin;
  /**
   * Whether the store's write face accepts `skill/update` / `skill/delete` for
   * this skill — `origin === "user"` and the directory is the canonical one.
   * Absent means unknown, so a UI must not offer a write action on `!== true`.
   */
  writable?: boolean;
  compatibility_status: CompatibilityStatus;
  enabled: boolean;
  required_connectors: string[];
  /**
   * Marketplace icon URL for a product installed from a marketplace
   * (`/api/app-server/store/{mkt}/entries/{entry}/assets/…`). Absent for
   * builtin / user skills and for markets that ship no icon for the entry.
   */
  avatar_url?: string | null;
  /**
   * Localized display tags (doc `44`). A skill ships no `plugin.json`, so its
   * only tag source is the market index row; builtin / user skills have none.
   * Skills have no category concept at all (the skill market declares flat
   * tags), so there is deliberately no `category_id` here.
   */
  tags?: LocalizedText[] | null;
  /**
   * Display name from the index row's `name_zh` / `name_en` (`fp-18`, doc `50`
   * §3.1). Absent for 253 of the market's 268 skills — fall back to `name`,
   * which is the technical skill name.
   */
  display_name?: LocalizedText | null;
  /**
   * Localized long description (`fp-18`, doc `50` §3.1). `SKILL.md` declares
   * one language only, so a marketplace skill's comes from the index row.
   */
  display_description?: LocalizedText | null;
  /**
   * Prompt examples from the index row's `examples_zh` / `examples_en`
   * (`fp-18`, doc `50` §3.1): the skill market's only prompt source.
   */
  quick_prompts?: LocalizedText[];
}

/** Where a skill lives on the host (`SkillSummary.origin`). */
export type SkillOrigin =
  | "user"
  | "shared"
  | "companion"
  | "draft"
  | "marketplace"
  | "builtin"
  | "unmanaged";

/** `skill/get` — the raw SKILL.md body and internal routing rules are never returned. */
export interface SkillDetail extends SkillSummary {
  mode: string;
  invocation_policy: string;
  instructions_summary?: string | null;
}

/**
 * One file inside a Skill directory (`skill/files`, doc 24 §4).
 *
 * A Skill is a *directory*, not a single document: `SKILL.md` plus whatever it
 * ships alongside (`references/`, `scripts/`, `templates/`, `assets/`).
 * `SkillDetail.instructions_summary` is a bounded summary of the manifest, so
 * this is the read face for everything else.
 */
export interface SkillFile {
  /** Path relative to the skill directory, POSIX-separated. */
  path: string;
  size: number;
  /** Single-file sha256, lowercase hex. */
  digest: string;
}

/** `skill/files` response: the readable inventory of one Skill. */
export interface SkillFileList {
  skill_id: string;
  /** Sorted by `path`; directories are not listed. */
  files: SkillFile[];
  /**
   * Tree digest of **this skill directory** (sorted relative paths + per-file
   * sha256).
   *
   * Deliberately **not** the snapshot's `content_digest`, which covers the
   * whole imported source tree — the two coincide only when the snapshot holds
   * exactly this directory. Do not compare it against `import/get`.
   */
  content_digest: string;
  /** The inventory hit its ceiling and is incomplete. Never silently truncated. */
  truncated: boolean;
}

/**
 * `skill/file` over the WebSocket binding: base64, because JSON has no byte
 * string. The HTTP binding returns the raw body with a `content-type` header
 * instead, so prefer `skills.readFile()` (HTTP) for bytes and this shape only
 * when you are already on a socket.
 */
export interface SkillFileContent {
  skill_id: string;
  path: string;
  content_type: string;
  encoding: "base64";
  content: string;
}

// ---------------------------------------------------------------------------
// Host-management faces (docs/agent-store/16 R16 / R17, 05 §4.11)
// ---------------------------------------------------------------------------

/**
 * Request/response shapes for the six **host-management** methods:
 * `config/get` · `config/set` · `skill/create` · `skill/update` ·
 * `skill/delete` · `skill/copy`.
 *
 * They live here because this package is the wire contract's single source of
 * truth: a method that exists on the wire has a shape, and a caller that speaks
 * the protocol must be able to type-check it whether or not the curated
 * `@flowy-agent-store/client` surface offers a typed method for it. Declaring
 * them only in the host app made that claim false.
 *
 * **Not a stability promise.** These are the most volatile methods in the
 * protocol — they track the host's own settings file and its skills directory,
 * and are the ones most likely to change without notice during beta
 * (`16` D10=A: no backward-compatibility promise before release). The client
 * package deliberately ships no typed method for them; call them through
 * `transport.request` if you need them, and expect churn. What is *not* the
 * reason is access control: `transport` is public and the server enforces
 * writability from the on-disk origin, so this is a discoverability boundary,
 * not a security one.
 */

/**
 * `config/get` / `config/set` view of the host's `~/.agent-store/config.toml`.
 *
 * Never carries a credential: the file's `[providers.<name>]` tables hold
 * `api_key` or `base_url`, so a credential cannot reach the front end through
 * this face.
 */
export interface AgentStoreConfigView {
  /** The file exists on this host; a save creates it when it does not. */
  exists: boolean;
  /** Declared `default_model`; explicit `null` = none declared in the file. */
  default_model: string | null;
  /** `[providers.<name>]` tables as declared in the file. */
  providers: AgentStoreConfigProvider[];
  /**
   * `[memory]` table; `null` when the file declares no such table (so the UI
   * can say "not configured" instead of inventing "off"). Additive field.
   */
  memory: AgentStoreConfigMemory | null;
  /**
   * `~/.agent-store/mcp.json` as the host read it (`20` §7.9 / `21` D14);
   * `null` when there is no readable declaration file. Additive field, and the
   * **only** read surface for a declared server: declarations never become
   * `mcp_servers` rows, so they do not appear in `connector/*`.
   */
  mcp: AgentStoreConfigMcp | null;
}

/** One `mcpServers` entry the host accepted. */
export interface AgentStoreConfigMcpServer {
  /** The `mcpServers` key — the `<server>` segment of `mcp__<server>__*`. */
  name: string;
  /** `stdio` | `http` | `sse` (already a label, not a discriminant to branch on). */
  transport: string;
  /** `enabled = false` keeps the entry declared but out of every session. */
  enabled: boolean;
}

/** One `mcpServers` entry the host refused, and why. */
export interface AgentStoreConfigMcpRejection {
  name: string;
  /**
   * The parser's own reason ("a field on the wrong transport", "an out-of-range
   * timeout", …). Server-authored prose, not an i18n key.
   */
  reason: string;
}

/**
 * The `mcp.json` projection. A refusal is reported rather than silently
 * dropped: an ignored `enabledTools` would leave tools the user believes
 * excluded still callable, which is why this half has to be visible.
 */
export interface AgentStoreConfigMcp {
  /**
   * The declaration file is present. The host only sends this view after it has
   * read the file, so this is `true` whenever `mcp` is not `null`; it is kept
   * because the wire carries it, not because a branch should read it.
   */
  exists: boolean;
  /**
   * Whether **this host** feeds the file into agent sessions, as the launcher
   * reported at startup. Omitted when the host did not say — `undefined` is
   * "cannot tell", which is not the same answer as `false` ("this host does not
   * read the file"). `servers` describes the file; this describes the host.
   */
  adopted?: boolean;
  /** Accepted entries, ordered by server key. Never a credential value. */
  servers: AgentStoreConfigMcpServer[];
  /** Refused entries, with the reason the user has to fix. */
  rejected: AgentStoreConfigMcpRejection[];
  /**
   * Why the **whole file** could not be read as declarations (invalid JSON,
   * wrong top level). Omitted when the file parsed — without it a broken file
   * and an empty one look the same.
   */
  error?: string;
}

/**
 * `config/get-mcp`: the declaration file's own text, for the file editor.
 *
 * The only read that returns a declaration's values, and the reason it is a
 * method of its own: `AgentStoreConfigMcp` describes the file's *verdict* and
 * carries no `env` / `headers` value, while an editor cannot edit what it
 * cannot see. `exists: false` (with `source` absent) is the normal answer for a
 * host that never created the file; the text comes back whether or not it
 * parses, because editing a broken file is the point.
 */
export interface McpSourceView {
  exists: boolean;
  source?: string | null;
}

/** `[memory]` in the host settings file, as far as the wire exposes it. */
export interface AgentStoreConfigMemory {
  /** `null` = the table exists without the key (upstream default applies). */
  distill_enabled: boolean | null;
}

/** One provider table from the file (never a registered-provider row). */
export interface AgentStoreConfigProvider {
  /** `[providers.<name>]` key — the left half of a `default_model`. */
  name: string;
  /** `enabled = false` in the file; `true` when the key is absent. */
  enabled: boolean;
  /** Model names declared for this provider in the file. */
  models: string[];
}

/** The only keys `config/set` accepts (the server rejects anything else). */
export interface AgentStoreConfigPatch {
  default_model?: string;
  /** Writes `[memory] distill_enabled` — the switch the host reads at startup. */
  memory?: { distill_enabled: boolean };
}

/** `skill/create` — structured fields; the server assembles the frontmatter. */
export interface SkillCreateInput {
  /** Becomes the skill's public id and its directory name. */
  name: string;
  description: string;
  when_to_use?: string;
  allowed_tools?: string;
  paths?: string;
  body?: string;
}

/**
 * `skill/update` — a field-level patch.
 *
 * An absent field is left alone (`undefined`, not empty string). An **empty
 * string** on one of the optional keys clears that key; `description` may not
 * be emptied (`invalid_request`). There is deliberately no `name`.
 */
export interface SkillUpdateInput {
  skill_id: string;
  description?: string;
  when_to_use?: string;
  allowed_tools?: string;
  paths?: string;
  /** Replaces the body wholesale — the read face never returned it, so an edit
   * can only ever *replace* prose, not append to what it never saw. */
  body?: string;
}

/** `skill/delete` — what the id resolves to after the delete. */
export interface SkillDeleteResult {
  skill_id: string;
  deleted: boolean;
  /** Present when the id now resolves to another origin (e.g. a built-in the
   * user skill was shadowing); absent when nothing is visible there any more. */
  revealed_origin?: SkillOrigin | null;
}

export type ConnectorStatus =
  | "installed"
  | "configured"
  | "authorization_required"
  | "authenticated"
  | "connected"
  | "degraded"
  | "error"
  | "reauthorization_required";

/** `connector/register` — a connector the host never imported (doc `34` §6.5). */
export interface ConnectorRegistration {
  /** Its name on this host. Re-registering the same name updates it. */
  name: string;
  description?: string | null;
  /**
   * The template the host will store and later resolve — the same shape it keeps
   * for a marketplace connector. Whatever `${secret:NAME}` its URL, headers or env
   * name becomes the credential form; `values` carries the connector's own
   * non-secret settings.
   */
  transport: ConnectorTransport;
}

/** The transport template, mirroring the host's own stored shape. */
export type ConnectorTransport =
  | {
      type: "http" | "sse";
      url: string;
      headers?: Record<string, string>;
      values?: Record<string, string>;
    }
  | { type: "stdio"; command: string; args?: string[]; env?: Record<string, string> };

export interface ConnectorSummary {
  id: string;
  name: string;
  description?: string | null;
  kind: string;
  transport_summary: string;
  /** Transport shape only (`none` | `oauth`); the auth affordance comes from `credential.mode`. */
  auth_transport: string;
  enabled: boolean;
  status: ConnectorStatus;
  /**
   * Marketplace icon URL for a connector installed from a marketplace.
   * Absent for builtin hosts and for markets that ship no icon for the entry.
   */
  avatar_url?: string | null;
  /**
   * What the connector needs the user to fill in, when the host can describe it
   * (doc `34` §6.1). Absent for a connector with no declaration and nothing to
   * ask for.
   *
   * **Never carries a secret value**: `fields[].value` exists only for `plain`
   * fields, which are the connector's own settings (`HOST`, `PORT`), and
   * `missing` holds key names.
   */
  credential?: ConnectorCredential | null;
  /**
   * Display name from the market index row's `name_zh` / `name_en` (`fp-18`,
   * doc `50` §3.1).
   *
   * Deliberately separate from `name`: that one is the runtime identity the
   * tool namespace is built from (`connector__<name>__<tool>`), so rendering it
   * would leak `fenbi_mcp` into the UI. Absent for 172 of the 283 market rows.
   */
  display_name?: LocalizedText | null;
  /**
   * Localized long description (`fp-18`, doc `50` §3.1). Comes from the index
   * row's `description_zh` / `description_en` — never from `description`,
   * whose language is unreliable (210 of 283 rows carry English there).
   */
  display_description?: LocalizedText | null;
  /**
   * Localized tags.
   *
   * Two sources, same field: the market index row's `tags_zh` / `tags_en`
   * (`fp-18`, doc `50` §3.1) for a connector a market publishes, and — since
   * `fp-23` — the **installed component's own declaration** for a connector
   * that came from a package, so `connector/list` shows what the pack carries.
   * Absent when neither declares any: "no declaration" is not "no tags".
   */
  tags?: LocalizedText[] | null;
  /**
   * Raw category reference (`fp-23`, doc `44` / doc `50` §3.1), e.g.
   * `04-DataAI`.
   *
   * Raw on purpose, same rule as `AgentSummary` / `TeamSummary`: the entity
   * face never carries a resolved category object. Join it against
   * `store/categories()` on the host that produced it — only that host owns the
   * market's dictionary. Absent for a connector no package or index row puts in
   * a category.
   */
  category_id?: string | null;
  /**
   * Prompt examples from the index row's `examples_zh` / `examples_en`
   * (`fp-18`, doc `50` §3.1).
   */
  quick_prompts?: LocalizedText[];
}

/** Both languages, already resolved by the host (doc `34` §5.2). */
export interface LocalizedString {
  zh: string;
  en: string;
}

/** How a connector authenticates. */
export type CredentialMode = "none" | "oauth" | "token";

/** What the caller has to do about it. */
export type CredentialStatus = "not_required" | "requires_input" | "configured" | "error";

/** One row of the credential form. */
export interface CredentialField {
  key: string;
  /** `secret` (the host's credential store) or `plain` (the connector's own value). */
  kind: "secret" | "plain";
  required: boolean;
  label: LocalizedString;
  placeholder: LocalizedString;
  description: LocalizedString;
  /** Only for `plain`: the value in effect. A secret's value never crosses the wire. */
  value?: string | null;
}

/** The credential form and its state, as this caller sees them (doc `34` §6.1). */
export interface ConnectorCredential {
  connector_id: string;
  mode: CredentialMode;
  status: CredentialStatus;
  /** Key names still missing for this caller — never values. */
  missing: string[];
  fields: CredentialField[];
  /**
   * Form-level text from the marketplace declaration (doc `34` §5.2).
   *
   * A `token-schema.json` declares its title, its description and its "where do I
   * get a key" link **once, for the form** — the market ships no per-field links,
   * and copying the form's onto every field reads as "how do I get a key" under
   * `PORT`.
   */
  title?: LocalizedString | null;
  description?: LocalizedString | null;
  doc_url?: LocalizedString | null;
  doc_label?: LocalizedString | null;
}

export interface ConnectorTool {
  name: string;
  description?: string | null;
  /**
   * The upstream `tools/list` `inputSchema`, **verbatim** (doc `26` §5).
   *
   * Absent when the server published none, or when it was omitted to stay
   * inside the host's tools budget — see `tools_truncated` on the response. It
   * carries no transport, header or env value: only the tool's own parameters.
   */
  input_schema?: unknown;
}

export interface OAuthStatusView {
  /**
   * `authenticated` | `authorization_pending` | `not_authenticated` |
   * `reauthorization_required` (the field stays open: a host may report a state
   * this client predates, and every consumer here treats an unknown one as
   * "keep waiting" rather than as an answer).
   *
   * `authorization_pending` means a browser flow for this connector is running
   * **right now** — the user may still be in the window. It outranks the stored
   * credential, because a caller polling for progress is asking "is it running?"
   * and a credential answers "is the previous one still usable?".
   */
  state: "authenticated" | "authorization_pending" | "not_authenticated" | "reauthorization_required" | string;
  error?: string | null;
}

/** `connector/get` — tools are namespaced public names only. */
export interface ConnectorDetail extends ConnectorSummary {
  tool_filter?: string | null;
  tools: ConnectorTool[];
  /**
   * Some `input_schema` values were omitted to stay inside the host's tools
   * budget. Names and descriptions are always kept, and a schema is only ever
   * carried whole — never truncated. `false` also means "nothing was omitted".
   */
  tools_truncated: boolean;
  auth_status?: OAuthStatusView | null;
  source: string;
  compatibility_status: CompatibilityStatus;
}

export interface ConnectorStatusView {
  connector_id: string;
  status: ConnectorStatus;
  auth_status?: OAuthStatusView | null;
  last_error?: string | null;
}

export interface ConnectorProbeResult {
  connector_id: string;
  success: boolean;
  tools?: ConnectorTool[] | null;
  /** Same rule as `ConnectorDetail.tools_truncated`: an honest omission. */
  tools_truncated: boolean;
  error?: string | null;
  code?: string | null;
}

export interface OAuthStartResult {
  connector_id: string;
  state: "started" | "error" | string;
  error?: string | null;
}

/**
 * `connector/call` (doc 24 §5.2): the result of running one MCP tool on the
 * host's connection.
 *
 * **A tool-level failure is a result, not a rejection.** When the server
 * answers `isError: true` the promise still resolves, with `is_error` set; only
 * transport, protocol and budget failures reject. Branch on `is_error` to tell
 * "the tool said no" from "we never reached the tool".
 */
export interface ConnectorCallResult {
  /** The upstream `isError` flag (`false` when the server omitted it). */
  is_error: boolean;
  /**
   * The upstream `tools/call` result object, **verbatim** — `content`,
   * `structuredContent` and anything a newer server adds all survive.
   *
   * It carries no transport, header or env value: the connection and its
   * credentials stay on the host. That is the whole point of a proxy — there is
   * deliberately no `connector/export`.
   */
  result: unknown;
}

export interface ConnectorQueryParams {
  connector_id: string;
}

export interface SkillQueryParams {
  skill_id: string;
}

// ---------------------------------------------------------------------------
// Agent Store Importer / PluginSnapshot (docs/agent-store/02, roadmap Phase 1)
// ---------------------------------------------------------------------------

export type CompatibilityTriple = {
  /** Wire values: compatible | compatible_with_adapter | manual_review | unsupported | pending_legal_review. */
  semantic_status: string;
  /** not-verified | adapter-verified | runtime-verified | release-eligible. */
  runtime_status: string;
  /** local-only (V1). */
  distribution_status: string;
  reasons: string[];
};

export type ImportSourceKind = "codebuddy-plugin" | "workbuddy-skill-market" | "workbuddy-connector-market" | "workbuddy-cli-connector";

export interface ImportRequest {
  /** Absolute local directory path on the trusted host; validated server-side. */
  source_path: string;
  source_kind: ImportSourceKind;
}

export type ImportStatus = "completed" | "completed-with-warnings" | "blocked" | "failed";

export interface ImportResult {
  snapshot_id: string;
  name: string;
  version: string;
  source_kind: string;
  status: ImportStatus;
  content_digest: string;
  component_status: CompatibilityTriple;
  component_count: number;
  imported_at: number;
  /** true when an identical digest was already imported (idempotent reuse). */
  reused: boolean;
  warnings: string[];
  errors: string[];
}

export interface ImportSummary {
  snapshot_id: string;
  name: string;
  version: string;
  source_kind: string;
  status: ImportStatus;
  component_count: number;
  imported_at: number;
}

export interface ImportComponent {
  id: string;
  kind: string;
  name: string;
  compatibility: CompatibilityTriple;
  warnings: string[];
}

export interface ImportDetail extends ImportSummary {
  content_digest: string;
  component_status: CompatibilityTriple;
  warnings: string[];
  errors: string[];
  components: ImportComponent[];
}

/**
 * `import/assets` response: the plugin-level asset inventory of one immutable
 * snapshot (doc 38).
 *
 * Exactly the address space `import/asset` accepts and an `ExpertPack.assets`
 * names — the three faces share one provider and one whitelist, so a consumer
 * can never see a path it cannot fetch. Persona text, skill bodies and the
 * manifest are deliberately not listed.
 */
export interface ImportAssetList {
  snapshot_id: string;
  /** Sorted by `path`; only `avatars/`, `bin/` and `scripts/` are listed. */
  assets: ExpertAssetRef[];
  /** The inventory hit its ceiling and is incomplete. Never silently truncated. */
  truncated: boolean;
}

/**
 * `import/asset` over the WebSocket binding: base64, because JSON has no byte
 * string. Same envelope as `skill/file`.
 */
export interface ImportAssetContent {
  snapshot_id: string;
  path: string;
  content_type: string;
  encoding: "base64";
  content: string;
}

// ---------------------------------------------------------------------------
// Installer / runtime registration (docs/agent-store/05 §4.5, roadmap Phase 2)
// ---------------------------------------------------------------------------

export interface InstallRequest {
  snapshot_id: string;
}

export type InstallState = "not-installed" | "installed" | "disabled";

export interface InstallComponent {
  id: string;
  kind: string;
  name: string;
  state: InstallState;
  runtime_location?: string | null;
  preset_id?: string | null;
}

export interface InstallResult {
  snapshot_id: string;
  name: string;
  version: string;
  installed_count: number;
  skipped: string[];
  warnings: string[];
  errors: string[];
  /** Per-component outcome. Absent on a host that predates the field — read a
   *  missing value as "no detail available", never as "nothing ran". */
  outcomes?: InstallOutcome[];
  /**
   * Where the installed bytes now are (`store/resources`, doc 53 §3.3), when
   * the host wires the manifest seam. Best effort: an install that succeeded is
   * never failed because this was unavailable — re-read `store/resources`.
   */
  resources?: ResourceManifest | null;
}

export interface InstallStatus {
  snapshot_id: string;
  components: InstallComponent[];
  /** Per-component outcome of the mutation that produced this projection
   *  (`install/uninstall` · `install/disable` · `install/enable`). Empty for a
   *  plain `install/status` read. */
  outcomes?: InstallOutcome[];
  /** Human-readable failures; mirrors the `ok: false` outcomes. */
  errors?: string[];
}

/** What happened to one component during install / uninstall / enable / disable. */
export type InstallOutcomeAction =
  | "created"
  | "reused"
  | "enabled"
  | "disabled"
  /** The flag moved but the runtime did not: the documented `skill` case, since
   *  the skill corpus has no enable state (docs `05` §4.5). */
  | "marked"
  | "removed"
  | "skipped"
  | "failed";

export interface InstallOutcome {
  component_id: string;
  kind: string;
  action: InstallOutcomeAction;
  /** `false` only when the requested state was **not** reached. A component
   *  that was already in the requested state reports `ok: true`. */
  ok: boolean;
  /**
   * Stable, documented token to branch on (`docs/agent-store/05` §4.5 lists the
   * closed set). `message` is for humans and nothing parses it — the field
   * exists so callers never have to match on prose.
   */
  code?: string;
  message?: string;
}

// ---------------------------------------------------------------------------
// Resource manifest (docs/agent-store/53 §3.3)
// ---------------------------------------------------------------------------

/**
 * Resolved local view of one **installed** snapshot.
 *
 * Carries paths, not bytes: `root` is the one absolute path (the immutable
 * snapshot directory on this host); every other path is POSIX-separated and
 * relative to `root`. A consumer joins the two and reads the file in place,
 * which is what lets a caller that runs its own agent avoid downloading a
 * second copy through `skill/files`.
 *
 * Paths never point into the market tree: a market refresh replaces `live/`
 * atomically. `content_digest` is the snapshot tree digest, so a cached
 * manifest can be invalidated without stat-ing every file.
 */
export interface ResourceManifest {
  snapshot_id: string;
  version: string;
  /** Expert-pack format the snapshot was imported as. */
  pack_format: number;
  /** Absolute path of the immutable snapshot root. */
  root: string;
  content_digest: string;
  /** Persona bodies for the expert (agent) or every team member. */
  personas: ResourcePersona[];
  /** Installed skills, by directory (`path` is the directory, not `SKILL.md`). */
  skills: ResourceSkill[];
  /** Plugin-level assets (`avatars/`, `bin/`, `scripts/`). */
  assets: ExpertAssetRef[];
  /**
   * The asset inventory hit the snapshot-asset ceiling and is incomplete.
   * Reported rather than silently truncated (same rule as `import/assets`).
   */
  assets_truncated: boolean;
  /** Installed connectors; `id` is what `connector/call` takes. */
  connectors: ResourceConnector[];
}

/** One persona body inside the snapshot. */
export interface ResourcePersona {
  /** Component id (`wb-<plugin>-<slug>`), stable across snapshot versions. */
  id: string;
  name: string;
  /** Snapshot-relative POSIX path to the Markdown file. */
  path: string;
}

/** One installed skill directory. */
export interface ResourceSkill {
  id: string;
  name: string;
  /** Snapshot-relative POSIX path of the skill **directory**. */
  path: string;
  /** Skill-directory-relative icon path, when the author declared one. */
  icon?: string | null;
}

/** One installed connector registration. */
export interface ResourceConnector {
  /** Connector id — the identifier `connector/*` methods take. */
  id: string;
  name: string;
  /** Host MCP server row id behind this connector, when registered. */
  mcp_server_id?: string | null;
  /** `false` when the component is installed-but-disabled. */
  enabled: boolean;
}

// ---------------------------------------------------------------------------
// Marketplace (docs/agent-store/05 §4.6, roadmap Phase 2)
// ---------------------------------------------------------------------------

/** Wire-marketplace source kinds (Phase A: directory only; `zip` since `fp-7`; `index` since `fp-20`). */
export type MarketplaceSourceKind = "directory" | "github" | "git" | "url" | "zip" | "index";

export interface MarketplaceAddRequest {
  name?: string;
  source_kind: MarketplaceSourceKind;
  /** Local directory path / owner/repo / Git URL / HTTP URL / archive URL. */
  source: string;
}

export interface MarketplaceSummary {
  marketplace_id: string;
  name: string;
  description?: string | null;
  source_kind: string;
  version?: string | null;
  auto_update: boolean;
  enabled: boolean;
  entry_count: number;
  added_at: number;
  /** Last resolved source revision (git commit / freshness marker). */
  resolved_revision?: string | null;
  /** Last successful freshness check (epoch ms); absent before the first one. */
  last_checked_at?: number | null;
}

/**
 * Snapshot produced by importing this entry, plus how much of it is installed.
 * Projected server-side on `market/get` (doc 16 D-W13-1 ①) so a client never
 * has to re-derive "what would a cascade removal take out?" from the store
 * listing.
 */
export interface MarketplaceEntrySnapshot {
  snapshot_id: string;
  name: string;
  version: string;
  status: string;
  component_count: number;
  /** Components installed from this snapshot; `0` = imported but untouched. */
  installed_count: number;
  imported_at: number;
}

export interface MarketplaceEntry {
  name: string;
  source_kind: string;
  source: string;
  version?: string | null;
  description?: string | null;
  keywords: string[];
  category?: string | null;
  /**
   * Localized `<field>_<lang>` variants carried verbatim by the market
   * manifest (`description_zh`, `name_en`, `tags_zh`, `legacy_tags_en`, …).
   * Resolve with `pickEntryText` / `pickEntryTags` (doc 18 §4, D8=A);
   * absent when the manifest declared none.
   */
  localized?: Record<string, string | string[]> | null;
  /**
   * The entry's declared `strict` (doc `02` §8): `true` requires the plugin
   * source to carry its own `.codebuddy-plugin/plugin.json`. Absent = `false`.
   */
  strict?: boolean | null;
  /**
   * Why this entry cannot be imported (doc `02` §11.1), when discovery can
   * already tell. Present = listed for transparency, but not installable.
   */
  blocked_reason?: string | null;
  /** Absent until the entry has been imported from this marketplace. */
  snapshot?: MarketplaceEntrySnapshot | null;
}

export interface MarketplaceDetail extends MarketplaceSummary {
  entries: MarketplaceEntry[];
}

export interface MarketplaceRemoveResult {
  marketplace_id: string;
  /** Snapshot ids installed from this marketplace, uninstalled by the cascade. */
  snapshots: string[];
  uninstalled_components: string[];
  warnings: string[];
}

export interface MarketplaceRefreshResult {
  marketplace_id: string;
  /** true when the remote revision changed and the projection was rebuilt. */
  changed: boolean;
  resolved_revision: string;
  entry_count: number;
  warnings: string[];
}

// ---------------------------------------------------------------------------
// Store — winget-style unified catalog over all enabled marketplaces
// ---------------------------------------------------------------------------

export type StoreItemKind = "agent" | "team" | "skill" | "connector";

/** One store item: a marketplace entry with display fidelity + install state. */
export interface StoreItem {
  /** Stable composite id: `<marketplace_id>/<entry_name>`. */
  id: string;
  marketplace_id: string;
  marketplace_name: string;
  entry_name: string;
  kind: StoreItemKind;
  /** Display name: `displayName` (localized) when present, else entry name. */
  name: string;
  display_name?: LocalizedText | null;
  profession?: LocalizedText | null;
  description?: string | null;
  display_description?: LocalizedText | null;
  /** Empty arrays are omitted on the wire (`skip_serializing_if`).
   * Treat as optional: `item.tags ?? []`. */
  tags?: LocalizedText[] | null;
  quick_prompts?: LocalizedText[] | null;
  /** Opening prompt declared by the market (`fp-20` index rows). */
  default_init_prompt?: LocalizedText | null;
  /** Raw category reference from the source manifest (`plugin.json`). */
  category_id?: string | null;
  /** The host-joined category; absent when the id misses the dictionary (doc `43`). */
  category?: StoreCategory | null;
  /**
   * The market entry's own `publishedAt`, `YYYY-MM-DD` (`18` §3).
   *
   * A calendar date the *market* declared, never a derived one: absent means
   * "this market declares no date", so a client must not substitute the import
   * time or render a placeholder. The host normalizes it on the way in and
   * drops anything that is not a calendar date.
   */
  published_at?: string | null;
  /** Public avatar URL (store asset endpoint); relative to the API host. */
  avatar_url?: string | null;
  /**
   * Absolute icon URL declared by an `index` market (`fp-20`). When present it
   * is also what `avatar_url` carries; this raw field lets a client distinguish
   * a market-hosted URL from the host asset route.
   */
  icon_url?: string | null;
  /** Compressed entry archive size in bytes, when the market declares one (`fp-20`). */
  download_size?: number | null;
  /** Lowercase hex sha256 of the entry archive, when declared (`fp-20`). */
  sha256?: string | null;
  /**
   * `false` when an `index` market explicitly marks the entry unavailable
   * (`fp-20`). Absent on older hosts, and must be treated as `true`.
   */
  available?: boolean;
  /** Why the market marked the entry unavailable (`fp-20`). */
  unavailable_reason?: string | null;
  /**
   * Connector entry names this entry depends on (`fp-21`, doc `52`).
   *
   * Declared by an `index` market on the skills bundled inside a connector
   * package. Such an item stays visible but is never installable on its own
   * (`blocked_reason` names the connector) — install the connector, which
   * ships the skill. Absent = no dependency.
   */
  required_connectors?: string[];
  version: string;
  source_kind: string;
  installed: boolean;
  update_available: boolean;
  snapshot_id?: string | null;
  installed_version?: string | null;
  /**
   * Why this item cannot be installed (doc `02` §11.1), re-derived from the
   * live source tree. Present = the item stays listed so the reason can be
   * read, but install must not be offered.
   */
  blocked_reason?: string | null;
}

export interface StoreList {
  items: StoreItem[];
  /** `true` while the builtin default marketplaces are still registering in the
   *  background (D-SDK-1 ①) — the catalog may be incomplete. */
  markets_pending?: boolean;
}

/** One category of a market's dictionary (experts manifest `categories[]`). */
export interface StoreCategory {
  id: string;
  name: LocalizedText;
  description?: LocalizedText | null;
}

/** `store/categories` response: dictionary union + market-level tag vocabulary. */
export interface StoreCategories {
  fetched_at: number;
  /** Market-level `tags_zh`/`tags_en` vocabulary, position-paired. */
  marketplace_tags?: LocalizedText[];
  items: StoreCategory[];
}

// ---------------------------------------------------------------------------
// Marketplace host policy — `market/settings` · `market/settings-set` (doc 37)
// ---------------------------------------------------------------------------

/**
 * The host's effective market policy (doc `37` §3.2, `fp-13`).
 *
 * Two different questions, deliberately in one view: *when* the sweep runs
 * (`auto_update_interval_hours`) and *what it may touch*
 * (`entry_auto_update_kinds`). Both are read from the host's `config.toml` on
 * every call — nothing here is an in-memory override.
 */
export interface MarketSettings {
  /**
   * Sweep cadence in hours. `null` = the background sweep is off.
   *
   * `0` is the wire spelling for "turn it off" on the way in
   * ({@link MarketSettingsPatch}), and reads back as `null`, because the host's
   * own `cadence()` already treats `0` as off rather than "every tick".
   */
  auto_update_interval_hours: number | null;
  /**
   * Entry kinds the sweep may auto-upgrade.
   *
   * Empty = the sweep only refreshes market indexes (the behaviour before doc
   * `37`). The default is `["agent", "team", "skill"]`: `"connector"` is never
   * implicit, because upgrading a connector reruns `upsert_server`, which marks
   * the server **disabled** whenever its configuration changed — an unattended
   * upgrade would silently disconnect a connector the user is using (`36` §3.4).
   */
  entry_auto_update_kinds: StoreItemKind[];
  /**
   * Whether this host actually runs a sweep at all.
   *
   * A host with no resolved `config.toml` path (the desktop host) reports
   * `false` and never sweeps, so a client must not read "the cadence is set" as
   * "updates will happen".
   */
  sweep_enabled: boolean;
  /** The most recent sweep, or `null` before the first one. In-memory only. */
  last_sweep: MarketSweepReport | null;
}

/**
 * `market/settings-set` patch. An **absent** field means "leave it alone" — the
 * two fields are independent, so a caller can change the cadence without
 * restating the whitelist.
 */
export interface MarketSettingsPatch {
  /** Absent = unchanged; `0` = off; `> 0` = hours between sweeps. */
  auto_update_interval_hours?: number;
  /** Absent = unchanged; `[]` = upgrade nothing (index refresh only). */
  entry_auto_update_kinds?: StoreItemKind[];
}

/** One background sweep's reading (doc `37` §3.2, D8). */
export interface MarketSweepReport {
  /** Epoch ms when the sweep finished. */
  at: number;
  /** Markets whose index refresh succeeded this round. */
  refreshed: number;
  /** Entries actually upgraded. */
  upgraded: number;
  /** Entries that were candidates and failed. Never silently dropped. */
  failed: MarketSweepFailure[];
}

/** One entry the sweep refused to upgrade, with the host's own reason. */
export interface MarketSweepFailure {
  /** `<marketplace_id>/<entry_name>` — the {@link StoreItem.id} spelling. */
  id: string;
  /** Server-authored prose (not an i18n key). */
  error: string;
}

/** One model in the public catalog (`models/list`, REQ-PAR-05b). Provider
 *  credentials, base URLs and health internals never cross this projection. */
export interface ModelSummary {
  provider_id: string;
  provider_name: string;
  model: string;
  /** Provider-supplied display label when configured. */
  display_name?: string | null;
  /** True when an unbound preset resolves to this provider/model. */
  is_default: boolean;
}

/** `models/list` response: the public model directory over enabled providers. */
export interface ModelList {
  items: ModelSummary[];
}

export interface StoreInstallResult {
  marketplace_id: string;
  entry_name: string;
  snapshot_id: string;
  version: string;
  /** true when the components were already registered (no-op install), or — for
   *  an update — when the entry was already at the advertised version. */
  reused: boolean;
  installed_count: number;
  warnings: string[];
  errors: string[];
  /** Per-component outcome, forwarded from the installer's own report so a
   *  store install is as branchable as a direct `install/run`. Absent on a host
   *  that predates the field. */
  outcomes?: InstallOutcome[];
  /** Version the entry was installed at before this call (`store/update-entry`
   *  only; absent means "this was an install"). */
  previous_version?: string | null;
  /** The snapshot that was replaced. Same rule as `previous_version`. */
  previous_snapshot_id?: string | null;
  /** Components of the replaced snapshot whose runtime artifacts were actually
   *  released. `0` on an install, on a no-op update, and when a failed update
   *  left the previous installation in place. */
  released_count?: number;
  /** Where the installed bytes now are (`store/resources`, doc 53 §3.3), when
   *  the host wires the manifest seam. Same best-effort rule as
   *  `InstallResult.resources`. */
  resources?: ResourceManifest | null;
}

// ---------------------------------------------------------------------------
// Agent / Team catalog (docs/agent-store/05 §4.1 / §4.2)
// ---------------------------------------------------------------------------

export interface LocalizedText {
  en?: string | null;
  zh?: string | null;
}

export interface AgentSummary {
  id: string;
  version: string;
  name: string;
  /** Installed preset id; present after `install/*` of the snapshot (Phase 2). */
  preset_id?: string | null;
  description?: string | null;
  skills: string[];
  connectors: string[];
  model_summary?: string | null;
  tool_policy_summary?: string | null;
  source: string;
  compatibility_status: CompatibilityStatus;
  display_name?: LocalizedText | null;
  /**
   * Localized long description (`plugin.json` `displayDescription`).
   *
   * On the summary since `fp-18` (doc `50` §3.1): all four entity kinds carry
   * the same four display fields, and the card is the surface that renders
   * them. `AgentDetail` still has it through this summary, so the JSON is
   * unchanged.
   */
  display_description?: LocalizedText | null;
  profession?: LocalizedText | null;
  /** Public avatar URL (server-asset endpoint); relative to the API host. */
  avatar_url?: string | null;
  /** Localized display tags (`plugin.json`); moved up from AgentDetail (doc `43`). */
  tags?: LocalizedText[];
  /**
   * `quickPrompts`: the "expert can do this for you" entries on the card.
   * Moved up from `AgentDetail` in `fp-18` (doc `50` D2).
   */
  quick_prompts?: LocalizedText[];
  /** Raw category reference; resolve through `store/categories`. */
  category_id?: string | null;
}

/** `agent/get` — structured frontmatter fields only; raw prompts never cross. */
export interface AgentDetail extends AgentSummary {
  effort?: string | null;
  max_turns?: number | null;
  disallowed_tools: string[];
  memory?: string | null;
  background?: string | null;
  isolation?: string | null;
  permission_mode_ignored: boolean;
  default_init_prompt?: LocalizedText | null;
  expert_type?: string | null;
}

export interface TeamSummary {
  id: string;
  version: string;
  name: string;
  description?: string | null;
  lead_agent_id: string;
  member_agent_ids: string[];
  source: string;
  compatibility_status: CompatibilityStatus;
  /** Localized display tags from the package's `plugin.json` (doc `44`). */
  tags?: LocalizedText[] | null;
  /**
   * Display name, both languages merged at import (`fp-18`, doc `50` §3.1).
   * `None` for 29 of the 30 teams the market ships — fall back to `name`.
   */
  display_name?: LocalizedText | null;
  /**
   * Localized long description (`fp-18`, doc `50` §3.1). Half the teams market
   * declares it as `description_zh` / `description_en` in `plugin.json`.
   */
  display_description?: LocalizedText | null;
  /** `quickPrompts` from the package's `plugin.json` (`fp-18`, doc `50` §3.1). */
  quick_prompts?: LocalizedText[];
  /** Raw category reference; resolve through `store/categories` (doc `44`). */
  category_id?: string | null;
}

export interface TeamDetail extends TeamSummary {
  planner_policy: string;
  routing_constraints: string[];
  workflow_limits: Record<string, unknown>;
  team_runtime_capabilities: string[];
  /**
   * MCP server ids this Team's own snapshot installed **and** left enabled on
   * this host — the only Connector surface a Team Run may bind. Member Agents'
   * `mcpServers` are recorded, not mapped to grants (docs/agent-store/02 §5.1).
   */
  connectors: string[];
}

// ---------------------------------------------------------------------------
// Expert definition export (`agent/export` / `team/export`, doc 32)
// ---------------------------------------------------------------------------

/**
 * Format version of {@link ExpertPack}.
 *
 * **Independent of {@link APP_SERVER_PROTOCOL_VERSION}** on purpose: the
 * fingerprint versions *our* wire compatibility, this versions the **artifact
 * contract for third-party runtimes**. Gate on this one; the fingerprint is
 * about whether your client can talk to the host at all.
 *
 * History: `1` was the doc-`32` shape; **`2` added the plugin-level asset list**
 * (`assets` / `avatar`, doc `38`); **`3` adds the display metadata** (`tags` /
 * `category_id`, doc `44`) so the market's organization structure travels with
 * the pack; **`4` adds the per-entity icons** (`skills[].icon` /
 * `connectors[].icon`, doc `51`), so a consumer can render a complete card list
 * without guessing file names or reading the market; **`5` adds the category
 * metadata on `connectors[]`** (`tags` / `category_id`), so a runtime that
 * rebuilds the connector list from a pack keeps the market's organization
 * structure — the same two fields `pack_format 3` gave the pack itself.
 */
export const APP_SERVER_EXPERT_PACK_FORMAT = 5;

export type ExpertPackKind = "agent" | "team";

/**
 * Which plugin-level asset directory a reference came from (doc 38).
 *
 * `script` covers `bin/` **and** `scripts/` — the importer's own script
 * component folds both into one. Honest label, not a permission: the host never
 * executes plugin-level scripts and the snapshot copies them 0644, so the bytes
 * arrive without an executable bit. This is the one field a consumer can use to
 * decline executable content without parsing paths.
 */
export type ExpertAssetKind = "avatar" | "script";

/**
 * One plugin-level asset the pack carries, **by reference** (doc 38).
 *
 * The files beside the skills — `avatars/`, `bin/`, `scripts/` — are part of
 * what a package ships, and the team's own instructions routinely assume the
 * plugin root holds them (`skills/md-to-html/scripts/render.py` resolves
 * `PLUGIN_ROOT/bin/init_task.py` two levels above its skill). The bytes stay on
 * `import/asset`; nothing is inlined, for the same reason skills are not.
 */
export interface ExpertAssetRef {
  /** Snapshot-relative path, POSIX-separated, e.g. `bin/init_task.py`. */
  path: string;
  kind: ExpertAssetKind;
  size: number;
  /** Single-file sha256, lowercase hex — same rule as `skill/files`. */
  digest: string;
}

/** The expert's persona — the only body of text this face carries. */
export interface ExpertPersona {
  /**
   * The Agent Markdown body, verbatim. The catalog face deliberately has no
   * field that could carry it (`AgentDetail`), so this is the only place it
   * appears — see doc 32 §2.
   */
  instructions: string;
  memory?: string | null;
  background?: string | null;
}

export interface ExpertModelRef {
  /** Host-local row id on the host that produced the pack; not portable. */
  provider_id?: string | null;
  model: string;
}

/**
 * Declared and resolved model hints. Neither is binding: `declared` is the
 * source frontmatter string and `resolved` is what the producing host resolved
 * it to. A consumer resolves its own model (doc 32 §5 R6).
 */
export interface ExpertModel {
  declared?: string | null;
  resolved?: ExpertModelRef | null;
  effort?: string | null;
  max_turns?: number | null;
}

/**
 * One Skill the expert declares, **by reference** — fetch the bytes with
 * `skills.files()` / `skills.readFile()`. `name` and `id` are the same string:
 * `skill/list` publishes the Skill name as its id.
 */
export interface ExpertSkillRef {
  name: string;
  id: string;
  /**
   * The skill's icon as a **skill-directory-relative** path (`assets/icon.png`) —
   * the coordinate system `skill/files` publishes and `skill/file` reads
   * (doc `51` §3.3, `pack_format 4`). Absent when the skill ships none.
   *
   * A bare path on purpose: a skill's bytes live on the *skill* file face, which
   * publishes no per-file size/digest of its own, so an `ExpertAssetRef` here
   * would carry metadata this pack cannot verify (doc `51` D3).
   */
  icon?: string | null;
}

/**
 * One Connector a **team's own snapshot** installed and left enabled. Identity
 * and switch only — never transport, env, headers or token (doc 24 §2/§5.3);
 * tool schemas stay on `connector/get`.
 *
 * An **agent** pack's list is always empty, faithfully: this format has no
 * agent-level connector dependency (doc 02 §5.1).
 */
export interface ExpertConnectorRef {
  id: string;
  name: string;
  enabled: boolean;
  /**
   * The connector's icon as a **snapshot-relative** path
   * (`avatars/connectors/github.svg`), and — like {@link ExpertPack.avatar} —
   * only when that exact file appears in the pack's `assets` list, so it can
   * never name bytes you cannot fetch (doc `51` INV-2, `pack_format 4`).
   */
  icon?: string | null;
  /**
   * Localized tags from the connector component's own declaration
   * (`pack_format 5`). Present on the connectors a pack actually lists — a
   * connector's category is its own metadata, unlike the snapshot-scoped
   * `assets`.
   */
  tags?: LocalizedText[] | null;
  /**
   * Raw category reference from the connector component (e.g. `04-DataAI`,
   * `pack_format 5`).
   *
   * Raw for the same reason as {@link ExpertPack.category_id}: joining the
   * dictionary needs `store.categories()` on the *consuming* host.
   */
  category_id?: string | null;
}

/** A declaration, never a permission boundary (doc 32 §5 R9). */
export interface ExpertToolPolicy {
  tools: string[];
  disallowed_tools: string[];
}

export interface ExpertProvenance {
  source: string;
  snapshot_id: string;
  content_digest: string;
  preset_id?: string | null;
  preset_revision?: number | null;
}

/**
 * Which engine the definition was bound to on the producing host.
 *
 * `portable: false` is the normal case, not an error: an installed expert is a
 * Preset pinned to that host's runtime agent, which no other runtime has.
 */
export interface ExpertRuntimeBinding {
  runtime: string;
  portable: boolean;
}

/** Team roster and policy. The roster is a hard boundary; the rest is intent. */
export interface ExpertTeamPack {
  lead_agent_id: string;
  member_agent_ids: string[];
  planner_policy: string;
  routing_constraints: string[];
  workflow_limits: Record<string, unknown>;
  team_runtime_capabilities: string[];
  /** Fully expanded member packs, **leader first**. */
  members: ExpertPack[];
}

/**
 * A portable expert definition (`agent/export` / `team/export`, doc 32).
 *
 * A **definition, not execution semantics**: how a team plans and schedules its
 * steps, how tool and credential policy is applied, and the shape of its events
 * are all enforced by the runtime and are absent here. Doc 32 §5 (R1–R11) lists
 * what a consumer has to implement itself — answer that list rather than only
 * reading this shape.
 *
 * There is deliberately no export timestamp, so two exports of one snapshot are
 * byte-identical: `provenance.content_digest` is usable as a cache key, and two
 * exports can be diffed to answer "what changed upstream".
 */
export interface ExpertPack {
  pack_format: number;
  kind: ExpertPackKind;
  id: string;
  version: string;
  name: string;
  display_name?: LocalizedText | null;
  description?: string | null;
  /**
   * Localized display tags from the package's `plugin.json` (doc `44`, format
   * `3`). Present on **every** pack including member packs — a member's
   * category is its own declaration, unlike the snapshot-scoped `assets`.
   */
  tags?: LocalizedText[] | null;
  /**
   * Raw category reference from the package's `plugin.json` (e.g. `04-DataAI`).
   *
   * The pack deliberately carries no resolved form: joining the dictionary
   * needs the market's `store.categories()`, which the *consuming* host owns.
   */
  category_id?: string | null;
  persona: ExpertPersona;
  model: ExpertModel;
  /**
   * The Definition's Skills, **by reference** — fetch the bytes with
   * `skills.files()` / `skills.readFile()`.
   *
   * Two sources, deliberately not merged on the wire: an **agent** pack's list is
   * that expert's own declaration, while a **team** pack's list is what the team's
   * own package installed, and each member keeps its own declaration in
   * `team.members[].skills`. An empty list means the package ships no skills, not
   * that you should go look at the members. `materializePack` unions both.
   */
  skills: ExpertSkillRef[];
  connectors: ExpertConnectorRef[];
  /**
   * The package's plugin-level assets (`avatars/`, `bin/`, `scripts/`), by
   * reference, sorted by `path` (doc 38).
   *
   * **Snapshot-scoped, so a member pack always carries an empty list**: the
   * whole roster ships inside one plugin. Empty also means "this host wired no
   * asset provider" — `capabilities.snapshot_assets` distinguishes that from
   * "this package ships none". Fetch the bytes with
   * `listImportAssets()` / `readImportAsset()`.
   */
  assets: ExpertAssetRef[];
  /**
   * The package's declared avatar as a **snapshot-relative path** (the
   * `plugin.json` `avatar` value, e.g. `avatars/team.png`). Top-level pack only,
   * and only when that exact file is listed in `assets` — the pack never names
   * a file a consumer cannot fetch. A host-local *URL* stays excluded (doc 32
   * §2); a path resolvable against the pack's own asset list is the portable
   * half of that decision.
   */
  avatar?: string | null;
  tool_policy: ExpertToolPolicy;
  /** Present exactly when `kind === "team"`. */
  team?: ExpertTeamPack | null;
  provenance: ExpertProvenance;
  runtime_binding: ExpertRuntimeBinding;
}
