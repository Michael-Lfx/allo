import { Tag, Tooltip, Typography } from '@arco-design/web-react';
import { Fragment, useMemo } from 'react';
import { useTranslation } from 'react-i18next';
import type { BlockView, StructureEdgeView, StructureView, TerrainView } from '../../types';
import { buildGroupPalette } from './palette';
import { criterionSummary } from './GateCoverage';

const { Text } = Typography;

/**
 * 结构块详情（投影非权威标注收敛到详情层）：五键结构位 + 所在主干/阶段 +
 * 依赖层 + 门位标签（door_refs，m1 过门自检读侧）+ 关联关系（三型边，双向
 * 列出）+ 固定文案。点图上的块节点弹出。块 stage/tier 是落库稳定码——展示
 * 走 i18n 映射，未知码原样可见降级（en-US 红线）。
 * sf22 R-c（R11 裁决）：机器标识下屏——slug 行删除；door_refs 裸 id 改门口
 * 判据摘要句（terrain 映射；完整判据进 Tooltip）。terrain 缺席 / 旧快照 id
 * 失配时裸 id 原样可见降级（不吞值）。
 */
export function BlockDetail({
  block,
  structure,
  terrain,
  onClose,
}: {
  block: BlockView;
  structure: StructureView;
  terrain: TerrainView | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const colorFor = useMemo(
    () => buildGroupPalette(structure.spines.map((spine) => spine.name)),
    [structure.spines]
  );
  const relations = structure.edges.filter(
    (edge) => edge.source === block.name || edge.target === block.name
  );
  const stageLabel = (stage: BlockView['stage']) => {
    switch (stage) {
      case 'basic':
        return t('learning.learningGraphStructStage_entry');
      case 'advanced':
        return t('learning.learningGraphStructStage_intermediate');
      case 'expert':
        return t('learning.learningGraphStructStage_advanced');
      default:
        // 未知落库码（未来版本新增档位）原样可见降级，不吞值。
        return stage;
    }
  };
  const relationLabel = (type: string) => {
    switch (type) {
      case 'assumes':
        return t('learning.learningGraphStructRelation_assumes');
      case 'composes':
        return t('learning.learningGraphStructRelation_composes');
      case 'contrasts':
        return t('learning.learningGraphStructRelation_contrasts');
      default:
        return type;
    }
  };
  const tierLabel = (tier: StructureEdgeView['tier']) =>
    tier === 'know' || tier === 'apply' || tier === 'teach'
      ? t(`learning.learningGraphTier_${tier}`)
      : tier;
  // sf22 R-c：door id → 判据映射（terrain 单源；旧快照 id 失配 = 无映射，
  // 裸 id 原样可见降级，不吞值）。
  const doorById = useMemo(
    () => new Map((terrain?.doors ?? []).map((door) => [door.id, door])),
    [terrain]
  );

  return (
    <div
      className='relative mt-8px rounded-8px border-1 border-solid border-[var(--color-border-2)] bg-[var(--color-bg-2)] p-10px'
      style={{ borderLeft: `3px solid ${colorFor(block.spine)}` }}
    >
      <div className='flex flex-wrap items-center gap-8px'>
        <Text bold className='text-13px'>
          {block.name}
        </Text>
        <Tag size='small' color='arcoblue' className='!mx-0'>
          {block.spine}
        </Tag>
        <Tag size='small' className='!mx-0'>
          {stageLabel(block.stage)}
        </Tag>
        <Text type='secondary' className='text-11px'>
          {t('learning.learningGraphStructLayer', { layer: block.layer })}
          {block.no_prereq ? ` · ${t('learning.learningGraphStructNoPrereq')}` : ''}
        </Text>
        <span className='flex-1' />
        <button
          type='button'
          className='cursor-pointer border-none bg-transparent text-12px text-t-secondary'
          onClick={onClose}
        >
          ✕
        </button>
      </div>
      {block.note.trim() !== '' && (
        <div className='mt-6px text-12px text-[var(--color-text-2)]'>{block.note}</div>
      )}
      {block.door_refs.length > 0 && (
        <div className='mt-6px flex flex-wrap items-center gap-4px text-11px'>
          <Text type='secondary' className='text-11px'>
            {t('learning.learningGraphStructDoorRefsLabel')}
          </Text>
          {/* sf22 R-c（R11 裁决）：裸 door id 改判据摘要句——Tag 出截断判据，
              完整判据句进 Tooltip；映射不到（旧快照）时裸 id 原样降级。 */}
          {block.door_refs.map((door) => {
            const matched = doorById.get(door);
            const tag = (
              <Tag size='small' color='green' className='!mx-0'>
                {matched ? criterionSummary(matched.criterion) : door}
              </Tag>
            );
            return matched ? (
              <Tooltip
                key={door}
                content={t('learning.learningGraphGateDoorTooltip', {
                  criterion: matched.criterion,
                })}
              >
                {tag}
              </Tooltip>
            ) : (
              <Fragment key={door}>{tag}</Fragment>
            );
          })}
        </div>
      )}
      {relations.length > 0 && (
        <div className='mt-8px flex flex-col gap-4px'>
          {relations.map((edge, index) => (
            <div
              key={`${edge.source}|${edge.target}|${edge.edge_type}|${index}`}
              className='flex flex-wrap items-center gap-6px text-11px'
            >
              <Tag size='small' color='gray' className='!mx-0'>
                {relationLabel(edge.edge_type)}
              </Tag>
              <span className='text-[var(--color-text-2)]'>
                {edge.source === block.name
                  ? t('learning.learningGraphStructRelationOut', {
                      target: edge.target,
                      tier: tierLabel(edge.tier),
                    })
                  : t('learning.learningGraphStructRelationIn', {
                      source: edge.source,
                      tier: tierLabel(edge.tier),
                    })}
              </span>
              {edge.note.trim() !== '' && (
                <span className='text-t-tertiary'>— {edge.note}</span>
              )}
            </div>
          ))}
        </div>
      )}
      <div className='mt-8px border-t border-t-solid border-t-[var(--color-border-2)] pt-6px text-11px text-t-tertiary'>
        {t('learning.learningGraphStructDetailNote')}
      </div>
    </div>
  );
}
