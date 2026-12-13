-- Flowy 1.8 runtime persistence schema v4 (append-only migration):
-- Exact per-WAL rollback pin vouchers linking `(task_id, wal_seq)` to
-- `(sha256, cas_root)` so abort, rollback, and boot recovery consume only
-- their own pin idempotently without disturbing sibling tasks, other
-- workspaces, `ticket_gate` rows, or pre-v4 legacy pins.

CREATE TABLE IF NOT EXISTS wal_rollback_pins (
    task_id TEXT NOT NULL,
    wal_seq INTEGER NOT NULL CHECK (wal_seq >= 1 AND wal_seq <= 256),
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
    cas_root TEXT NOT NULL CHECK (length(trim(cas_root)) > 0),
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (task_id, wal_seq),
    FOREIGN KEY (task_id, wal_seq)
        REFERENCES mutation_wal(task_id, wal_seq) ON DELETE CASCADE,
    FOREIGN KEY (sha256, cas_root)
        REFERENCES cas_object_roots(sha256, cas_root)
);

CREATE INDEX IF NOT EXISTS idx_wal_rollback_pins_digest_root
    ON wal_rollback_pins (sha256, cas_root);

-- The reader floor blocks reopen. An already-open pre-v4 connection has
-- no flowy_store_writer_version function, so SQLite rejects its writes too.
CREATE TRIGGER IF NOT EXISTS v4_cas_object_roots_insert
BEFORE INSERT ON cas_object_roots
WHEN flowy_store_writer_version() < 4
BEGIN
    SELECT RAISE(ABORT, 'v4 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v4_cas_object_roots_update
BEFORE UPDATE ON cas_object_roots
WHEN flowy_store_writer_version() < 4
BEGIN
    SELECT RAISE(ABORT, 'v4 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v4_cas_object_roots_delete
BEFORE DELETE ON cas_object_roots
WHEN flowy_store_writer_version() < 4
BEGIN
    SELECT RAISE(ABORT, 'v4 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v4_mutation_wal_insert
BEFORE INSERT ON mutation_wal
WHEN flowy_store_writer_version() < 4
BEGIN
    SELECT RAISE(ABORT, 'v4 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v4_mutation_wal_update
BEFORE UPDATE ON mutation_wal
WHEN flowy_store_writer_version() < 4
BEGIN
    SELECT RAISE(ABORT, 'v4 store writer required');
END;
CREATE TRIGGER IF NOT EXISTS v4_mutation_wal_delete
BEFORE DELETE ON mutation_wal
WHEN flowy_store_writer_version() < 4
BEGIN
    SELECT RAISE(ABORT, 'v4 store writer required');
END;
