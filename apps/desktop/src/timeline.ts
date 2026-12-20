import { compactionText, formatTokenCount } from './copy'
import { hasErrorItem } from './execution'
import type { HistoryItem, PendingQuestion, SessionModelUsage, SessionRuntime, ThreadTurn, ToolStatus, VisibleBackgroundTask } from './protocol'
import { getToolSpec, toolTracksLiveTasks, type ToolActivityCategory } from './toolCatalog'

type ToolItem = Extract<HistoryItem, { type: 'tool' }>
type TerminalItem = { type: 'terminal'; status: 'failed' | 'interrupted'; text: string; at?: string }
type TypingItem = { type: 'typing' }
type TurnStatsItem = { type: 'stats'; at: string }
export type TurnFileEdit = { path: string; added: number; deleted: number; created: boolean }
type TurnChangesItem = { type: 'turn_changes'; edits: TurnFileEdit[] }
export type ActivityRowItem =
  | Extract<HistoryItem, { type: 'thinking' | 'tool' | 'compaction' | 'compaction_result' }>
  | TerminalItem
  | TypingItem
export type ActivityGroup = {
  type: 'activity_group'
  rows: Array<{ key: string; item: ActivityRowItem }>
}

type TimelineContent = HistoryItem | ActivityGroup
  | TerminalItem
  | TypingItem
  | TurnChangesItem
  | TurnStatsItem
  | { type: 'question'; request: PendingQuestion }

type RawTimelineRow = {
  key: string
  stable: boolean
  item: TimelineContent
}

export interface TimelineRow {
  key: string
  stable: boolean
  item: Exclude<TimelineContent, ActivityRowItem>
}

