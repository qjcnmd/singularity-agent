import { useState, type ReactNode } from 'react'
import { useSelectionGuard } from '../interactions'
import { toolDisplay, type ToolGroup } from '../timeline'
import type { ToolStatus } from '../protocol'
import { Disclosure } from './Disclosure'
import { ExpandChevron } from './ExpandChevron'
import { StepText, ToolStepIcon, toolTracksLiveTasks, useBackgroundTasks } from './ToolCard'

export function ToolGroupRow({ group, itemKey, sessionId, onDisclosureChange, children }: {
  group: ToolGroup; itemKey: string; sessionId?: string; onDisclosureChange: (element: HTMLElement) => void; children: ReactNode
}) {
  const [expanded, setExpanded] = useState(false)
  const guard = useSelectionGuard(onDisclosureChange)
  const tasks = useBackgroundTasks(sessionId, toolTracksLiveTasks(group.name))
  const counts: Record<ToolStatus, number> = { completed: 0, failed: 0, interrupted: 0, running: 0, pending: 0 }
  for (const row of group.rows) counts[toolDisplay(row.item, tasks).status]++
  const groupStatus: ToolStatus = counts.running > 0
    ? 'running'
    : counts.failed > 0
      ? 'failed'
      : counts.interrupted > 0
        ? 'interrupted'
        : counts.completed > 0
          ? 'completed'
          : 'pending'
  const statusDetails = [
    counts.completed > 0 ? `成功 ${counts.completed} 次` : '',
    counts.failed > 0 ? `失败 ${counts.failed} 次` : '',
    counts.interrupted > 0 ? `中断 ${counts.interrupted} 次` : '',
    counts.running > 0 ? `运行中 ${counts.running} 次` : '',
    counts.pending > 0 ? `等待 ${counts.pending} 次` : '',
  ].filter(Boolean).join('，')
  return <article className="timeline-item tool-group" data-item-id={itemKey} aria-label={`${group.name} ×${group.rows.length}${statusDetails ? `，${statusDetails}` : ''}`}>
    <button type="button" className="activity-toggle tool-group-toggle" aria-expanded={expanded} {...guard(() => setExpanded(value => !value))}>
      <ToolStepIcon name={group.name} />
      <StepText
        title={group.name}
        summary={`×${group.rows.length}`}
        status={groupStatus}
        revealOnMount={groupStatus === 'running' || groupStatus === 'pending'}
      />
      <ExpandChevron expanded={expanded} size={14} />
    </button>
    <Disclosure open={expanded}><div className="tool-group-items">{children}</div></Disclosure>
  </article>
}
