import { workspaceKey } from './workspace'
import { acceptExecutionEvent, finishTurn, readExecution, type SessionView } from './execution'
import type { SessionReadResult, SessionStartResult, SessionRuntime, StreamEnvelope, AppBootstrap, TurnEventEnvelope, ThreadSummary, ModelCatalogResult } from './protocol'

export type LiveSessionState = Pick<SessionRuntime, 'phase' | 'failure'> & {
  backgroundTasks: SessionReadResult['backgroundTasks']
  revision: number
}
export type TextDeltaFrame = Extract<StreamEnvelope, { type: 'turn_event' }> & {
  payload: Extract<Extract<StreamEnvelope, { type: 'turn_event' }>['payload'], { method: 'item/textDelta' }>
}
type LiveSessionUpdate = Pick<LiveSessionState, 'phase' | 'failure'> & Partial<SessionRuntime> & Partial<Pick<LiveSessionState, 'backgroundTasks'>>

export function coalesceTextDelta(
  state: Pick<SyncState, 'revision' | 'liveSessions'>,
  pending: TextDeltaFrame | null,
  frame: TextDeltaFrame,
): { action: 'drop' | 'merge' | 'replace' | 'passthrough'; next: TextDeltaFrame | null } {
  const baseRevision = Math.max(
    pending?.revision ?? 0,
    state.revision,
    state.liveSessions[frame.sessionId]?.revision ?? 0,
  )
  if (frame.revision <= baseRevision) return { action: 'drop', next: pending }
  const payload = frame.payload
  if (state.liveSessions[frame.sessionId]?.phase !== payload.phase) {
    return { action: 'passthrough', next: null }
  }
  if (pending !== null
    && pending.sessionId === frame.sessionId
    && pending.payload.turnId === payload.turnId
    && pending.payload.phase === payload.phase
    && pending.payload.params.itemId === payload.params.itemId
    && pending.payload.params.thinking === payload.params.thinking) {
    return {
      action: 'merge',
      next: {
        ...frame,
        payload: {
          ...payload,
          params: { ...payload.params, delta: pending.payload.params.delta + payload.params.delta },
        },
      },
    }
  }
  return { action: 'replace', next: { ...frame, payload } }
}

export interface SyncState {
  revision: number
  bootstrap: AppBootstrap | null
  session: SessionView | null
  liveSessions: Record<string, LiveSessionState>
  modelCatalogRevision: number
  summaryRevisions: Record<string, number>
}

export const initialSyncState = (): SyncState => ({
  revision: 0, bootstrap: null, session: null, liveSessions: {}, modelCatalogRevision: 0, summaryRevisions: {},
})

function acceptLiveSession(state: SyncState, sessionId: string, incoming: LiveSessionUpdate, revision: number, event?: TurnEventEnvelope): SyncState {
  const previous = state.liveSessions[sessionId]
  if (previous && revision <= previous.revision) return state
  const selected = state.session?.summary.threadId === sessionId ? state.session : null
  const { backgroundTasks = previous?.backgroundTasks ?? [], ...update } = incoming
  const lifecycle: LiveSessionState = { revision, phase: update.phase, failure: update.failure, backgroundTasks }
  const liveSessions = { ...state.liveSessions, [sessionId]: lifecycle }
  if (selected === null) {
    return { ...state, liveSessions }
  }
  const runtime: SessionRuntime = { ...selected.runtime, ...update }
  const context = event?.method === 'context/loaded'
    ? event.params.context
    : event?.method === 'context/invalidated'
      ? null
      : selected.context
  const session = {
    ...selected,
    runtime,
    context,
  }
  return {
    ...state,
    liveSessions,
    session: event ? { ...session, facts: acceptExecutionEvent(session.facts, event) } : session,
  }
}

