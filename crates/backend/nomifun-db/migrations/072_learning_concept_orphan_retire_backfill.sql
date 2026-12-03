-- 概念命名池孤儿存量背填（ac2 Q5，ADR-0017 2026-12-03 修正案）：
-- 概念命名池有效宽度对齐知识供给宽度 = 未删课程（含归档课，deleted_at IS NULL）
-- 的 learning_lesson_concepts 或 learning_basis_declarations 仍存在引用的概念。
-- 此前删课/撤声明未对变为零引用的概念置 deprecated = 1，导致已删课（如 launch-sim
-- 假测试课）遗留的幽灵概念滞留在活跃命名池并在新课中被错并复活。
-- 本迁移一次性将存量库中当前无任何未删课程引用的 deprecated = 0 行置为
-- deprecated = 1（不物理删除表行，历史审计/日志反查仍可按 concept_id 定位；
-- canonical 无 UNIQUE 约束，退役后不阻塞未来同名概念重新干净铸名）。
-- 幂等：WHERE deprecated = 0 过滤保证重放零副作用、不改写既有退役行时间戳。
-- v3 contract: 无物理外键、无触发器。

UPDATE learning_concept_registry
SET deprecated = 1,
    updated_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
WHERE deprecated = 0
  AND NOT EXISTS (
    SELECT 1
    FROM learning_lesson_concepts lc
    JOIN learning_lessons l ON l.lesson_id = lc.lesson_id
    JOIN learning_modules m ON m.module_id = l.module_id
    JOIN learning_courses c ON c.course_id = m.course_id
    WHERE lc.concept_id = learning_concept_registry.concept_id
      AND c.deleted_at IS NULL
  )
  AND NOT EXISTS (
    SELECT 1
    FROM learning_basis_declarations d, json_each(d.concept_ids_json) je
    JOIN learning_courses c ON c.course_id = d.course_id
    WHERE je.value = learning_concept_registry.concept_id
      AND c.deleted_at IS NULL
  );
