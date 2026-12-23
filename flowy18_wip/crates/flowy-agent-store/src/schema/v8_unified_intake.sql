-- Schema v8: Unified runtime intake, execution host lease, revision counter,
-- durable stop/revocation scopes, vertical payload split, external operation
-- reconciliation ledger, and idempotent downstream followups.
-- Append-only migration: never alters v1..v7 schema definitions.

CREATE TABLE IF NOT EXISTS host_execution_leases (
    lease_slot INTEGER PRIMARY KEY CHECK (lease_slot = 1),
    boot_id TEXT NOT NULL,
    pid INTEGER NOT NULL CHECK (pid >= 0),
    state TEXT NOT NULL CHECK (state IN ('active', 'clean_exit')),
    host_epoch INTEGER NOT NULL CHECK (host_epoch >= 1),
    started_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS runtime_revisions (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    visible_revision INTEGER NOT NULL CHECK (visible_revision >= 0),
    updated_at_ms INTEGER NOT NULL
) STRICT;

INSERT OR IGNORE INTO runtime_revisions (singleton_id, visible_revision, updated_at_ms)
VALUES (1, 0, 0);

CREATE TABLE IF NOT EXISTS session_control_state (
    root_session_id TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    stop_epoch INTEGER NOT NULL DEFAULT 0 CHECK (stop_epoch >= 0),
    auth_epoch INTEGER NOT NULL DEFAULT 1 CHECK (auth_epoch >= 1),
    last_stop_at_ms INTEGER,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (root_session_id, scope_key)
) STRICT;

CREATE TABLE IF NOT EXISTS unified_intake (
    receipt_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('user_input', 'work')),
    root_session_id TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    request_key TEXT NOT NULL,
    payload_digest TEXT NOT NULL CHECK (length(payload_digest) = 64),
    board_task_id TEXT REFERENCES router_tasks(task_id),
    assignment_id TEXT REFERENCES task_assignments(assignment_id),
    operation_key TEXT,
    goal_rev INTEGER NOT NULL DEFAULT 1 CHECK (goal_rev >= 1),
    auth_epoch INTEGER NOT NULL DEFAULT 1 CHECK (auth_epoch >= 1),
    stop_epoch INTEGER NOT NULL DEFAULT 0 CHECK (stop_epoch >= 0),
    priority INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL CHECK (status IN (
        'prepared', 'queued', 'claimed', 'running',
        'completed', 'failed', 'cancelled', 'dead', 'needs_verification'
    )),
    assigned_slot INTEGER CHECK (assigned_slot IS NULL OR (assigned_slot >= 0 AND assigned_slot < 4)),
    session_id TEXT,
    attempt_id TEXT,
    submission_id TEXT,
    lease_until_ms INTEGER,
    available_at_ms INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    delivery_path TEXT,
    delivery_sha256 TEXT CHECK (delivery_sha256 IS NULL OR length(delivery_sha256) = 64),
    error_summary TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK (kind <> 'user_input' OR assigned_slot IS NULL),
    CHECK (kind <> 'work' OR status NOT IN ('claimed', 'running') OR assigned_slot IS NOT NULL),
    CHECK (
        status IN ('claimed', 'running')
        OR (assigned_slot IS NULL AND lease_until_ms IS NULL)
    ),
    CHECK (
        status NOT IN ('claimed', 'running')
        OR (attempt_id IS NOT NULL AND lease_until_ms IS NOT NULL)
    ),
    UNIQUE (root_session_id, scope_key, request_key)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_unified_intake_ready
    ON unified_intake (kind, priority DESC, created_at_ms ASC, receipt_id)
    WHERE status = 'queued';

CREATE INDEX IF NOT EXISTS idx_unified_intake_non_terminal
    ON unified_intake (status, created_at_ms ASC, receipt_id ASC)
    WHERE status IN ('prepared', 'queued', 'claimed', 'running', 'needs_verification');

CREATE UNIQUE INDEX IF NOT EXISTS idx_unified_intake_active_slot
    ON unified_intake (assigned_slot)
    WHERE kind = 'work' AND status IN ('claimed', 'running') AND assigned_slot IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_unified_intake_active_assignment
    ON unified_intake (assignment_id)
    WHERE assignment_id IS NOT NULL AND status IN ('prepared', 'queued', 'claimed', 'running');

CREATE INDEX IF NOT EXISTS idx_unified_intake_active_lease
    ON unified_intake (lease_until_ms)
    WHERE status IN ('claimed', 'running');

CREATE INDEX IF NOT EXISTS idx_unified_intake_scope_status
    ON unified_intake (root_session_id, scope_key, status, created_at_ms ASC);

CREATE INDEX IF NOT EXISTS idx_unified_intake_board_task
    ON unified_intake (board_task_id)
    WHERE board_task_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_unified_intake_op_key
    ON unified_intake (operation_key)
    WHERE operation_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS intake_payloads (
    receipt_id TEXT PRIMARY KEY REFERENCES unified_intake(receipt_id) ON DELETE CASCADE,
    body TEXT NOT NULL,
    payload_bytes INTEGER NOT NULL CHECK (payload_bytes >= 0)
) STRICT;

CREATE TABLE IF NOT EXISTS external_op_intents (
    op_key TEXT PRIMARY KEY,
    receipt_id TEXT NOT NULL REFERENCES unified_intake(receipt_id) ON DELETE CASCADE,
    assignment_id TEXT REFERENCES task_assignments(assignment_id),
    attempt_id TEXT NOT NULL,
    action_kind TEXT NOT NULL,
    target_summary TEXT NOT NULL,
    args_digest TEXT NOT NULL CHECK (length(args_digest) = 64),
    state TEXT NOT NULL CHECK (state IN (
        'intent', 'succeeded', 'failed', 'unknown', 'confirmed_not_applied'
    )),
    remote_id TEXT,
    reconciliation_evidence TEXT,
    recorded_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_external_op_intents_receipt
    ON external_op_intents (receipt_id, state);

CREATE INDEX IF NOT EXISTS idx_external_op_intents_unresolved
    ON external_op_intents (state, updated_at_ms ASC)
    WHERE state IN ('intent', 'unknown');

CREATE TABLE IF NOT EXISTS downstream_followups (
    followup_key TEXT PRIMARY KEY,
    receipt_id TEXT NOT NULL REFERENCES unified_intake(receipt_id) ON DELETE CASCADE,
    consumed_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_downstream_followups_receipt
    ON downstream_followups (receipt_id);

-- Writer-version fences: block already-open pre-v8 connections after upgrade.
-- Keeps v5/v6/v7 triggers and WAL writer protocol 5 intact.

CREATE TRIGGER IF NOT EXISTS v8_host_execution_leases_insert
BEFORE INSERT ON host_execution_leases
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_host_execution_leases_update
BEFORE UPDATE ON host_execution_leases
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_host_execution_leases_delete
BEFORE DELETE ON host_execution_leases
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_runtime_revisions_insert
BEFORE INSERT ON runtime_revisions
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_runtime_revisions_update
BEFORE UPDATE ON runtime_revisions
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_runtime_revisions_delete
BEFORE DELETE ON runtime_revisions
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_session_control_state_insert
BEFORE INSERT ON session_control_state
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_session_control_state_update
BEFORE UPDATE ON session_control_state
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_session_control_state_delete
BEFORE DELETE ON session_control_state
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_unified_intake_insert
BEFORE INSERT ON unified_intake
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_unified_intake_update
BEFORE UPDATE ON unified_intake
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_unified_intake_delete
BEFORE DELETE ON unified_intake
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_intake_payloads_insert
BEFORE INSERT ON intake_payloads
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_intake_payloads_update
BEFORE UPDATE ON intake_payloads
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_intake_payloads_delete
BEFORE DELETE ON intake_payloads
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_external_op_intents_insert
BEFORE INSERT ON external_op_intents
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_external_op_intents_update
BEFORE UPDATE ON external_op_intents
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_external_op_intents_delete
BEFORE DELETE ON external_op_intents
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_downstream_followups_insert
BEFORE INSERT ON downstream_followups
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_downstream_followups_update
BEFORE UPDATE ON downstream_followups
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_downstream_followups_delete
BEFORE DELETE ON downstream_followups
WHEN flowy_store_writer_version() < 8
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_task_assignments_insert
BEFORE INSERT ON task_assignments
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_task_assignments_update
BEFORE UPDATE ON task_assignments
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_task_assignments_delete
BEFORE DELETE ON task_assignments
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_router_tasks_insert
BEFORE INSERT ON router_tasks
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_router_tasks_update
BEFORE UPDATE ON router_tasks
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_router_tasks_delete
BEFORE DELETE ON router_tasks
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_work_queue_insert
BEFORE INSERT ON work_queue
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_work_queue_update
BEFORE UPDATE ON work_queue
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_work_queue_delete
BEFORE DELETE ON work_queue
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v8_task_scopes_insert
BEFORE INSERT ON task_scopes
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_task_scopes_update
BEFORE UPDATE ON task_scopes
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v8_task_scopes_delete
BEFORE DELETE ON task_scopes
WHEN flowy_store_writer_version() = 7
BEGIN
    SELECT RAISE(ABORT, 'v8 store writer required');
END;
