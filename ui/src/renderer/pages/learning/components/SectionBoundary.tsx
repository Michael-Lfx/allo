/**
 * @license
 * Copyright 2025-2026 NomiFun (nomifun.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import React from 'react';
import { Button, Result } from '@arco-design/web-react';
import { useTranslation } from 'react-i18next';
import { isDynamicImportFailure } from '@/renderer/components/layout/routeErrorRecovery';

interface SectionBoundaryProps {
  children: React.ReactNode;
  /** 内容代际（可选）：变化即自动清错重挂——换题 / 换课等内容更替不带着
   *  旧错误降级新内容（InlineRenderBoundary 的 text 同法）。 */
  resetKey?: string;
}

interface SectionBoundaryState {
  error: Error | null;
}

/** 降级面（sf6 R-b / o1）：词典整句 + 重试钮；原始报文只进 console（由
 *  边界的 componentDidCatch 负责），不上屏。 */
const SectionFallback: React.FC<{ onRetry: () => void }> = ({ onRetry }) => {
  const { t } = useTranslation();
  return (
    <div role='alert' className='flex justify-center py-24px'>
      <Result
        status='warning'
        title={t('learning.sectionErrorTitle')}
        extra={
          <Button type='primary' size='small' onClick={onRetry}>
            {t('common.retry')}
          </Button>
        }
      />
    </div>
  );
};

/**
 * 段级错误边界（sf6 R-b，G28/G31）：一段渲染崩溃只降级该段，不整页陪葬。
 * 与 RouteErrorBoundary / SettingsSiderErrorBoundary（带原始报文与堆栈的
 * 诊断面板）刻意不同——这是用户面，句式与划界见 docs/tracker 的 sf6 票面：
 * - 重试 = 重挂子树（allo 无 query 侧缓存，重挂即恢复；上游 #241 aa01363
 *   「重试先清 query 侧错误」在 allo 无对应物）；
 * - 动态 import 失败**不本地吞**：React.lazy 缓存拒绝 promise，本地重试
 *   必然再失败（重试—再失败死循环）——原样上抛给路由级边界，复用
 *   routeErrorRecovery.ts 的判定，由它的整页重载通道处置；
 * - 划界（R9 裁决）：包 quiz 表现层（QuizCard / QuizReport——作答草稿在
 *   容器）与学习图工作区；**复习弹窗不包**（ReviewCard 持有作答草稿，
 *   边界吞错会丢已答内容）。
 */
export class SectionBoundary extends React.Component<SectionBoundaryProps, SectionBoundaryState> {
  state: SectionBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): SectionBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error, info: React.ErrorInfo): void {
    // o1：诊断原文只进 console；人面是词典整句。
    console.error('[learning:SectionBoundary] section render failed:', error, info.componentStack);
  }

  componentDidUpdate(previousProps: SectionBoundaryProps): void {
    // 内容代际变化即自动清错：重挂新内容，旧错误不跨代残留。
    if (this.state.error !== null && previousProps.resetKey !== this.props.resetKey) {
      this.setState({ error: null });
    }
  }

  private retry = (): void => {
    this.setState({ error: null });
  };

  render(): React.ReactNode {
    const { error } = this.state;
    if (error === null) return this.props.children;
    if (isDynamicImportFailure(error)) {
      // lazy 分片加载失败：本地重试是死循环（React 缓存拒绝 promise），
      // 原样再抛——路由级边界有有界重载通道（claimDynamicImportReload）。
      throw error;
    }
    return <SectionFallback onRetry={this.retry} />;
  }
}

export default SectionBoundary;
