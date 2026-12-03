-- 课程行声明两列（ac10，ADR-0020）：学习者的基础声明（learner_basis）与
-- 生效程度声明（proficiency_statement）落到 learning_courses 行上，成为声
-- 明的单一真相源——此前两者只作为后台结构生成任务的入参存在，生成完只留
-- 两样「回执」在 structure_json 快照里（程度声明 = structure.proficiency_
-- statement 模型回显/扩写；基础声明 = terrain.learner_basis_assumed 假定起
-- 点）。首次结构生成失败或写前取消即声明永久丢失；重生成还会把回执占位文
-- 案「纯零基础（未声明）」当成已提供的基础声明回灌。
--
-- 列语义：
-- - learner_basis：学习者声明原文，仅建课/重生成补传时写入；NULL = 未声明
--   （按纯零基础处理）。**不做存量背填**——快照回执是假定起点（模型实际
--   采用的结果）不是声明，且声明输入口在 d5 曾只存在于开发构建约一天，存
--   量库不存在真实的学习者声明，把回执抄进该列等于伪造声明。
-- - proficiency_statement：生效程度声明 = 建课时的学习者提供值；列空时由
--   首次成功的结构生成把产物里的模型扩写写回（COALESCE 单句原子，已有值
--   零改写）。存量背填：回执里的模型扩写是课程事实（教练上下文与课时生
--   成已在消费），对 structure_json 里非空文本回执的行一次性抄入该列。
-- 两条语句天然幂等：UPDATE 带 json 形状过滤 + trim 非空过滤，重放零副作
-- 用。CHECK 固化「NULL = 未声明、在场即非空白」的行形态（服务面写入前已
-- trim，空串永不落行）；限长（500 字符）留给服务面校验，不在 SQL 层设
-- length 上限——背填来源是模型扩写回执，超长行拒绝写入会让迁移在存量库
-- 上炸掉。v3 contract: 仅追加列，无物理外键、无触发器。

ALTER TABLE learning_courses ADD COLUMN learner_basis TEXT
    CHECK (learner_basis IS NULL OR trim(learner_basis) <> '');
ALTER TABLE learning_courses ADD COLUMN proficiency_statement TEXT
    CHECK (proficiency_statement IS NULL OR trim(proficiency_statement) <> '');

-- 存量背填（只背填程度声明）：快照回执 structure.proficiency_statement 为
-- 非空 JSON 字符串时抄入课程行。json_type = 'text' 排除数字/对象等异形回
-- 执；trim 非空排除空占位。
UPDATE learning_courses
SET proficiency_statement = json_extract(structure_json, '$.structure.proficiency_statement')
WHERE structure_json IS NOT NULL
  AND json_valid(structure_json)
  AND json_type(structure_json, '$.structure.proficiency_statement') = 'text'
  AND trim(json_extract(structure_json, '$.structure.proficiency_statement')) <> '';