const turnRowCache = new WeakMap<ThreadTurn, RawTimelineRow[]>()
const groupedRowCache = new WeakMap<RawTimelineRow, { sources: RawTimelineRow[]; row: TimelineRow }>()
const clockFormatter = new Intl.DateTimeFormat('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })

export function buildHistoryRows(turns: ThreadTurn[] | undefined, failureFromRuntime: boolean): RawTimelineRow[] {
  if (!turns || turns.length === 0) return []
  const result: RawTimelineRow[] = []
  const lastIndex = turns.length - 1
  for (let i = 0; i <= lastIndex; i += 1) {
    const turn = turns[i]
    if (turn === undefined) continue
    if (failureFromRuntime && i === lastIndex) {
      for (const row of turnRows(turn, true)) result.push(row)
      continue
    }
    let cached = turnRowCache.get(turn)
    if (!cached) {
      cached = turnRows(turn, false)
      turnRowCache.set(turn, cached)
    }
    for (const row of cached) result.push(row)
  }
  return result
}

export function buildTimeline(rows: RawTimelineRow[], turns: ThreadTurn[] | undefined, runtime: Pick<SessionRuntime, 'failure' | 'pendingQuestion' | 'pendingMessages'> | undefined): TimelineRow[] {
  if (!runtime) return groupActivityRuns(rows)
  const failure = runtime.failure
  const question = runtime.pendingQuestion
  let result = rows
  if (failure && !turns?.some(turn => hasErrorItem(turn, failure.error))) {
    result = [...result, { key: 'terminal:failed', stable: false, item: { type: 'terminal', status: 'failed',
      text: failure.source === 'compaction' ? `${compactionText.failed}：${failure.error.message}` : failure.error.message } }]
  }
  const asking = question ? result.findIndex(row => row.item.type === 'tool' && row.item.id === question.itemId) : -1
  if (question && asking >= 0) {
    if (result === rows) result = [...result]
    result[asking] = { key: `question:${question.itemId}`, stable: false, item: { type: 'question', request: question } }
  }
  if (runtime.pendingMessages.length === 0) return groupActivityRuns(result)
  const savedMessages = new Set<string>()
  for (const row of rows) {
    if (row.item.type === 'message' && row.item.role === 'user') savedMessages.add(row.item.id)
  }
  if (result === rows) result = rows.slice()
  for (const message of runtime.pendingMessages) {
    if (savedMessages.has(message.itemId)) continue
    result.push({ key: `user:${message.itemId}`, stable: false,
      item: {
        id: message.itemId,
        type: 'message',
        role: 'user',
        status: 'completed',
        text: message.text,
        images: message.images,
        files: message.files,
        annotations: message.annotations,
        skills: message.skills,
      } })
  }
  return groupActivityRuns(result)
}

function isActivityItem(item: TimelineContent): item is ActivityRowItem {
  return item.type === 'thinking'
    || item.type === 'tool'
    || item.type === 'compaction'
    || item.type === 'compaction_result'
    || item.type === 'typing'
    || item.type === 'terminal'
}

function groupActivityRuns(rows: RawTimelineRow[]): TimelineRow[] {
  const grouped: TimelineRow[] = []
  for (let start = 0; start < rows.length;) {
    const first = rows[start]
    if (first === undefined) break
    if (!isActivityItem(first.item)) {
      grouped.push(first as TimelineRow)
      start++
      continue
    }

    let end = start + 1
    let stable = first.stable
    while (end < rows.length) {
      const candidate = rows[end]
      if (candidate === undefined || !isActivityItem(candidate.item)) break
      if (!candidate.stable) stable = false
      end++
    }
    const len = end - start
    const cached = groupedRowCache.get(first)
    if (cached !== undefined && cached.sources.length === len) {
      let matched = true
      for (let i = 0; i < len; i += 1) {
        if (cached.sources[i] !== rows[start + i]) { matched = false; break }
      }
      if (matched) {
        grouped.push(cached.row)
        start = end
        continue
      }
    }

    const sources = rows.slice(start, end)
    const groupRows: ActivityGroup['rows'] = []
    for (const src of sources) groupRows.push({ key: src.key, item: src.item as ActivityRowItem })
    const row: TimelineRow = {
      key: `activity:${first.key}`,
      stable,
      item: { type: 'activity_group', rows: groupRows },
    }
    groupedRowCache.set(first, { sources, row })
    grouped.push(row)
    start = end
  }
  return grouped
}

function hasModelStats(stats: SessionModelUsage | null | undefined): stats is SessionModelUsage {
  return stats != null && (stats.ttftRequests > 0 || stats.decodeMs > 0 || stats.tokens !== null)
}

export interface SessionMetricItem {
  key: 'ttft' | 'tps' | 'tokens' | 'cache'
  shortLabel: string
  value: string
  title: string
}

export function sessionMetricsItems(stats: SessionModelUsage | null | undefined): SessionMetricItem[] {
  if (!hasModelStats(stats)) return []
  const items: SessionMetricItem[] = []
  if (stats.ttftRequests > 0) {
    items.push({
      key: 'ttft',
      shortLabel: '首',
      value: `${(stats.ttftMs / stats.ttftRequests / 1000).toFixed(1)}s`,
      title: '平均首 token 时间',
    })
  }
  if (stats.decodeMs > 0) {
    items.push({
      key: 'tps',
      shortLabel: '速',
      value: `${Math.round(stats.decodeTokens * 1000 / stats.decodeMs)}/s`,
      title: '平均输出速度 (tok/s)',
    })
  }
  if (stats.tokens !== null) {
    items.push({
      key: 'tokens',
      shortLabel: '量',
      value: formatTokenCount(stats.tokens.totalTokens).toLowerCase(),
      title: '会话总 token 用量',
    })
    if (stats.tokens.cachedInputTokens !== null && stats.tokens.inputTokens > 0) {
      items.push({
        key: 'cache',
        shortLabel: '缓',
        value: `${Math.floor(stats.tokens.cachedInputTokens / stats.tokens.inputTokens * 100)}%`,
        title: '缓存命中率',
      })
    }
  }
  return items
}

function turnRows(turn: ThreadTurn, failureFromRuntime: boolean): RawTimelineRow[] {
  const sourceItems = turn.items
  const items: HistoryItem[] = []
  const turnEdits: TurnFileEdit[] = []
  const collectEdits = turn.status !== 'running'
  let prevRawType: HistoryItem['type'] | undefined
  for (const item of sourceItems) {
    if (collectEdits && item.type === 'tool') {
      const edit = extractToolEdit(item)
      if (edit !== null) turnEdits.push(edit)
    }
    if (item.type === 'thinking' && prevRawType === 'thinking') {
      const previous = items.at(-1)
      if (previous?.type === 'thinking') {
        const text = previous.text && item.text ? `${previous.text}\n\n${item.text}` : (previous.text || item.text)
        items[items.length - 1] = { ...previous, status: item.status, text }
      }
      prevRawType = 'thinking'
      continue
    }
    prevRawType = item.type
    if (
      item.type === 'message'
      && item.role === 'assistant'
      && item.text.trim() === ''
      && !item.images?.length
      && !item.files?.length
      && item.status !== 'failed'
    ) {
      continue
    }
    items.push(item)
  }

  let lastStepIndex = -1
  let working = false
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i]
    if (item === undefined) continue
    if (item.type !== 'compaction' && item.type !== 'compaction_result') lastStepIndex = i
    if ('status' in item && (item.status === 'running' || item.status === 'pending')) {
      working = true
    }
  }
  const hasTurnChanges = turnEdits.length > 0
  const lastStep = lastStepIndex >= 0 ? items[lastStepIndex] : undefined
  const lastAssistant = lastStep?.type === 'message' && lastStep.role === 'assistant' ? lastStep : undefined
  const turnStats = hasModelStats(lastAssistant?.stats)
    ? lastAssistant.stats
    : hasModelStats(turn.stats)
      ? turn.stats
      : undefined
  const keepAssistantEndTimeInline = !hasTurnChanges && Boolean(lastAssistant?.at)
  const trailingAt = lastAssistant?.at ?? turn.finishedAt
  const hasTrailingEndTime = turn.status !== 'running'
    && !keepAssistantEndTimeInline
    && trailingAt !== undefined
    && (turnStats !== undefined || hasTurnChanges || lastAssistant !== undefined)
  const terminalAt = keepAssistantEndTimeInline || hasTrailingEndTime ? undefined : turn.finishedAt
  const lastItemIndex = items.length - 1
  const result: RawTimelineRow[] = []
  const trailingCompactions: RawTimelineRow[] = []
  for (let i = 0; i < items.length; i += 1) {
    const raw = items[i]
    if (raw === undefined) continue
    const item = raw.type === 'thinking' && raw.status === 'running' && i < lastItemIndex
      ? { ...raw, status: 'completed' as const }
      : raw
    const stripEndTime = i < lastStepIndex || hasTurnChanges
    const row: RawTimelineRow = {
      key: item.type === 'compaction' || item.type === 'compaction_result'
        ? `compaction:${item.id}`
        : item.type === 'message' && item.role === 'user'
          ? `user:${item.id}`
          : `content:${turn.turnId}:${item.id}`,
      stable: !('status' in item) || item.status !== 'running' || item.type === 'tool',
      item: item.type === 'message'
        && item.role === 'assistant'
        && (item.stats !== undefined || (stripEndTime && item.at !== undefined))
        ? { ...item, stats: undefined, at: stripEndTime ? undefined : item.at } : item,
    }
    if (i > lastStepIndex) trailingCompactions.push(row)
    else result.push(row)
  }
  const pushInterruptedTerminal = turn.status === 'interrupted'
  const pushFailedTerminal = turn.status === 'failed' && !hasErrorItem(turn, turn.error) && (turn.error || !failureFromRuntime)
  if (turn.status === 'running' && !working) result.push({ key: `content:${turn.turnId}:typing`, stable: false, item: { type: 'typing' } })
  if (pushInterruptedTerminal) result.push({
    key: `content:${turn.turnId}:terminal`, stable: true,
    item: { type: 'terminal', status: 'interrupted', text: '已中断', at: terminalAt },
  })
  if (pushFailedTerminal) {
    result.push({ key: `content:${turn.turnId}:terminal`, stable: true,
      item: { type: 'terminal', status: 'failed', text: turn.error?.message ?? '执行失败', at: terminalAt } })
  }
  if (hasTurnChanges) {
    result.push({
      key: `content:${turn.turnId}:changes`, stable: true,
      item: { type: 'turn_changes', edits: turnEdits },
    })
  }
  if (hasTrailingEndTime && trailingAt !== undefined) {
    result.push({
      key: `content:${turn.turnId}:stats`, stable: true,
      item: { type: 'stats', at: trailingAt },
    })
  }
  for (const row of trailingCompactions) result.push(row)
  return result
}

