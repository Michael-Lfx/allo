-- A slot is a responsibility on one immutable goal revision, not a worker slot.
-- Attempts and delivery bodies remain in the Work session, keyed by submission.
CREATE TABLE task_assignments (
    assignment_id TEXT NOT NULL PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES router_tasks(task_id),
    goal_rev INTEGER NOT NULL CHECK (goal_rev > 0),
    slot_key TEXT NOT NULL,
    required INTEGER NOT NULL CHECK (required IN (0, 1)),
    operation_key TEXT NOT NULL UNIQUE,
    grant_id TEXT NOT NULL,
    origin_id TEXT NOT NULL,
    request_digest TEXT NOT NULL CHECK (length(request_digest) = 64),
    replaces_id TEXT UNIQUE REFERENCES task_assignments(assignment_id),
    phase TEXT NOT NULL DEFAULT 'prepared'
        CHECK (phase IN ('prepared','reserved','bound','superseded','cancelled')),
    row_rev INTEGER NOT NULL DEFAULT 1 CHECK (row_rev > 0),
    work_id TEXT,
    contract_rev INTEGER CHECK (contract_rev > 0),
    inputs TEXT,
    receipt_id TEXT UNIQUE,
    requirements TEXT,
    ready INTEGER NOT NULL DEFAULT 0 CHECK (ready IN (0, 1)),
    attempt_id TEXT,
    submission_id TEXT,
    outcome TEXT CHECK (outcome IN ('verified','missing','failed','cancelled','uncertain')),
    CHECK ((receipt_id IS NULL) = (requirements IS NULL)),
    CHECK (ready = 0 OR phase = 'bound'),
    CHECK ((work_id IS NULL) = (contract_rev IS NULL)),
    CHECK ((work_id IS NULL) = (inputs IS NULL)),
    CHECK (phase <> 'prepared' OR work_id IS NULL),
    CHECK (phase <> 'reserved' OR (work_id IS NOT NULL AND receipt_id IS NULL)),
    CHECK (phase <> 'bound' OR receipt_id IS NOT NULL),
    CHECK (receipt_id IS NULL OR work_id IS NOT NULL),
    CHECK ((attempt_id IS NULL) = (submission_id IS NULL)),
    CHECK (attempt_id IS NULL OR receipt_id IS NOT NULL),
    CHECK (outcome IS NULL OR attempt_id IS NOT NULL)
);

CREATE UNIQUE INDEX idx_assignment_current_slot
    ON task_assignments(task_id, goal_rev, slot_key) WHERE phase IN ('prepared','reserved','bound');
CREATE INDEX idx_assignment_task ON task_assignments(task_id, goal_rev, slot_key);
CREATE UNIQUE INDEX idx_assignment_submission
    ON task_assignments(work_id, submission_id) WHERE submission_id IS NOT NULL;

-- Writers that opened the file before migration never re-read schema_meta.
-- Keep the v5/v6 guards and the WAL writer protocol intact.
CREATE TRIGGER v7_task_assignments_insert
BEFORE INSERT ON task_assignments
WHEN flowy_store_writer_version() < 7
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_task_assignments_update
BEFORE UPDATE ON task_assignments
WHEN flowy_store_writer_version() < 7
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_task_assignments_delete
BEFORE DELETE ON task_assignments
WHEN flowy_store_writer_version() < 7
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_router_tasks_insert
BEFORE INSERT ON router_tasks
WHEN flowy_store_writer_version() = 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_router_tasks_update
BEFORE UPDATE ON router_tasks
WHEN flowy_store_writer_version() = 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_router_tasks_delete
BEFORE DELETE ON router_tasks
WHEN flowy_store_writer_version() = 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_work_queue_insert
BEFORE INSERT ON work_queue
WHEN flowy_store_writer_version() BETWEEN 5 AND 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_work_queue_update
BEFORE UPDATE ON work_queue
WHEN flowy_store_writer_version() BETWEEN 5 AND 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_work_queue_delete
BEFORE DELETE ON work_queue
WHEN flowy_store_writer_version() BETWEEN 5 AND 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_task_scopes_insert
BEFORE INSERT ON task_scopes
WHEN flowy_store_writer_version() BETWEEN 5 AND 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_task_scopes_update
BEFORE UPDATE ON task_scopes
WHEN flowy_store_writer_version() BETWEEN 5 AND 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
CREATE TRIGGER v7_task_scopes_delete
BEFORE DELETE ON task_scopes
WHEN flowy_store_writer_version() BETWEEN 5 AND 6
BEGIN
    SELECT RAISE(ABORT, 'v7 store writer required');
END;
