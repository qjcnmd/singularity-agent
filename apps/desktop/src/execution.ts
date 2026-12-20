import type { HistoryItem, SessionReadResult, SessionRuntime, ThreadSummary, ThreadTurn, TurnErrorDetail, TurnEventEnvelope, TurnStatus } from './protocol'

export interface SessionView {
  summary: ThreadSummary
  runtime: SessionRuntime
  facts: ThreadTurn[]
  context: SessionReadResult['context']
}
export function hasErrorItem(turn: ThreadTurn, error: TurnErrorDetail | null | undefined): boolean {
  return error?.itemId !== undefined && turn.items.some(item => item.id === error.itemId && 'status' in item && item.status === 'failed')
}
function replaceAt(turn: ThreadTurn, index: number, item: HistoryItem): ThreadTurn {
  const items = turn.items.slice()
  if (index < 0) items.push(item)
  else items[index] = item
  return { ...turn, items }
}

function upsert(turn: ThreadTurn, item: HistoryItem): ThreadTurn {
  return replaceAt(turn, turn.items.findLastIndex(previous => previous.id === item.id), item)
}

export function readExecution(source: SessionReadResult): SessionView {
  return { summary: source.history.summary, runtime: source.runtime, facts: source.history.turns, context: source.context }
}

export function finishTurn(turn: ThreadTurn, status: TurnStatus): ThreadTurn {
  return {
    ...turn,
    status,
    items: turn.items.map(item => {
      if (!('status' in item) || (item.status !== 'running' && item.status !== 'pending')) return item
      if (item.type === 'tool') {
        return { ...item, status: status === 'failed' || status === 'stopped' ? 'interrupted' : status }
      }
      return { ...item, status }
    }),
  }
}

function replaceMessage(turn: ThreadTurn, messageId: string, completed: HistoryItem[] = []): ThreadTurn {
  const belongsToMessage = (item: HistoryItem) => item.id === messageId || item.id.startsWith(`${messageId}:`)
  const position = turn.items.findIndex(belongsToMessage)
  const items = turn.items.filter(item => !belongsToMessage(item))
  items.splice(position < 0 ? items.length : position, 0, ...completed)
  return { ...turn, items }
}

export function acceptExecutionEvent(facts: ThreadTurn[], event: TurnEventEnvelope): ThreadTurn[] {
  if (event.method === 'context/loaded' || event.method === 'context/invalidated') return facts
  const id = event.turnId ?? facts.at(-1)?.turnId
  if (id === undefined) return facts
  const index = facts.findLastIndex(turn => turn.turnId === id)
  if (event.method === 'turn/started' && index < 0) {
    return [...facts, { turnId: id, status: 'running', startedAt: event.params.startedAt, items: [] }]
  }
  let turn = index >= 0 ? facts[index] : undefined
  if (turn === undefined) return facts
  switch (event.method) {
    case 'turn/started': turn = { ...turn, status: 'running', startedAt: event.params.startedAt }; break
    case 'item/updated': turn = upsert(turn, event.params.item); break
    case 'item/textDelta': {
      const { itemId, thinking, delta } = event.params
      const itemIndex = turn.items.findLastIndex(item => item.id === itemId)
      const previous = itemIndex >= 0 ? turn.items[itemIndex] : undefined
      const text = (previous && 'text' in previous ? previous.text : '') + delta
      turn = replaceAt(turn, itemIndex, thinking
        ? { type: 'thinking', id: itemId, status: 'running', text }
        : { type: 'message', id: itemId, status: 'running', role: 'assistant', text })
      break
    }
    case 'message/discarded': turn = replaceMessage(turn, event.params.messageId); break
    case 'message/finished': turn = replaceMessage(turn, event.params.messageId, event.params.items); break
    case 'tool/output':
    case 'tool/finished': {
      const itemIndex = turn.items.findLastIndex(item => item.id === event.params.itemId)
      const tool = itemIndex >= 0 ? turn.items[itemIndex] : undefined
      if (tool?.type !== 'tool') break
      const result = event.method === 'tool/finished' ? event.params.result : { output: event.params.output, isError: false }
      turn = replaceAt(turn, itemIndex, { ...tool, result, status: event.method === 'tool/output' ? 'running' : result.isError ? 'failed' : 'completed' })
      break
    }
    case 'turn/error': turn = { ...finishTurn(turn, 'failed'), error: event.params.error, finishedAt: event.params.finishedAt, stats: event.params.stats }; break
    case 'turn/completed': turn = { ...finishTurn(turn, event.params.status), finishedAt: event.params.finishedAt, stats: event.params.stats }; break
    default: event satisfies never
  }
  const next = facts.slice()
  next[index] = turn
  return next
}
