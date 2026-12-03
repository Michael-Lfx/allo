//! 课程行声明两列（ac10，ADR-0020）：`learning_courses` 增 `learner_basis` /
//! `proficiency_statement` 两个可空文本列 + 程度声明存量背填。断言面：回执
//! 非空的行背填程度声明、回执缺席/空占位的行两列皆 NULL、`learner_basis`
//! **永不背填**（回执是假定起点不是声明，抄入即伪造）、背填幂等（重放零副
//! 作用）、CHECK 固化「NULL = 未声明、在场即非空白」。

use sqlx::migrate::Migrator;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::SqlitePool;

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

// 带非空程度声明回执的图课程（背填正测）。
const GRAPH_WITH_RECEIPT: &str = "0190f5fe-7c00-7a00-8abc-000000000001";
// 快照缺程度声明回执的图课程（负对照：两列皆 NULL）。
const GRAPH_NO_RECEIPT: &str = "0190f5fe-7c00-7a00-8abc-000000000002";
// 回执为空白占位的图课程（负对照：空占位不背填）。
const GRAPH_EMPTY_RECEIPT: &str = "0190f5fe-7c00-7a00-8abc-000000000003";
// 传统课程（无快照）：两列皆 NULL。
const TRADITIONAL: &str = "0190f5fe-7c00-7a00-8abc-000000000004";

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

