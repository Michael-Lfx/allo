import { Alert, Button, Modal, Tag, Tooltip, Typography } from '@arco-design/web-react';
import { useMemo } from 'react';
import { useTranslation } from 'react-i18next';
import type { BasisView, StructureView, TerrainView } from '../../types';

const { Text } = Typography;

/**
 * 门口 Tag 的人面摘要（o4）：判据句过长时按 Unicode 码点截断加省略号（不劈
 * 代理对）；完整判据同行直出，机器 id（G1…）退到 aria 与 Tooltip，不再上屏。
 * 导出供渲染测试断言截断口径。
 */
export function criterionSummary(criterion: string, max = 20): string {
  const chars = Array.from(criterion);
  return chars.length <= max ? criterion : `${chars.slice(0, max).join('')}…`;
}

/** 后端建课未带基础声明时的地形回执占位文案（structure_gen / structure_view
 * 缺省口径，与 ac10 病历同源）：回执是「假定起点」，占位不是学习者的声明。 */
export const LEARNER_BASIS_UNDECLARED_RECEIPT = '纯零基础（未声明）';

/**
 * 地形回执 `learner_basis_assumed` 是否承载学习者真实声明过的基础
 * （ac5-1 Q35 提示线的开关判据）：空/缺席、或恰为「纯零基础（未声明）」
 * 占位都算未声明——只有真实声明过的课才把参考项落在声明地板上，此时
 * 「去建课带基础声明」的指路句会是误导，不渲染。导出供渲染测试断言。
 */
export function learnerBasisDeclared(receipt: string | undefined | null): boolean {
  const text = (receipt ?? '').trim();
  return text.length > 0 && text !== LEARNER_BASIS_UNDECLARED_RECEIPT;
}

/**
 * 过门自检读侧（m1，learnhub #165 契约 v2.14）+ 已会声明写侧（m2，ADR-0032
 * 移植）：「门口 → 覆盖块」映射展示；勾选满足的门口 → 确认（三后果如实：
 * 不生成学习节点、不安排学习、不计 XP）→ 按声明铸概念。数据全部来自读侧
 * 投影（terrain.doors + blocks[].door_refs + GET basis 读数），前端不做第二
 * 份真相。声明在产品面不可撤（c3：撤销入口已移除；后端 DELETE /basis 留作
 * 纠错通道，铸出的概念留池）。课程内铁律照旧：不渲染概念节点、不跨课解析。
 *
 * 声明只进行一次（c1）：读侧已有锚行（`basis.declarations > 0`）即整卡冻结
 * 为纯展示——全部门口渲染为 disabled checkbox，勾选态 = 是否已声明，持久化
 * 结果以「勾选还在」呈现。草稿勾选是受控 props（由工作区持有，学习 Tab 与
 * 结构图 Tab 两个挂载点共享），声明成功后由工作区清空。
 */
