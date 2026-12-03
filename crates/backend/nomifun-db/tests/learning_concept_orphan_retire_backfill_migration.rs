//! ac2 Q5（ADR-0017 2026-12-03 修正案）：概念命名池孤儿存量背填——将存量库中
//! 已无任何未删课程（含归档课）引用的 `learning_concept_registry` 行一次性置为
//! `deprecated = 1`（保留表行供历史审计，不物理删除）。
//!
//! 覆盖矩阵：
//! - 未删在学课 `learning_lesson_concepts` 引用的概念 → 保留 `deprecated = 0`；
//! - 未删**归档课**（`deleted_at IS NULL AND enabled = 0`）`learning_lesson_concepts`
//!   引用的概念 → 保留 `deprecated = 0`（归档课知识供给持续有效）；
//! - 未删课程 `learning_basis_declarations`（`json_each(concept_ids_json)`）
//!   引用的概念 → 保留 `deprecated = 0`；
//! - 仅被墓碑课（`deleted_at IS NOT NULL`）引用的概念 → 置 `deprecated = 1`；
//! - 全库零引用的幽灵概念（如已删测试课残影）→ 置 `deprecated = 1`；
//! - 已退役（`deprecated = 1`）概念 → `updated_at` 原样不动；
//! - 重放 072 全文 → 幂等零副作用，不物理删除任何概念行。

use sqlx::migrate::Migrator;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::SqlitePool;

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

const COURSE_ACTIVE: &str = "0190f5fe-7c00-7a00-8abc-100000000001";
const COURSE_ARCHIVED: &str = "0190f5fe-7c00-7a00-8abc-100000000002";
const COURSE_TOMB: &str = "0190f5fe-7c00-7a00-8abc-100000000003";
const MOD_ACTIVE: &str = "0190f5fe-7c00-7a00-8abc-100000000004";
const MOD_ARCHIVED: &str = "0190f5fe-7c00-7a00-8abc-100000000005";
const MOD_TOMB: &str = "0190f5fe-7c00-7a00-8abc-100000000006";
const LESSON_ACTIVE: &str = "0190f5fe-7c00-7a00-8abc-100000000007";
const LESSON_ARCHIVED: &str = "0190f5fe-7c00-7a00-8abc-100000000008";
const LESSON_TOMB: &str = "0190f5fe-7c00-7a00-8abc-100000000009";

const CPT_ACTIVE_LESSON: &str = "0190f5fe-7c00-7a00-8abc-200000000001";
const CPT_ARCHIVED_LESSON: &str = "0190f5fe-7c00-7a00-8abc-200000000002";
const CPT_ACTIVE_BASIS: &str = "0190f5fe-7c00-7a00-8abc-200000000003";
const CPT_ARCHIVED_BASIS: &str = "0190f5fe-7c00-7a00-8abc-200000000004";
const CPT_TOMB_LESSON_ONLY: &str = "0190f5fe-7c00-7a00-8abc-200000000005";
const CPT_TOMB_BASIS_ONLY: &str = "0190f5fe-7c00-7a00-8abc-200000000006";
const CPT_PURE_ORPHAN: &str = "0190f5fe-7c00-7a00-8abc-200000000007";
const CPT_ALREADY_RETIRED: &str = "0190f5fe-7c00-7a00-8abc-200000000008";

async fn pool() -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap()
}

async fn migrate_range(pool: &SqlitePool, from: i64, to: i64) {
    for migration in MIGRATOR.iter() {
        if migration.version <= from || migration.version > to {
            continue;
        }
        sqlx::raw_sql(&migration.sql)
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("migration {} failed: {error}", migration.version));
    }
}

async fn run(pool: &SqlitePool, sql: &str) {
    sqlx::query(sql).execute(pool).await.unwrap();
}

