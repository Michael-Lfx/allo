CREATE TABLE receipt_snapshots (
    seq INTEGER PRIMARY KEY,
    receipt_id TEXT NOT NULL UNIQUE,
    assignment_id TEXT UNIQUE,
    root_session_id TEXT,
    dispatch_identity TEXT,
    dispatch_request_id TEXT,
    work INTEGER NOT NULL CHECK (work IN (0,1)),
    status TEXT NOT NULL,
    attempt_id TEXT,
    lease_until_ms INTEGER,
    available_at_ms INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    body TEXT NOT NULL CHECK(json_valid(body))
) STRICT;
CREATE INDEX receipt_dispatch ON receipt_snapshots(root_session_id,dispatch_identity,seq);
CREATE INDEX receipt_request ON receipt_snapshots(root_session_id,dispatch_request_id,seq);
CREATE INDEX receipt_active ON receipt_snapshots(seq) WHERE status NOT IN ('completed','cancelled');

CREATE INDEX work_by_session ON unified_intake(session_id,updated_at_ms DESC) WHERE kind='work';
-- Earlier versions retain their original protocol errors. Version 8 can no longer
-- run its independent work queue or update state without the receipt snapshot.
CREATE TRIGGER v9_receipt_snapshots_insert BEFORE INSERT ON receipt_snapshots
WHEN flowy_store_writer_version() < 9
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_receipt_snapshots_update BEFORE UPDATE ON receipt_snapshots
WHEN flowy_store_writer_version() < 9
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_receipt_snapshots_delete BEFORE DELETE ON receipt_snapshots
WHEN flowy_store_writer_version() < 9
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_downstream_followups_insert BEFORE INSERT ON downstream_followups
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_downstream_followups_update BEFORE UPDATE ON downstream_followups
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_downstream_followups_delete BEFORE DELETE ON downstream_followups
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_external_op_intents_insert BEFORE INSERT ON external_op_intents
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_external_op_intents_update BEFORE UPDATE ON external_op_intents
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_external_op_intents_delete BEFORE DELETE ON external_op_intents
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_host_execution_leases_insert BEFORE INSERT ON host_execution_leases
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_host_execution_leases_update BEFORE UPDATE ON host_execution_leases
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_host_execution_leases_delete BEFORE DELETE ON host_execution_leases
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_intake_payloads_insert BEFORE INSERT ON intake_payloads
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_intake_payloads_update BEFORE UPDATE ON intake_payloads
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_intake_payloads_delete BEFORE DELETE ON intake_payloads
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_router_tasks_insert BEFORE INSERT ON router_tasks
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_router_tasks_update BEFORE UPDATE ON router_tasks
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_router_tasks_delete BEFORE DELETE ON router_tasks
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_runtime_revisions_insert BEFORE INSERT ON runtime_revisions
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_runtime_revisions_update BEFORE UPDATE ON runtime_revisions
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_runtime_revisions_delete BEFORE DELETE ON runtime_revisions
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_session_control_state_insert BEFORE INSERT ON session_control_state
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_session_control_state_update BEFORE UPDATE ON session_control_state
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_session_control_state_delete BEFORE DELETE ON session_control_state
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_task_assignments_insert BEFORE INSERT ON task_assignments
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_task_assignments_update BEFORE UPDATE ON task_assignments
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_task_assignments_delete BEFORE DELETE ON task_assignments
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_task_scopes_insert BEFORE INSERT ON task_scopes
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_task_scopes_update BEFORE UPDATE ON task_scopes
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_task_scopes_delete BEFORE DELETE ON task_scopes
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_unified_intake_insert BEFORE INSERT ON unified_intake
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_unified_intake_update BEFORE UPDATE ON unified_intake
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_unified_intake_delete BEFORE DELETE ON unified_intake
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_work_queue_insert BEFORE INSERT ON work_queue
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_work_queue_update BEFORE UPDATE ON work_queue
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
CREATE TRIGGER v9_work_queue_delete BEFORE DELETE ON work_queue
WHEN flowy_store_writer_version() = 8
BEGIN SELECT RAISE(ABORT, 'v9 store writer required'); END;
