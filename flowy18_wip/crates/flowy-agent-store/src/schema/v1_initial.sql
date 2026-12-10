-- Flowy 1.8 runtime persistence schema v1 (append-only migrations).

CREATE TABLE IF NOT EXISTS schema_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    current_version INTEGER NOT NULL CHECK (current_version >= 1),
    min_reader_version INTEGER NOT NULL CHECK (min_reader_version >= 1),
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY CHECK (version >= 1),
    name TEXT NOT NULL,
    applied_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS work_queue (
    task_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    task_scope_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'completed', 'failed', 'cancelled')),
    priority INTEGER NOT NULL DEFAULT 0,
    assigned_slot INTEGER CHECK (assigned_slot IS NULL OR (assigned_slot >= 0 AND assigned_slot < 4)),
    payload_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK (status <> 'queued' OR assigned_slot IS NULL),
    CHECK (status <> 'running' OR assigned_slot IS NOT NULL)
);

CREATE INDEX IF NOT EXISTS idx_work_queue_status_priority
    ON work_queue (status, priority DESC, created_at_ms ASC);

CREATE UNIQUE INDEX IF NOT EXISTS idx_work_queue_running_slot
    ON work_queue (assigned_slot)
    WHERE status = 'running' AND assigned_slot IS NOT NULL;

CREATE TABLE IF NOT EXISTS task_scopes (
    scope_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    resource_kind TEXT NOT NULL CHECK (resource_kind IN ('fs', 'browser')),
    root_locator TEXT NOT NULL,
    members_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_task_scopes_task_id
    ON task_scopes (task_id);

CREATE TABLE IF NOT EXISTS approval_tickets (
    ticket_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    action_kind TEXT NOT NULL,
    reversibility TEXT NOT NULL CHECK (reversibility IN (
        'read_only',
        'managed_write',
        'reversible_local_write',
        'irreversible_local',
        'external_side_effect'
    )),
    boot_id TEXT NOT NULL,
    issued_mono_ms INTEGER NOT NULL CHECK (issued_mono_ms >= 0),
    expires_mono_ms INTEGER NOT NULL CHECK (expires_mono_ms >= issued_mono_ms),
    status TEXT NOT NULL CHECK (status IN ('pending', 'consumed', 'expired', 'invalidated_restart')),
    consumed_at_mono_ms INTEGER
);

CREATE INDEX IF NOT EXISTS idx_approval_tickets_status_boot
    ON approval_tickets (status, boot_id);

CREATE TABLE IF NOT EXISTS cas_objects (
    sha256 TEXT PRIMARY KEY CHECK (length(sha256) = 64),
    byte_len INTEGER NOT NULL CHECK (byte_len >= 0),
    ref_count INTEGER NOT NULL CHECK (ref_count >= 0),
    pinned_for_rollback INTEGER NOT NULL DEFAULT 0 CHECK (pinned_for_rollback IN (0, 1)),
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS mutation_wal (
    task_id TEXT NOT NULL,
    wal_seq INTEGER NOT NULL CHECK (wal_seq >= 1 AND wal_seq <= 256),
    target_path TEXT NOT NULL,
    before_sha256 TEXT CHECK (before_sha256 IS NULL OR length(before_sha256) = 64),
    after_sha256 TEXT CHECK (after_sha256 IS NULL OR length(after_sha256) = 64),
    intent_state TEXT NOT NULL CHECK (intent_state IN ('prepared', 'committed', 'rolled_back', 'failed')),
    volume_id INTEGER,
    file_id_hex TEXT,
    recorded_at_ms INTEGER NOT NULL,
    CHECK ((volume_id IS NULL) = (file_id_hex IS NULL)),
    PRIMARY KEY (task_id, wal_seq)
);

CREATE TABLE IF NOT EXISTS rollback_plans (
    plan_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    target_wal_seq INTEGER NOT NULL CHECK (target_wal_seq >= 0),
    current_wal_seq INTEGER NOT NULL CHECK (current_wal_seq >= 0),
    state TEXT NOT NULL CHECK (state IN ('planned', 'in_progress', 'completed', 'failed')),
    last_error TEXT,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS verify_reports (
    run_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    artifact_sha256 TEXT NOT NULL CHECK (length(artifact_sha256) = 64),
    wal_seq INTEGER NOT NULL CHECK (wal_seq >= 0),
    outcomes_json TEXT NOT NULL,
    stale_reason_json TEXT,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_verify_reports_task_seq
    ON verify_reports (task_id, wal_seq DESC);

CREATE TABLE IF NOT EXISTS quota_ledger (
    ledger_id INTEGER PRIMARY KEY CHECK (ledger_id = 1),
    total_limit_bytes INTEGER NOT NULL CHECK (total_limit_bytes >= 0),
    rollback_reserve_bytes INTEGER NOT NULL CHECK (
        rollback_reserve_bytes >= 0 AND rollback_reserve_bytes <= total_limit_bytes
    ),
    used_regular_bytes INTEGER NOT NULL DEFAULT 0 CHECK (
        used_regular_bytes >= 0
        AND used_regular_bytes <= total_limit_bytes - rollback_reserve_bytes
    ),
    used_rollback_bytes INTEGER NOT NULL DEFAULT 0 CHECK (
        used_rollback_bytes >= 0 AND used_rollback_bytes <= rollback_reserve_bytes
    ),
    updated_at_ms INTEGER NOT NULL
);
