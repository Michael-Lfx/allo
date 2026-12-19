-- Router plans have their own identities and never enqueue work.
CREATE TABLE router_tasks (
    task_id TEXT PRIMARY KEY NOT NULL,
    root_session_id TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    plan_key TEXT NOT NULL,
    item_key TEXT NOT NULL,
    source_key TEXT NOT NULL,
    create_digest TEXT NOT NULL,
    title TEXT NOT NULL,
    acceptance TEXT NOT NULL,
    depends_on TEXT NOT NULL,
    execution_policy TEXT NOT NULL DEFAULT 'plan_only' CHECK (execution_policy = 'plan_only'),
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'deleted', 'root_deleted')),
    position INTEGER NOT NULL CHECK (position >= 0),
    row_rev INTEGER NOT NULL CHECK (row_rev >= 1),
    goal_rev INTEGER NOT NULL CHECK (goal_rev >= 1),
    change_rev INTEGER NOT NULL CHECK (change_rev >= 1),
    UNIQUE (root_session_id, scope_key, plan_key, item_key)
);

CREATE INDEX idx_router_tasks_source
    ON router_tasks (root_session_id, scope_key, source_key);
CREATE INDEX idx_router_tasks_page
    ON router_tasks (root_session_id, scope_key, state, position, task_id);
CREATE INDEX idx_router_tasks_changes
    ON router_tasks (root_session_id, scope_key, change_rev);
CREATE INDEX idx_router_tasks_retired
    ON router_tasks (root_session_id) WHERE state = 'root_deleted';

-- The reader floor protects reopen. Existing v5 connections retain their
-- WAL protocol but cannot change task rows or revive retired roots.
CREATE TRIGGER v6_router_tasks_insert
BEFORE INSERT ON router_tasks
WHEN flowy_store_writer_version() < 6
BEGIN
    SELECT RAISE(ABORT, 'v6 store writer required');
END;
CREATE TRIGGER v6_router_tasks_update
BEFORE UPDATE ON router_tasks
WHEN flowy_store_writer_version() < 6
BEGIN
    SELECT RAISE(ABORT, 'v6 store writer required');
END;
CREATE TRIGGER v6_router_tasks_delete
BEFORE DELETE ON router_tasks
WHEN flowy_store_writer_version() < 6
BEGIN
    SELECT RAISE(ABORT, 'v6 store writer required');
END;