function extractToolEdit(item: ToolItem): TurnFileEdit | null {
  if (getToolSpec(item.name)?.diffOutput !== true) return null
  if (item.status !== 'completed' || item.result?.isError) return null
  const args = item.args
  const rawPath = typeof args === 'object' && args !== null && !Array.isArray(args) && typeof args.path === 'string'
    ? args.path.trim()
    : ''
  if (!rawPath) return null
  const stats = item.result?.diffStats
  const added = stats?.added ?? 0
  const deleted = stats?.deleted ?? 0
  const created = item.result?.fileCreated === true
  return created || added !== 0 || deleted !== 0 ? { path: rawPath, added, deleted, created } : null
}

export function formatTurnDuration(milliseconds: number): string {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000))
  return seconds < 60 ? `${seconds}s` : seconds < 3600 ? `${Math.floor(seconds / 60)}m${seconds % 60}s` : `${Math.floor(seconds / 3600)}h${Math.floor(seconds % 3600 / 60)}m`
}

export function compactionResultText(item: Extract<HistoryItem, { type: 'compaction_result' }>): string {
  return item.message ?? (
    item.status === 'running' ? compactionText.running
      : item.status === 'completed' ? compactionText.unchanged
        : item.status === 'interrupted' || item.status === 'stopped' ? compactionText.unfinished
          : compactionText.failed
  )
}

