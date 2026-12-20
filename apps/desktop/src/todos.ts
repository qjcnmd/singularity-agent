import type { BuiltinToolName, HistoryItem, ThreadTurn } from './protocol'

const TODO_TOOL = 'todo' satisfies BuiltinToolName
type TodoToolItem = Extract<HistoryItem, { type: 'tool' }>

type TodoStatus = 'pending' | 'in_progress' | 'completed'

export function findLatestTurnItem<T>(
  facts: readonly ThreadTurn[] | undefined,
  pick: (item: HistoryItem) => T | null | undefined,
): T | undefined {
  if (!facts) return undefined
  for (let t = facts.length - 1; t >= 0; t -= 1) {
    const items = facts[t]?.items
    if (!items) continue
    for (let i = items.length - 1; i >= 0; i -= 1) {
      const item = items[i]
      if (item === undefined) continue
      const hit = pick(item)
      if (hit !== null && hit !== undefined) return hit
    }
  }
  return undefined
}

export const TODO_STATUS_LABELS: Record<TodoStatus, string> = {
  completed: '已完成',
  in_progress: '进行中',
  pending: '待办',
}

export interface TodoItem {
  content: string
  status: TodoStatus
}

function isTodoStatus(value: unknown): value is TodoStatus {
  return value === 'pending' || value === 'in_progress' || value === 'completed'
}

export function parseTodos(args: unknown): TodoItem[] | null {
  if (typeof args !== 'object' || args === null || Array.isArray(args)) return null
  const raw = (args as Record<string, unknown>).todos
  if (!Array.isArray(raw)) return null
  const items: TodoItem[] = []
  for (const entry of raw) {
    if (typeof entry !== 'object' || entry === null || Array.isArray(entry)) return null
    const { content, status } = entry as Record<string, unknown>
    if (typeof content !== 'string' || !isTodoStatus(status)) return null
    const text = content.trim()
    if (text) items.push({ content: text, status })
  }
  return items
}

export function latestTodoSnapshot(facts: ThreadTurn[] | undefined): { item: TodoToolItem; todos: TodoItem[] } | null {
  return findLatestTurnItem(facts, item => {
    if (item.type !== 'tool' || item.name !== TODO_TOOL || item.status !== 'completed' || item.result?.isError) return null
    const todos = parseTodos(item.args)
    return todos !== null ? { item, todos } : null
  }) ?? null
}

export function latestTodos(facts: ThreadTurn[] | undefined): TodoItem[] {
  return latestTodoSnapshot(facts)?.todos ?? []
}

export function todoProgress(todos: TodoItem[]): { done: number; total: number } {
  let done = 0
  for (const item of todos) if (item.status === 'completed') done++
  return { done, total: todos.length }
}

export function todoSummary(todos: TodoItem[]): string {
  if (todos.length === 0) return '已清空'
  const { done, total } = todoProgress(todos)
  const active = todos.find(item => item.status === 'in_progress')
  return active ? `${done}/${total} · ${active.content}` : `${done}/${total}`
}
