import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  Input,
  Modal,
  Select,
  Tabs,
  Tag,
  Typography,
} from '@arco-design/web-react';
import { AppMessage as Message } from '@/renderer/components/notifications';
import type { IKnowledgeBase } from '@/common/adapter/ipcBridge';
import type { CreationPhase } from '../coursePlan';
import { MAX_COURSE_KNOWLEDGE_BASES, type CourseGenerationState } from '../hooks/useCourseCreation';
import { knowledgeBaseNames } from '../utils';
import LearningModelSelector, {
  type LearningModelChoice,
} from './LearningModelSelector';
import { CourseGenerationProgress } from './CourseGenerationProgress';

const { Text, Paragraph } = Typography;

/** 创建课程对话框：方式一（从知识库生成）/ 方式二（描述直接生成，无知识库
 * 参与）/ 方式三（学习图 beta：目标 + 可选基础声明折叠区 → 建课；知识结构
 * 生成在后台启动）。提交即生成（d5：计划确认页已移除）——校验通过直接切
 * 换为生成/进度视图（结构生成在后台继续，工作区顶条与悬浮指示条可回看）。 */
export function CreateCourseDialog({
  visible,
  busy,
  knowledgeLoading,
  knowledgeBases,
  selectedKnowledgeBaseIds,
  generationDomain,
  modelChoice,
  creationTab,
  creationDescription,
  creationGoal,
  graphBasis,
  generation,
  creationPhase,
  structureLine,
  onClose,
  onOk,
  onSelectedBaseChange,
  onDomainChange,
  onModelChange,
  onTabChange,
  onDescriptionChange,
  onGraphBasisChange,
  onConfirmGraphCreation,
  onGoalChange,
  onRetry,
  onCancel,
  onStartLearning,
}: {
  visible: boolean;
  busy: boolean;
  knowledgeLoading: boolean;
  knowledgeBases: IKnowledgeBase[];
  /** 多知识库（t4）：来源库列表（首个 = 主来源），上限 MAX_COURSE_KNOWLEDGE_BASES */
  selectedKnowledgeBaseIds: string[];
  generationDomain: string;
  modelChoice: LearningModelChoice;
  creationTab: 'base' | 'description' | 'graph';
  creationDescription: string;
  /** 用户目标（知识库流，t1）：整体文本即目标，课程名默认即该文本。 */
  creationGoal: string;
  /** 学习图课程的基础声明（可选，ac10 / ADR-0020）：折叠区默认收起，留空
   * = 未声明（请求不带该字段，按纯零基础画地形）；声明落课程行。 */
  graphBasis: string;
  generation: CourseGenerationState | null;
  /** 对话框阶段：form → generating（生成视图含终态） */
  creationPhase: CreationPhase;
  /** completed 卡片结构态行（v4）：index 由 structurePillWatch 同一快照轮询
   * 派生的已翻译文案，透传给进度卡片（仅 learning_graph 渲染）；null =
   * 该行不渲染。形状仿 courseKind/restored 透传面。 */
  structureLine?: string | null;
  onClose: () => void;
  onOk: () => void;
  onSelectedBaseChange: (values: string[]) => void;
  onDomainChange: (value: string) => void;
  onModelChange: (choice: LearningModelChoice) => void;
  onTabChange: (tab: 'base' | 'description' | 'graph') => void;
  onDescriptionChange: (value: string) => void;
  onGraphBasisChange: (value: string) => void;
  onConfirmGraphCreation: () => void;
  onGoalChange: (value: string) => void;
  onRetry: () => void;
  onCancel: () => void;
  onStartLearning: (courseId: string) => void;
}) {
  const { t } = useTranslation();
  const [basisExpanded, setBasisExpanded] = useState(false);
  const generating = creationPhase === 'generating';
  const graphWizard = creationTab === 'graph' && !generating;

  useEffect(() => {
    if (!visible && !graphBasis.trim()) {
      setBasisExpanded(false);
    }
  }, [visible, graphBasis]);

  const handleToggleBasis = () => {
    if (basisExpanded) {
      setBasisExpanded(false);
      if (!graphBasis.trim() && graphBasis !== '') {
        onGraphBasisChange('');
      }
      return;
    }
    setBasisExpanded(true);
  };

  // 主按钮语义按 tab 分流：学习图单步向导不走 onOk（默认提交）。
  const handleOk = () => {
    if (graphWizard) {
      onConfirmGraphCreation();
      return;
    }
    onOk();
  };
  const okText = graphWizard ? t('learning.learningGraphCreateSubmit') : t('learning.createSubmit');

  // 多知识库（t4）：生成视图的来源披露（请求里的库 id → 库名，口径与悬浮
  // 指示条共用 `knowledgeBaseNames`）。
  const generatingSources: string[] = knowledgeBaseNames(
    generation?.request.knowledge_base_ids ?? [],
    knowledgeBases,
    t
  );

  return (
    <Modal
      title={t('learning.createTitle')}
      visible={visible}
      confirmLoading={busy}
      okText={okText}
      onCancel={onClose}
      cancelText={t('learning.genClose')}
      onOk={handleOk}
      // 生成视图：隐藏默认主按钮，只保留关闭（生成在后台继续）。
      footer={
        generating ? <Button onClick={onClose}>{t('learning.genClose')}</Button> : undefined
      }
      style={{ width: 560 }}
    >
      {generating && generation ? (
        <CourseGenerationProgress
          status={generation.status}
          result={generation.result}
          error={generation.error}
          sources={generatingSources}
          // c1：学习图流呈现最小化（running 单行后台提示），按请求的
          // course_kind 分流；v2 流不传（缺省）呈现零变化。
          courseKind={generation.request.course_kind}
          // 恢复态（restoredTask 在场）终态只出指引文案，不提供重发式重试。
          restored={generation.restoredTask !== null}
          // completed 卡片结构态行（v4）：同一 structurePillWatch 快照派生，
          // 透传面仿 courseKind/restored；卡片本体仅 learning_graph 渲染。
          structureLine={structureLine}
          onStartLearning={onStartLearning}
          onRetry={onRetry}
          onCancel={onCancel}
        />
      ) : (
        <div className='max-h-[calc(100vh-190px)] overflow-y-auto'>
          <Tabs activeTab={creationTab} onChange={(key) => onTabChange(key as 'base' | 'description' | 'graph')}>
            <Tabs.TabPane key='base' title={t('learning.generateFromBase')} destroyOnHide={false}>
              <Paragraph className='mt-0 text-t-secondary'>{t('learning.generateHint')}</Paragraph>
              <div className='flex flex-col gap-16px'>
                {/* 学习目标（t1）：整体文本即目标——简单时即课程名，复杂时是
                    目标描述；课程标题默认即该文本，采样与大纲范围都以此为主索引 */}
                <div>
                  <div className='mb-6px font-500'>{t('learning.courseGoal')}</div>
                  <Input.TextArea
                    value={creationGoal}
                    placeholder={t('learning.courseGoalPlaceholder')}
                    onChange={onGoalChange}
                    autoSize={{ minRows: 3, maxRows: 6 }}
                  />
                  <Text type='secondary' className='text-12px'>
                    {t('learning.courseGoalHint')}
                  </Text>
                </div>
                <div>
                  <div className='mb-6px font-500'>{t('learning.knowledgeBase')}</div>
                  {/* 多知识库（t4）：多选（参照 CS 智能体的挂载库多选）；
                      首个选中 = 主来源，上限与后端同一口径 */}
                  <Select
                    className='w-full'
                    mode='multiple'
                    loading={knowledgeLoading}
                    value={selectedKnowledgeBaseIds}
                    placeholder={t('learning.selectKnowledgeBase')}
                    maxTagCount={MAX_COURSE_KNOWLEDGE_BASES}
                    onChange={(values: string[]) => {
                      const next = values ?? [];
                      // 超限是可见的错误并**拒绝这次选择**（保留上一次的合法
                      // 选择）——绝不静默截断把第 6 个库悄悄丢掉。
                      if (next.length > MAX_COURSE_KNOWLEDGE_BASES) {
                        Message.warning(
                          t('learning.kbSelectionTooMany', {
                            count: MAX_COURSE_KNOWLEDGE_BASES,
                          })
                        );
                        return;
                      }
                      onSelectedBaseChange(next);
                    }}
                  >
                    {knowledgeBases.map((base) => (
                      <Select.Option key={base.knowledge_base_id} value={base.knowledge_base_id}>
                        {base.name} ({base.file_count} {t('learning.files')})
                      </Select.Option>
                    ))}
                  </Select>
                  <Text type='secondary' className='text-12px'>
                    {t('learning.selectKnowledgeBaseHint', { count: MAX_COURSE_KNOWLEDGE_BASES })}
                  </Text>
                  {!knowledgeLoading && knowledgeBases.length === 0 && (
                    <Text type='secondary'>{t('learning.noUsableKnowledgeBases')}</Text>
                  )}
                </div>
                <div>
                  <div className='mb-6px font-500'>{t('learning.domain')}</div>
                  <Input
                    value={generationDomain}
                    placeholder={t('learning.domainPlaceholder')}
                    onChange={onDomainChange}
                  />
                </div>
              </div>
            </Tabs.TabPane>
            <Tabs.TabPane key='description' title={t('learning.generateFromDescription')} destroyOnHide={false}>
              <div className='flex flex-col gap-16px'>
                <div>
                  <div className='mb-6px font-500'>{t('learning.courseDescription')}</div>
                  <Input.TextArea
                    value={creationDescription}
                    placeholder={t('learning.courseDescriptionPlaceholder')}
                    onChange={onDescriptionChange}
                    autoSize={{ minRows: 3, maxRows: 6 }}
                  />
                </div>
                <Paragraph className='mt-0 text-t-secondary'>{t('learning.generateDescriptionHint')}</Paragraph>
              </div>
            </Tabs.TabPane>
            <Tabs.TabPane
              key='graph'
              title={
                <span className='inline-flex items-center gap-6px'>
                  {t('learning.learningGraphTabTitle')}
                  <Tag size='small' color='orangered' className='!mx-0'>
                    {t('learning.learningGraphBeta')}
                  </Tag>
                </span>
              }
              destroyOnHide={false}
            >
              <div className='flex flex-col gap-16px'>
                <div>
                  <div className='mb-6px font-500'>{t('learning.learningGraphGoalInputLabel')}</div>
                  <Input.TextArea
                    value={creationDescription}
                    placeholder={t('learning.learningGraphGoalInputPlaceholder')}
                    onChange={onDescriptionChange}
                    autoSize={{ minRows: 3, maxRows: 6 }}
                  />
                </div>
                {/* 基础声明入口（ac10 Q35=a + Q36 / ADR-0020）：目标框下方一行安静
                    的灰色文字链，默认收起——零基础用户零感知（不点开即可建课）；点开
                    露出单行 Input（maxLength 与后端 500 字校验同一口径），文字链保留
                    为上方轻标签并可再次收起（仅在空白时清空，绝不静默丢弃已输入文本）。 */}
                <div className='flex flex-col gap-6px'>
                  <button
                    type='button'
                    aria-expanded={basisExpanded}
                    onClick={handleToggleBasis}
                    className='self-start bg-transparent border-none p-0 text-13px leading-20px text-t-secondary hover:text-t-primary cursor-pointer text-left'
                  >
                    {t('learning.learningGraphBasisLink')}
                  </button>
                  {basisExpanded && (
                    <Input
                      value={graphBasis}
                      placeholder={t('learning.learningGraphBasisPlaceholder')}
                      aria-label={t('learning.learningGraphBasisLink')}
                      maxLength={500}
                      onChange={onGraphBasisChange}
                    />
                  )}
                </div>
                <Paragraph className='mt-0 text-t-secondary'>{t('learning.learningGraphCreateHint')}</Paragraph>
              </div>
            </Tabs.TabPane>
          </Tabs>
          <div className='mt-20px'>
            <div className='mb-8px font-500'>{t('learning.model')}</div>
            <LearningModelSelector
              choice={modelChoice}
              disabled={busy}
              onChange={onModelChange}
              size='small'
            />
          </div>
        </div>
      )}
    </Modal>
  );
}
