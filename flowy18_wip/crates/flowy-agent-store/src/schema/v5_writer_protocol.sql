-- Flowy 1.8 runtime persistence schema v5 (append-only migration):
-- Writer-protocol provenance (`wal_rollback_pins.writer_protocol`, added
-- conditionally by schema/mod.rs) and persistent write-version guards blocking
-- stale pre-v5 connections from mutating CAS/WAL/voucher/rollback_plan tables
-- without complying with `<db>-writer.lock`.

CREATE TRIGGER IF NOT EXISTS v5_cas_object_roots_insert
BEFORE INSERT ON cas_object_roots
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_cas_object_roots_update
BEFORE UPDATE ON cas_object_roots
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_cas_object_roots_delete
BEFORE DELETE ON cas_object_roots
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_mutation_wal_insert
BEFORE INSERT ON mutation_wal
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_mutation_wal_update
BEFORE UPDATE ON mutation_wal
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_mutation_wal_delete
BEFORE DELETE ON mutation_wal
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_wal_rollback_pins_insert
BEFORE INSERT ON wal_rollback_pins
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_wal_rollback_pins_update
BEFORE UPDATE ON wal_rollback_pins
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_wal_rollback_pins_delete
BEFORE DELETE ON wal_rollback_pins
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_rollback_plans_insert
BEFORE INSERT ON rollback_plans
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_rollback_plans_update
BEFORE UPDATE ON rollback_plans
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_rollback_plans_delete
BEFORE DELETE ON rollback_plans
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_cas_objects_insert
BEFORE INSERT ON cas_objects
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_cas_objects_update
BEFORE UPDATE ON cas_objects
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_cas_objects_delete
BEFORE DELETE ON cas_objects
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_quota_ledger_insert
BEFORE INSERT ON quota_ledger
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_quota_ledger_update
BEFORE UPDATE ON quota_ledger
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_quota_ledger_delete
BEFORE DELETE ON quota_ledger
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_work_queue_insert
BEFORE INSERT ON work_queue
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_work_queue_update
BEFORE UPDATE ON work_queue
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_work_queue_delete
BEFORE DELETE ON work_queue
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_task_scopes_insert
BEFORE INSERT ON task_scopes
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_task_scopes_update
BEFORE UPDATE ON task_scopes
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_task_scopes_delete
BEFORE DELETE ON task_scopes
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_verify_reports_insert
BEFORE INSERT ON verify_reports
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_verify_reports_update
BEFORE UPDATE ON verify_reports
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_verify_reports_delete
BEFORE DELETE ON verify_reports
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;

CREATE TRIGGER IF NOT EXISTS v5_approval_tickets_insert
BEFORE INSERT ON approval_tickets
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_approval_tickets_update
BEFORE UPDATE ON approval_tickets
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v5_approval_tickets_delete
BEFORE DELETE ON approval_tickets
WHEN flowy_store_writer_version() < 5
BEGIN
    SELECT RAISE(ABORT, 'v5 store writer required');
END;