function acceptBootstrap(state: SyncState, bootstrap: AppBootstrap): SyncState {
  if (state.bootstrap !== null && bootstrap.revision < state.bootstrap.revision) return state
  const preservedCatalog = state.bootstrap !== null && state.modelCatalogRevision > bootstrap.revision
    ? state.bootstrap.modelCatalog
    : null
  const modelCatalogRevision = preservedCatalog !== null ? state.modelCatalogRevision : bootstrap.revision

  let sessionsByWorkspace = bootstrap.sessionsByWorkspace
  const nextSummaryRevisions: Record<string, number> = {}
  if (state.bootstrap !== null) {
    let patchedWorkspaces: Record<string, ThreadSummary[]> | null = null
    for (const [wsKey, incomingList] of Object.entries(bootstrap.sessionsByWorkspace)) {
      const prevList = state.bootstrap.sessionsByWorkspace[wsKey]
      if (!prevList || prevList.length === 0) continue
      const byId = new Map<string, ThreadSummary>()
      for (const item of incomingList) byId.set(item.threadId, item)
      let changed = false
      for (const prevItem of prevList) {
        const prevRev = state.summaryRevisions[prevItem.threadId]
        if (prevRev !== undefined && prevRev > bootstrap.revision) {
          byId.set(prevItem.threadId, prevItem)
          nextSummaryRevisions[prevItem.threadId] = prevRev
          changed = true
        }
      }
      if (changed) {
        patchedWorkspaces ??= { ...bootstrap.sessionsByWorkspace }
        patchedWorkspaces[wsKey] = sortSessions([...byId.values()])
      }
    }
    if (patchedWorkspaces !== null) sessionsByWorkspace = patchedWorkspaces
  }

  const mergedBootstrap: AppBootstrap = preservedCatalog !== null || sessionsByWorkspace !== bootstrap.sessionsByWorkspace
    ? {
      ...bootstrap,
      modelCatalog: preservedCatalog ?? bootstrap.modelCatalog,
      sessionsByWorkspace,
    }
    : bootstrap
  let summary: ThreadSummary | undefined
  const targetId = state.session?.summary.threadId
  if (targetId !== undefined) {
    for (const key in mergedBootstrap.sessionsByWorkspace) {
      const list = mergedBootstrap.sessionsByWorkspace[key]
      if (!list) continue
      const match = list.find(item => item.threadId === targetId)
      if (match) { summary = match; break }
    }
  }
  return {
    ...state,
    bootstrap: mergedBootstrap,
    modelCatalogRevision,
    summaryRevisions: nextSummaryRevisions,
    session: state.session && summary ? { ...state.session, summary } : state.session,
  }
}

export function acceptModelCatalog(state: SyncState, result: ModelCatalogResult): SyncState {
  if (!state.bootstrap || result.revision < state.bootstrap.revision || result.revision < state.modelCatalogRevision) return state
  return {
    ...state,
    modelCatalogRevision: result.revision,
    bootstrap: { ...state.bootstrap, modelCatalog: result.catalog },
  }
}

function sortSessions(sessions: ThreadSummary[]): ThreadSummary[] {
  return sessions.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || a.threadId.localeCompare(b.threadId))
}

function acceptSummary(state: SyncState, summary: ThreadSummary, revision: number): SyncState {
  const bootstrap = state.bootstrap
  if (!bootstrap || revision <= bootstrap.revision) return state
  const prevRev = state.summaryRevisions[summary.threadId]
  if (prevRev !== undefined && revision < prevRev) return state
  const workspaceRoot = workspaceKey(summary.cwd)
  if (!(workspaceRoot in bootstrap.sessionsByWorkspace)) return state
  const sessions = bootstrap.sessionsByWorkspace[workspaceRoot] ?? []
  const nextSessions: ThreadSummary[] = [summary]
  for (const item of sessions) {
    if (item.threadId !== summary.threadId) nextSessions.push(item)
  }
  return {
    ...state,
    summaryRevisions: { ...state.summaryRevisions, [summary.threadId]: revision },
    session: state.session?.summary.threadId === summary.threadId ? { ...state.session, summary } : state.session,
    bootstrap: {
      ...bootstrap,
      sessionsByWorkspace: {
        ...bootstrap.sessionsByWorkspace,
        [workspaceRoot]: sortSessions(nextSessions),
      },
    },
  }
}

export function acceptSessionStart(state: SyncState, started: SessionStartResult): SyncState {
  if (state.bootstrap && state.bootstrap.revision >= started.revision) return state
  const next = acceptLiveSession(state, started.summary.threadId, started.status, started.revision)
  return acceptSummary(next, started.summary, started.revision)
}

export function pruneStaleSelection(
  bootstrap: AppBootstrap,
  state: Pick<SyncState, 'liveSessions' | 'session'> & { selectedWorkspaceRoot: string | null; selectedSessionId: string | null },
) {
  const workspaces = new Set<string>()
  for (const workspace of bootstrap.workspaces) workspaces.add(workspaceKey(workspace.root))
  const sessions = new Set<string>()
  for (const key in bootstrap.sessionsByWorkspace) {
    const list = bootstrap.sessionsByWorkspace[key]
    if (!list) continue
    for (const item of list) sessions.add(item.threadId)
  }
  let liveDirty = false
  for (const id in state.liveSessions) {
    if (!sessions.has(id)) { liveDirty = true; break }
  }
  let liveSessions = state.liveSessions
  if (liveDirty) {
    liveSessions = {}
    for (const id in state.liveSessions) {
      const value = state.liveSessions[id]
      if (value !== undefined && sessions.has(id)) liveSessions[id] = value
    }
  }
  const session = state.session !== null && !sessions.has(state.session.summary.threadId) ? null : state.session
  const workspaceRemoved = state.selectedWorkspaceRoot !== null && !workspaces.has(state.selectedWorkspaceRoot)
  const sessionRemoved = state.selectedSessionId !== null && !sessions.has(state.selectedSessionId)
  const selectionDropped = workspaceRemoved || sessionRemoved
  return {
    liveSessions,
    session: selectionDropped ? null : session,
    selectionDropped,
    selectedWorkspaceRoot: workspaceRemoved ? null : state.selectedWorkspaceRoot,
    selectedSessionId: selectionDropped ? null : state.selectedSessionId,
  }
}