export function GateCoverage({
  structure,
  terrain,
  basis,
  checked = [],
  onCheckedChange,
  declaring = false,
  onDeclare,
  cancelling = false,
  onCancel,
}: {
  structure: StructureView;
  terrain: TerrainView;
  basis: BasisView | null;
  checked?: string[];
  onCheckedChange?: (doors: string[]) => void;
  declaring?: boolean;
  onDeclare?: (doors: string[]) => void;
  /** 取消请求在途（取消钮转圈，sf10 R-c）。 */
  cancelling?: boolean;
  /** 声明进行中的取消入口（按任务键取消端点，queued 与 running 都认）。 */
  onCancel?: () => void;
}) {
  const { t } = useTranslation();
  const blocksByDoor = useMemo(() => {
    const byDoor = new Map<string, string[]>();
    for (const block of structure.blocks) {
      for (const door of block.door_refs) {
        const names = byDoor.get(door) ?? [];
        names.push(block.name);
        byDoor.set(door, names);
      }
    }
    return byDoor;
  }, [structure.blocks]);

  const declaredDoors = useMemo(() => new Set(basis?.doors ?? []), [basis]);
  const frozen = basis !== null && basis.declarations > 0;
  const interactive = !frozen && onDeclare !== undefined && onCheckedChange !== undefined;
  // 前提自检参考项（ac5-1，grill Q26）：零覆盖门口是地板以下的硬前置——
  // 勾了也零概念入账（door_refs AND 命中零块），属哑巴勾选。这类门改为
  // 不可勾选的参考项：不进勾选态、不进待声明集、不计入按钮数。集合从
  // 结构块表推出（读侧同源，与覆盖数同一真相）。
  const referenceDoors = useMemo(
    () =>
      new Set(
        terrain.doors
          .filter((door) => (blocksByDoor.get(door.id) ?? []).length === 0)
          .map((door) => door.id)
      ),
    [terrain.doors, blocksByDoor]
  );
  // 提交防御（sf3 R-b）：待声明 = 当前候选门口集内的勾选。勾选集由工作区
  // 持有并跨挂载点共享——上游状态若残留了不属于本课地形的门口编号，不随
  // 声明外发；只剩外来编号时无可声明项（确认钮禁用）。参考项（ac5-1）同
  // 口径防御：上游传进来的零覆盖门勾选一并剔除。
  const candidateDoors = useMemo(() => new Set(terrain.doors.map((door) => door.id)), [terrain.doors]);
  const pendingSelection = checked.filter(
    (door) =>
      candidateDoors.has(door) && !declaredDoors.has(door) && !referenceDoors.has(door)
  );

  const confirmDeclare = () => {
    if (pendingSelection.length === 0 || !onDeclare) return;
    Modal.confirm({
      title: t('learning.learningGraphBasisConfirmTitle'),
      // o4：确认弹窗只报数量——门口 id 串不再内插上屏（id 在 aria/Tag Tooltip
      // 可查，声明读数以计数为准）。
      content: t('learning.learningGraphBasisConfirmContent', {
        count: pendingSelection.length,
      }),
      okText: t('learning.learningGraphBasisConfirmOk'),
      cancelText: t('learning.learningGraphBasisCancel'),
      onOk: () => onDeclare(pendingSelection),
    });
  };

  if (terrain.doors.length === 0) return null;

  return (
    <div className='flex flex-col gap-6px rounded-8px border border-solid border-[var(--color-border-2)] bg-[var(--color-bg-2)] p-10px'>
      <div className='flex flex-wrap items-center gap-8px'>
        <Text bold className='text-13px'>
          {t('learning.learningGraphGateTitle')}
        </Text>
        <Tag size='small' color='arcoblue' className='!mx-0'>
          {t('learning.learningGraphGateCounts', { doors: terrain.doors.length })}
        </Tag>
        <span className='flex-1' />
        <Text type='secondary' className='text-11px'>
          {t('learning.learningGraphGateHint')}
        </Text>
      </div>
      {/* 声明的动机（未声明时）/ 一次性冻结说明（已声明后）：用户需要先知道
          声明换来什么、而且只能做一次，再决定勾不勾。 */}
      {interactive && <Alert type='info' content={t('learning.learningGraphBasisWhyDeclare')} />}
      {frozen && (
        <Text type='secondary' className='text-12px leading-18px'>
          {t('learning.learningGraphBasisFrozenHint')}
        </Text>
      )}
      <div className='flex flex-col gap-4px'>
        {terrain.doors.map((door) => {
          const blocks = blocksByDoor.get(door.id) ?? [];
          const declared = declaredDoors.has(door.id);
          const isReference = referenceDoors.has(door.id);
          // sf22 R-c（R11 同口径）：aria 与 Tooltip 一并改判据摘要句——机器
          // id 连诊断通道一起退场，可访问性面读人话。
          const doorAria = `${t('learning.learningGraphBasisDoorAria')}: ${door.criterion}`;
          // 参考项 aria（ac5-1）：读判据并如实说明「不可勾选」，不上勾选语义。
          const referenceAria = `${t('learning.learningGraphGateDoorReferenceAria')}: ${door.criterion}`;
          return (
            <div
              key={door.id}
              className='flex flex-wrap items-center gap-6px text-11px'
            >
              {isReference ? (
                // 前提自检参考项：恒禁用、恒不勾选（ac5-1）——即使上游把它的
                // 编号残留在勾选集里，这里也不显勾选态。
                <input
                  type='checkbox'
                  className='shrink-0'
                  aria-label={referenceAria}
                  checked={false}
                  disabled
                  readOnly
                />
              ) : interactive ? (
                <input
                  type='checkbox'
                  className='shrink-0 cursor-pointer'
                  aria-label={doorAria}
                  checked={checked.includes(door.id)}
                  onChange={(event) =>
                    onCheckedChange(
                      event.target.checked
                        ? [...checked, door.id]
                        : checked.filter((candidate) => candidate !== door.id)
                    )
                  }
                />
              ) : frozen ? (
                <input
                  type='checkbox'
                  className='shrink-0'
                  aria-label={doorAria}
                  checked={declared}
                  disabled
                  readOnly
                />
              ) : null}
              {/* o4：门口机器 id 不再直出——Tag 出判据摘要句，完整判据同行
                  可读。sf22 R-c（R11 裁决：改摘要句，不保留裸 id）：Tooltip
                  同改判据摘要句，id 不再作悬停诊断。 */}
              <Tooltip
                content={t('learning.learningGraphGateDoorTooltip', {
                  criterion: door.criterion,
                })}
              >
                <Tag
                  size='small'
                  color={door.kind === 'hard' ? 'orangered' : 'green'}
                  className='!mx-0'
                >
                  {criterionSummary(door.criterion)}
                </Tag>
              </Tooltip>
              <Tag size='small' className='!mx-0'>
                {door.kind === 'hard'
                  ? t('learning.learningGraphGateKindHard')
                  : t('learning.learningGraphGateKindSelfCheck')}
              </Tag>
              {/* 参考项不出声明态标（ac5-1）：它本就不在可声明集合里，
                  「已声明 / 未声明」都是假话——历史锚行即便残留它的编号
                  也不在此渲染。 */}
              {isReference ? null : declared ? (
                <Tag size='small' color='green' className='!mx-0'>
                  {t('learning.learningGraphBasisDeclaredTag')}
                </Tag>
              ) : (
                frozen && (
                  <Tag size='small' color='gray' className='!mx-0'>
                    {t('learning.learningGraphBasisNotDeclaredTag')}
                  </Tag>
                )
              )}
              <span className='text-[var(--color-text-2)]'>{door.criterion}</span>
              <span className='flex-1' />
              {isReference ? (
                <>
                  <Tag size='small' className='!mx-0'>
                    {t('learning.learningGraphGateDoorReferenceTitle')}
                  </Tag>
                  <Text type='secondary' className='text-11px leading-16px'>
                    {t('learning.learningGraphGateDoorReferenceHint')}
                  </Text>
                </>
              ) : (
                <Text type='secondary' className='text-11px leading-16px'>
                  {t('learning.learningGraphGateDoorCovers', {
                    count: blocks.length,
                    blocks: blocks.join(t('learning.listSeparator')),
                  })}
                </Text>
              )}
            </div>
          );
        })}
      </div>
      {/* 指路句（ac5-1 Q35 落定 = option a）：参考项在场 + 本课未带基础
          声明时，如实指出正当出路是建课时填基础声明抬起点——中间态学习者
          不必勾哑巴勾选。已声明课（参考项已落在声明地板上）与冻结视图
          （声明已定）都不渲染，免得误导。 */}
      {interactive && referenceDoors.size > 0 && !learnerBasisDeclared(terrain.learner_basis_assumed) && (
        <Text type='secondary' className='text-11px leading-16px'>
          {t('learning.learningGraphGateDoorReferenceBasisHint')}
        </Text>
      )}
      {onDeclare && (
        <div className='flex flex-wrap items-center gap-8px'>
          {basis !== null && !basis.enabled && (
            <Tag size='small' color='gray' className='!mx-0'>
              {t('learning.learningGraphBasisOff')}
            </Tag>
          )}
          {basis !== null && basis.unresolved_concept_ids.length > 0 && (
            <Tag size='small' color='orange' className='!mx-0'>
              {t('learning.learningGraphBasisUnresolved', {
                count: basis.unresolved_concept_ids.length,
              })}
            </Tag>
          )}
          <span className='flex-1' />
          {!frozen && (
            <Button
              type='primary'
              // 读数缺席（basis 拉取失败）时无法确认是否已声明过——不放行，
              // 免得绕过「只声明一次」。
              disabled={pendingSelection.length === 0 || basis === null || !basis.enabled}
              loading={declaring}
              onClick={confirmDeclare}
            >
              {t('learning.learningGraphBasisDeclareButton', { count: pendingSelection.length })}
            </Button>
          )}
          {/* 声明进行中的取消钮（sf10 R-c）：真取消接 token——任务体在 LLM
              边界与事务边界认取消，整单零写入、中性终态可重发。queued 与
              running 都走同一个按任务键取消端点。 */}
          {declaring && onCancel && (
            <Button size='small' status='danger' loading={cancelling} onClick={onCancel}>
              {t('learning.genCancel')}
            </Button>
          )}
        </div>
      )}
      {basis !== null && basis.doors.length > 0 && (
        <Text type='secondary' className='text-11px leading-16px'>
          {/* o4：只报数量——已声明门口的 id 串不再拼接上屏。 */}
          {t('learning.learningGraphBasisDeclaredDoors', {
            doorsCount: basis.doors.length,
            count: basis.concepts.length,
          })}
        </Text>
      )}
    </div>
  );
}