async fn seed_v71(pool: &SqlitePool) {
    run(
        pool,
        &format!(
            "INSERT INTO learning_courses \
             (course_id, title, description, domain, version, enabled, created_at, updated_at, deleted_at) \
             VALUES \
             ('{COURSE_ACTIVE}', '在学课', '', 'general', 1, 1, 1000, 1000, NULL), \
             ('{COURSE_ARCHIVED}', '归档课', '', 'general', 1, 0, 1000, 1000, NULL), \
             ('{COURSE_TOMB}', '已删墓碑课', '', 'general', 1, 0, 1000, 1000, 1500)"
        ),
    )
    .await;
    run(
        pool,
        &format!(
            "INSERT INTO learning_modules (module_id, course_id, title, position) \
             VALUES ('{MOD_ACTIVE}', '{COURSE_ACTIVE}', 'm', 0), \
                    ('{MOD_ARCHIVED}', '{COURSE_ARCHIVED}', 'm', 0), \
                    ('{MOD_TOMB}', '{COURSE_TOMB}', 'm', 0)"
        ),
    )
    .await;
    run(
        pool,
        &format!(
            "INSERT INTO learning_lessons \
             (lesson_id, module_id, title, summary, position, estimated_minutes) \
             VALUES ('{LESSON_ACTIVE}', '{MOD_ACTIVE}', 'l', '', 0, 10), \
                    ('{LESSON_ARCHIVED}', '{MOD_ARCHIVED}', 'l', '', 0, 10), \
                    ('{LESSON_TOMB}', '{MOD_TOMB}', 'l', '', 0, 10)"
        ),
    )
    .await;
    run(
        pool,
        &format!(
            "INSERT INTO learning_concept_registry \
             (concept_id, canonical, aliases_json, definition, deprecated, created_at, updated_at) \
             VALUES \
             ('{CPT_ACTIVE_LESSON}', '在学节点概念', '[]', 'd1', 0, 1000, 1000), \
             ('{CPT_ARCHIVED_LESSON}', '归档节点概念', '[]', 'd2', 0, 1000, 1000), \
             ('{CPT_ACTIVE_BASIS}', '在学声明概念', '[]', 'd3', 0, 1000, 1000), \
             ('{CPT_ARCHIVED_BASIS}', '归档声明概念', '[]', 'd4', 0, 1000, 1000), \
             ('{CPT_TOMB_LESSON_ONLY}', '墓碑节点幽灵', '[]', 'd5', 0, 1000, 1000), \
             ('{CPT_TOMB_BASIS_ONLY}', '墓碑声明幽灵', '[]', 'd6', 0, 1000, 1000), \
             ('{CPT_PURE_ORPHAN}', '化学质量守恒幽灵', '[]', '化学反应前后各元素原子数目与总质量保持不变', 0, 1000, 1000), \
             ('{CPT_ALREADY_RETIRED}', '既有退役概念', '[]', 'd8', 1, 1000, 1234)"
        ),
    )
    .await;
    run(
        pool,
        &format!(
            "INSERT INTO learning_lesson_concepts (lesson_id, concept_id, role, tier) \
             VALUES ('{LESSON_ACTIVE}', '{CPT_ACTIVE_LESSON}', 'teaches', 'know'), \
                    ('{LESSON_ARCHIVED}', '{CPT_ARCHIVED_LESSON}', 'teaches', 'know'), \
                    ('{LESSON_TOMB}', '{CPT_TOMB_LESSON_ONLY}', 'teaches', 'know')"
        ),
    )
    .await;
    run(
        pool,
        &format!(
            "INSERT INTO learning_basis_declarations \
             (course_id, doors_json, blocks_json, concept_ids_json, declared_at, note) \
             VALUES \
             ('{COURSE_ACTIVE}', '[\"G1\"]', '[]', '[\"{CPT_ACTIVE_BASIS}\"]', 1000, ''), \
             ('{COURSE_ARCHIVED}', '[\"G1\"]', '[]', '[\"{CPT_ARCHIVED_BASIS}\"]', 1000, ''), \
             ('{COURSE_TOMB}', '[\"G1\"]', '[]', '[\"{CPT_TOMB_BASIS_ONLY}\"]', 1000, '')"
        ),
    )
    .await;
}

async fn deprecated_state(pool: &SqlitePool, concept_id: &str) -> (i64, i64) {
    sqlx::query_as(&format!(
        "SELECT deprecated, updated_at FROM learning_concept_registry WHERE concept_id = '{concept_id}'"
    ))
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn orphan_concepts_are_retired_while_active_and_archived_refs_survive() {
    let pool = pool().await;
    migrate_range(&pool, 0, 71).await;
    seed_v71(&pool).await;

    migrate_range(&pool, 71, i64::MAX).await;

    // 所有概念行物理保留（零 DELETE）。
    let total_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM learning_concept_registry")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total_rows, 8, "migration 072 must not physically delete any registry row");

    // 仍在未删课（含归档课）引用的概念保持活跃（deprecated = 0）。
    for (concept_id, label) in [
        (CPT_ACTIVE_LESSON, "active course lesson ref must stay active"),
        (CPT_ARCHIVED_LESSON, "archived course lesson ref must stay active"),
        (CPT_ACTIVE_BASIS, "active course basis ref must stay active"),
        (CPT_ARCHIVED_BASIS, "archived course basis ref must stay active"),
    ] {
        let (deprecated, updated_at) = deprecated_state(&pool, concept_id).await;
        assert_eq!(deprecated, 0, "{label}");
        assert_eq!(updated_at, 1000, "{label}: updated_at untouched");
    }

    // 仅墓碑课引用或零引用的幽灵概念自动退役（deprecated = 1）。
    for (concept_id, label) in [
        (CPT_TOMB_LESSON_ONLY, "tombstone-only lesson ref must retire"),
        (CPT_TOMB_BASIS_ONLY, "tombstone-only basis ref must retire"),
        (CPT_PURE_ORPHAN, "pure orphan ghost concept must retire"),
    ] {
        let (deprecated, updated_at) = deprecated_state(&pool, concept_id).await;
        assert_eq!(deprecated, 1, "{label}");
        assert!(updated_at > 1000, "{label}: updated_at advances");
    }

    // 既有退役行原样保留，不改写时间戳。
    let (deprecated, updated_at) = deprecated_state(&pool, CPT_ALREADY_RETIRED).await;
    assert_eq!((deprecated, updated_at), (1, 1234));
}

#[tokio::test]
async fn orphan_retire_backfill_is_idempotent_on_replay() {
    let pool = pool().await;
    migrate_range(&pool, 0, 71).await;
    seed_v71(&pool).await;
    migrate_range(&pool, 71, i64::MAX).await;

    let snapshot = |pool: &SqlitePool| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (String, i64, i64)>(
                "SELECT concept_id, deprecated, updated_at FROM learning_concept_registry \
                 ORDER BY concept_id",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    let before = snapshot(&pool).await;

    let sql_072 = MIGRATOR
        .iter()
        .find(|migration| migration.version == 72)
        .expect("migration 072 must exist")
        .sql
        .to_string();
    sqlx::raw_sql(&sql_072).execute(&pool).await.unwrap();

    let after = snapshot(&pool).await;
    assert_eq!(before, after, "replaying 072 must be a no-op");
}