export function resetBaseline(bootstrap: AppBootstrap): SyncState {
  const liveSessions: SyncState['liveSessions'] = Object.fromEntries(
    Object.entries(bootstrap.sessionStates).map(([id, status]) => [
      id,
      { revision: 0, ...status, backgroundTasks: [] },
    ]),
  )
  return {
    revision: bootstrap.revision,
    bootstrap,
    session: null,
    liveSessions,
    modelCatalogRevision: bootstrap.revision,
    summaryRevisions: {},
  }
}

export function acceptSessionRead(state: SyncState, source: SessionReadResult): SyncState {
  const id = source.history.summary.threadId
  const previous = state.liveSessions[id]
  if (state.session !== null && source.revision < (previous?.revision ?? 0)) return state
  state = acceptSummary(state, source.history.summary, source.revision)
  const session = readExecution(source)
  return {
    ...state,
    session,
    liveSessions: {
      ...state.liveSessions,
      [id]: {
        phase: session.runtime.phase,
        failure: session.runtime.failure,
        backgroundTasks: source.backgroundTasks,
        revision: source.revision,
      },
    },
  }
}

export function reduceStream(state: SyncState, frame: Exclude<StreamEnvelope, { type: 'ready' }>): SyncState {
  if (frame.revision <= state.revision) return state
  const next = { ...state, revision: frame.revision }
  switch (frame.type) {
    case 'app_read_failed':
      return next
    case 'app_changed':
      return acceptBootstrap(next, frame.payload)
    case 'session_summary_changed':
      return acceptSummary(next, frame.summary, frame.revision)
    case 'session_changed':
      return acceptLiveSession(next, frame.sessionId, frame.payload, frame.revision)
    case 'turn_event': {
      const previous = state.liveSessions[frame.sessionId]
      return acceptLiveSession(next, frame.sessionId, {
        phase: frame.payload.phase,
        failure: previous?.failure ?? null,
      }, frame.revision, frame.payload)
    }
    case 'background_task_updated': {
      const previous = state.liveSessions[frame.sessionId]
      const tasks = previous?.backgroundTasks ?? []
      const task = frame.payload.task
      const backgroundTasks = tasks.some(value => value.taskId === task.taskId)
        ? tasks.map(value => value.taskId === task.taskId ? task : value) : [...tasks, task]
      return acceptLiveSession(next, frame.sessionId, {
        phase: frame.payload.phase,
        failure: previous?.failure ?? null, backgroundTasks,
      }, frame.revision)
    }
    case 'session_settled': {
      let accepted = acceptLiveSession(next, frame.sessionId, frame.payload, frame.revision)
      if (accepted === next) return next
      const session = accepted.session
      const turn = session?.facts.at(-1)
      if (frame.payload.failure?.source === 'turn' && session?.summary.threadId === frame.sessionId && turn?.status === 'running') {
        accepted = {
          ...accepted,
          session: {
            ...session,
            facts: [...session.facts.slice(0, -1), finishTurn(turn, 'failed')],
          },
        }
      }
      return acceptSummary(accepted, frame.summary, frame.revision)
    }
  }
}

export function reduceUnread(
  unread: ReadonlySet<string>,
  previous: SyncState['liveSessions'],
  next: SyncState['liveSessions'],
  selected: string | null,
): ReadonlySet<string> {
  let dirty = selected !== null && unread.has(selected)
  if (!dirty) {
    for (const id of unread) {
      const runtime = next[id]
      if (runtime === undefined || runtime.phase !== 'idle') { dirty = true; break }
    }
  }
  if (!dirty) {
    for (const id in next) {
      if (id === selected || unread.has(id)) continue
      const prev = previous[id]
      const current = next[id]
      if (current?.phase === 'idle' && prev !== undefined && prev.phase !== 'idle') { dirty = true; break }
    }
  }
  if (!dirty) return unread
  const result = new Set(unread)
  for (const id in next) {
    const runtime = next[id]
    if (runtime === undefined) continue
    const prev = previous[id]
    if (runtime.phase !== 'idle') result.delete(id)
    else if (prev !== undefined && prev.phase !== 'idle' && id !== selected) result.add(id)
  }
  for (const id of result) if (next[id] === undefined) result.delete(id)
  if (selected !== null) result.delete(selected)
  return result
}