export function formatClock(value: string, includeDate = false): string {
  const date = new Date(value)
  const clock = clockFormatter.format(date)
  if (!includeDate) return clock
  const now = new Date()
  const sameDay = date.getFullYear() === now.getFullYear()
    && date.getMonth() === now.getMonth()
    && date.getDate() === now.getDate()
  return sameDay ? clock : `${date.getMonth() + 1}/${date.getDate()} ${clock}`
}

export function toolDisplay(item: ToolItem, tasks: VisibleBackgroundTask[] = []) {
  const tracksLiveTasks = toolTracksLiveTasks(item.name)
  const hasTaskAction = tracksLiveTasks
    && typeof item.args === 'object'
    && item.args !== null
    && Boolean((item.args as Record<string, unknown>).task_action)
  const id = tracksLiveTasks && !hasTaskAction ? item.result?.backgroundTaskId ?? null : null
  const task = id ? tasks.find(task => task.taskId === id) : undefined
  const status: ToolStatus = task ? task.state.status === 'running' ? 'running'
    : task.state.status === 'stopped' || task.state.status === 'interrupted' ? 'interrupted'
    : task.state.status === 'failed' || (task.state.status === 'exited' && task.state.exitCode !== 0) ? 'failed' : 'completed' : item.status
  const shown = task ? { ...item, result: {
    output: task.state.status === 'failed' ? [task.output, task.state.message].filter(Boolean).join('\n') : task.output,
    isError: status === 'failed',
    durationMs: 'durationMs' in task.state ? task.state.durationMs : undefined,
  } } : item
  return { status, shown }
}

export type ActivityIconKind = 'terminal' | 'file' | 'edit' | 'search' | 'question' | 'thinking' | 'steps'