/// 073 落地前的存量形状（v72）：一门带回执图课、一门缺回执图课、一门空白
/// 占位回执图课、一门传统课。回执 terrain.learner_basis_assumed 全部在场
/// ——背填后 learner_basis 必须仍是 NULL（回执不抄入）。
async fn seed_v72(pool: &SqlitePool) {
    let envelope = |proficiency: Option<&str>| {
        let mut structure = serde_json::json!({
            "goal": "能独立完成一元二次方程的求解与检验",
            "goal_type": "capability",
        });
        if let Some(text) = proficiency {
            structure["proficiency_statement"] = serde_json::json!(text);
        }
        serde_json::json!({
            "version": 1,
            "structure": structure,
            "terrain": {
                // 未声明情形的占位回执（模型实际采用的假定起点）——它不是
                // 学习者的声明，背填绝不能抄它。
                "learner_basis_assumed": "纯零基础（未声明）",
            },
        })
        .to_string()
    };
    let rows = [
        (GRAPH_WITH_RECEIPT, "带回执图课", "目标一", Some(envelope(Some("达成后能独立解任意一元二次方程并讲解每一步依据")))),
        (GRAPH_NO_RECEIPT, "缺回执图课", "目标二", Some(envelope(None))),
        (GRAPH_EMPTY_RECEIPT, "空占位图课", "目标三", Some(envelope(Some("  ")))),
        (TRADITIONAL, "传统课", "", None),
    ];
    for (course_id, title, goal, snapshot) in rows {
        let kind = if snapshot.is_some() { "learning_graph" } else { "traditional" };
        sqlx::query(
            "INSERT INTO learning_courses \
             (course_id, title, description, domain, version, course_kind, learning_goal, \
              structure_json, created_at, updated_at) \
             VALUES (?, ?, '', 'general', 1, ?, ?, ?, 1000, 1000)",
        )
        .bind(course_id)
        .bind(title)
        .bind(kind)
        .bind(goal)
        .bind(snapshot)
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn declarations(pool: &SqlitePool, course_id: &str) -> (Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT learner_basis, proficiency_statement FROM learning_courses WHERE course_id = ?",
    )
    .bind(course_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn proficiency_receipt_backfills_learner_basis_never() {
    let pool = pool().await;
    migrate_range(&pool, 0, 72).await;
    seed_v72(&pool).await;
    migrate_range(&pool, 72, i64::MAX).await;

    // 正测：非空文本回执 → 程度声明背填进课程行。
    let (basis, proficiency) = declarations(&pool, GRAPH_WITH_RECEIPT).await;
    assert_eq!(
        proficiency.as_deref(),
        Some("达成后能独立解任意一元二次方程并讲解每一步依据"),
        "non-empty text receipt must backfill the proficiency column"
    );
    // 基础声明永不背填：回执「纯零基础（未声明）」是假定起点（回执），
    // 抄进声明列等于伪造学习者说过的话（ADR-0020）。
    assert_eq!(
        basis, None,
        "learner_basis must never be backfilled from the terrain receipt"
    );

    // 负对照：回执缺席（结构无该键）→ 两列皆 NULL。
    let (basis, proficiency) = declarations(&pool, GRAPH_NO_RECEIPT).await;
    assert_eq!((basis.as_deref(), proficiency.as_deref()), (None, None));

    // 负对照：空白占位回执不背填。
    let (basis, proficiency) = declarations(&pool, GRAPH_EMPTY_RECEIPT).await;
    assert_eq!((basis.as_deref(), proficiency.as_deref()), (None, None));

    // 负对照：传统课（无快照）两列皆 NULL。
    let (basis, proficiency) = declarations(&pool, TRADITIONAL).await;
    assert_eq!((basis.as_deref(), proficiency.as_deref()), (None, None));
}

/// 背填幂等：重放 073 的背填 UPDATE 零副作用（已背填的行重放被同值重写，
/// 未背填的行依旧不命中过滤条件）。ALTER ADD COLUMN 是一次性形态（迁移器
/// 本身只跑一次，SQLite 无 ADD COLUMN IF NOT EXISTS），幂等契约由 UPDATE
/// 的 WHERE 过滤承担——与 040/048/050 加列迁移同一口径。
#[tokio::test]
async fn backfill_is_idempotent_on_replay() {
    let pool = pool().await;
    migrate_range(&pool, 0, 72).await;
    seed_v72(&pool).await;
    migrate_range(&pool, 72, i64::MAX).await;

    let snapshot = |pool: &SqlitePool| {
        let pool = pool.clone();
        async move {
            let mut rows = Vec::new();
            for course_id in [
                GRAPH_WITH_RECEIPT,
                GRAPH_NO_RECEIPT,
                GRAPH_EMPTY_RECEIPT,
                TRADITIONAL,
            ] {
                rows.push(declarations(&pool, course_id).await);
            }
            rows
        }
    };
    let before = snapshot(&pool).await;

    let sql_073 = MIGRATOR
        .iter()
        .find(|migration| migration.version == 73)
        .expect("migration 073 must exist")
        .sql
        .to_string();
    let backfill = format!(
        "UPDATE learning_courses{}",
        sql_073
            .split("UPDATE learning_courses")
            .nth(1)
            .expect("073 must carry exactly one backfill UPDATE")
    );
    sqlx::raw_sql(&backfill).execute(&pool).await.unwrap();

    let after = snapshot(&pool).await;
    assert_eq!(before, after, "replaying the 073 backfill must be a no-op");
}

/// 列 CHECK 固化行形态：NULL = 未声明；在场即非空白（空串/全空白拒绝落
/// 行——服务面写入前已 trim，CHECK 是数据层的最后一道）。
#[tokio::test]
async fn columns_reject_blank_values_but_accept_null_and_text() {
    let pool = pool().await;
    migrate_range(&pool, 0, i64::MAX).await;
    run(
        &pool,
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learner_basis, proficiency_statement, created_at, updated_at) \
         VALUES ('0190f5fe-7c00-7a00-8abc-000000000005', '声明课', '', 'general', 1, \
                 'learning_graph', '目标', NULL, NULL, 1000, 1000)",
    )
    .await;
    // NULL = 未声明：合法。
    let (basis, proficiency) = declarations(&pool, "0190f5fe-7c00-7a00-8abc-000000000005").await;
    assert_eq!((basis.as_deref(), proficiency.as_deref()), (None, None));
    // 非空白文本：合法。
    run(
        &pool,
        "UPDATE learning_courses SET learner_basis = '会 Python 基础语法', \
         proficiency_statement = '能独立写出单文件脚本' \
         WHERE course_id = '0190f5fe-7c00-7a00-8abc-000000000005'",
    )
    .await;
    // 空串 / 全空白：CHECK 拒绝。
    for (column, value) in [("learner_basis", "   "), ("proficiency_statement", "")] {
        let sql = format!(
            "UPDATE learning_courses SET {column} = ? \
             WHERE course_id = '0190f5fe-7c00-7a00-8abc-000000000005'"
        );
        let result = sqlx::query(&sql).bind(value).execute(&pool).await;
        assert!(
            result.is_err(),
            "blank {column} must be rejected by the CHECK constraint"
        );
    }
}

async fn run(pool: &SqlitePool, sql: &str) {
    sqlx::query(sql).execute(pool).await.unwrap();
}
