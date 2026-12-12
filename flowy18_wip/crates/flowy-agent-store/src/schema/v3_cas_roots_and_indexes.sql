-- Flowy 1.8 runtime persistence schema v3 (append-only migration):
-- 1. Missing hot-path indexes for work_queue, rollback_plans, and cas_objects.
-- 2. Per-workspace CAS root reference tracking (`cas_object_roots`).

CREATE INDEX IF NOT EXISTS idx_work_queue_session_updated
    ON work_queue (session_id, updated_at_ms DESC);

CREATE INDEX IF NOT EXISTS idx_rollback_plans_task_state
    ON rollback_plans (task_id, state);

CREATE INDEX IF NOT EXISTS idx_cas_objects_ref_created
    ON cas_objects (ref_count, created_at_ms);

CREATE TABLE IF NOT EXISTS cas_object_roots (
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
    cas_root TEXT NOT NULL CHECK (length(trim(cas_root)) > 0),
    ref_count INTEGER NOT NULL CHECK (ref_count >= 0),
    rollback_pin_count INTEGER NOT NULL DEFAULT 0 CHECK (rollback_pin_count >= 0),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK (rollback_pin_count <= ref_count),
    PRIMARY KEY (sha256, cas_root),
    FOREIGN KEY (sha256) REFERENCES cas_objects(sha256) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_cas_object_roots_root_ref
    ON cas_object_roots (cas_root, ref_count, updated_at_ms);
