import type { BuiltinToolName, HistoryItem, ThreadTurn } from './protocol'

const TODO_TOOL = 'todo' satisfies BuiltinToolName
type TodoToolItem = Extract<HistoryItem, { type: 'tool' }>

type TodoStatus = 'pending' | 'in_progress' | 'completed'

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
  if (!facts) return null
  for (let turnIndex = facts.length - 1; turnIndex >= 0; turnIndex--) {
    const turn = facts[turnIndex]
    if (!turn) continue
    const items = turn.items
    for (let itemIndex = items.length - 1; itemIndex >= 0; itemIndex--) {
      const item = items[itemIndex]
      if (!item || item.type !== 'tool' || item.name !== TODO_TOOL || item.status !== 'completed' || item.result?.isError) continue
      const todos = parseTodos(item.args)
      if (todos !== null) return { item, todos }
    }
  }
  return null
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