function summarizeCompletedActions(rows: ActivityGroup['rows'], stepCount: number): { label: string; icon: ActivityIconKind } {
  const counts: Record<ToolActivityCategory, number> = {
    ask: 0,
    edit: 0,
    read: 0,
    bash: 0,
    web: 0,
    other: 0,
  }
  let thinkingCount = 0
  for (const { item } of rows) {
    if (item.type === 'thinking') {
      thinkingCount += 1
    } else if (item.type === 'tool') {
      const category = getToolSpec(item.name)?.activityCategory ?? 'other'
      counts[category] += 1
    }
  }
  const parts: string[] = []
  let icon: ActivityIconKind = 'steps'
  if (counts.ask > 0) {
    parts.push('已询问问题')
    icon = 'question'
  }
  if (counts.edit > 0) {
    parts.push(parts.length === 0 ? '已编辑文件' : '编辑了文件')
    if (icon === 'steps') icon = 'edit'
  }
  if (counts.read > 0) {
    parts.push(parts.length === 0 ? '已读取文件' : '读取了文件')
    if (icon === 'steps') icon = 'file'
  }
  if (counts.bash > 0) {
    parts.push(parts.length === 0 ? '已运行命令' : '运行了命令')
    if (icon === 'steps') icon = 'terminal'
  }
  if (counts.web > 0) {
    parts.push(parts.length === 0 ? '已检索网页' : '检索了网页')
    if (icon === 'steps') icon = 'search'
  }
  if (parts.length > 0) return { label: parts.slice(0, 3).join('、'), icon }
  if (thinkingCount > 0 && stepCount === thinkingCount) return { label: '已思考', icon: 'thinking' }
  return { label: stepCount > 1 ? `已执行 ${stepCount} 个步骤` : '已完成', icon: 'steps' }
}

export function summarizeActivity(rows: ActivityGroup['rows'], tasks: VisibleBackgroundTask[] | undefined) {
  let stepCount = 0
  let hasFailedTool = false
  let runningKind: ActivityRowItem['type'] | null = null
  let hasTyping = false
  let turnFailed = false
  let hasInterrupted = false
  let hasCompleted = false
  let terminalText: string | null = null
  for (const { item } of rows) {
    if (item.type === 'typing') {
      hasTyping = true
      continue
    }
    if (item.type === 'terminal') {
      if (item.status === 'failed') turnFailed = true
      else { hasInterrupted = true; terminalText = item.text }
      continue
    }
    stepCount += 1
    const status: ToolStatus = item.type === 'tool'
      ? toolDisplay(item, tasks).status
      : item.type === 'compaction'
        ? 'completed'
        : item.status === 'stopped'
          ? 'interrupted'
          : item.status
    if (status === 'running') runningKind = item.type
    else if (status === 'failed') {
      if (item.type === 'tool') hasFailedTool = true
      else turnFailed = true
    } else if (status === 'interrupted') hasInterrupted = true
    else if (status === 'completed') hasCompleted = true
  }
  const multi = stepCount > 1
  const status: ToolStatus = runningKind !== null || hasTyping ? 'running'
    : turnFailed || (!multi && hasFailedTool) ? 'failed'
    : terminalText !== null ? 'interrupted'
    : hasInterrupted ? 'interrupted'
    : hasCompleted || hasFailedTool ? 'completed'
    : 'pending'
  let label: string
  let icon: ActivityIconKind = 'steps'
  if (runningKind !== null) {
    if (runningKind === 'thinking') { label = '思考中'; icon = 'thinking' }
    else if (!multi && runningKind === 'compaction_result') label = compactionText.running
    else label = '执行中'
  } else if (hasTyping) {
    label = stepCount > 0 ? '处理中' : ''
  } else if (status === 'failed') {
    label = '执行失败'
  } else if (status === 'interrupted') {
    if (terminalText !== null) label = terminalText
    else if (!multi && rows[0]?.item.type === 'thinking') { label = '已思考'; icon = 'thinking' }
    else if (!multi && rows[0]?.item.type === 'compaction_result') label = compactionText.unfinished
    else ({ label, icon } = summarizeCompletedActions(rows, stepCount))
  } else if (status === 'completed') {
    if (!multi && rows[0]?.item.type === 'thinking') {
      label = '已思考'
      icon = 'thinking'
    } else {
      ({ label, icon } = summarizeCompletedActions(rows, stepCount))
    }
  } else {
    label = '等待执行'
  }
  return { status, label, stepCount, icon }
}
