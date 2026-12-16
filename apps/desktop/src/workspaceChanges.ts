import { useEffect, useState } from 'react'
import { appStore, useAppStore, type AppState } from './appStore'
import type { ChangedFile, SessionFileDiffResult } from './protocol'
import { normalizePath, workspaceKey } from './workspace'

const diffCache = new Map<string, SessionFileDiffResult>()
const diffInflight = new Map<string, Promise<SessionFileDiffResult>>()
const changedFilesCache = new Map<string, ChangedFile[]>()
const changedFilesInflight = new Map<string, Promise<ChangedFile[]>>()
const latestChangedFiles = new Map<string, ChangedFile[]>()
const changedFilesListeners = new Set<() => void>()

export function diffCacheKey(workspaceRoot: string, path: string, version: string): string {
  return `${workspaceKey(workspaceRoot)}\0${normalizePath(path)}\0${version}`
}

function changedFilesCacheKey(workspaceRoot: string, version: string): string {
  return `${workspaceKey(workspaceRoot)}\0${version}`
}

function setBounded<V>(cache: Map<string, V>, key: string, value: V, limit = 80): void {
  if (cache.size >= limit && !cache.has(key)) {
    const oldest = cache.keys().next().value
    if (oldest !== undefined) cache.delete(oldest)
  }
  cache.set(key, value)
}

export function getCachedChangedFiles(workspaceRoot: string, version: string): ChangedFile[] | undefined {
  return changedFilesCache.get(changedFilesCacheKey(workspaceRoot, version))
}

export function getLatestChangedFiles(workspaceRoot: string): ChangedFile[] | undefined {
  return latestChangedFiles.get(workspaceKey(workspaceRoot))
}

export function getCachedFileDiff(workspaceRoot: string, path: string, version: string): SessionFileDiffResult | undefined {
  return diffCache.get(diffCacheKey(workspaceRoot, path, version))
}

export function loadChangedFiles(workspaceRoot: string, force = false, version = ''): Promise<ChangedFile[]> {
  const wsKey = workspaceKey(workspaceRoot)
  const key = changedFilesCacheKey(workspaceRoot, version)
  if (!force) {
    const pending = changedFilesInflight.get(key)
    if (pending) return pending
  }
  const request = appStore.transport.rpc('session.changedFiles', { workspaceRoot }).then(
    files => {
      setBounded(changedFilesCache, key, files, 20)
      setBounded(latestChangedFiles, wsKey, files, 20)
      for (const listener of changedFilesListeners) listener()
      return files
    },
  ).finally(() => {
    if (changedFilesInflight.get(key) === request) changedFilesInflight.delete(key)
  })
  changedFilesInflight.set(key, request)
  return request
}

export function loadFileDiff(workspaceRoot: string, path: string, version: string, force = false): Promise<SessionFileDiffResult> {
  const key = diffCacheKey(workspaceRoot, path, version)
  if (!force) {
    const cached = diffCache.get(key)
    if (cached) return Promise.resolve(cached)
    const pending = diffInflight.get(key)
    if (pending) return pending
  }
  const request = appStore.transport.rpc('session.fileDiff', { workspaceRoot, path }).then(
    diff => {
      setBounded(diffCache, key, diff)
      return diff
    },
  ).finally(() => {
    if (diffInflight.get(key) === request) diffInflight.delete(key)
  })
  diffInflight.set(key, request)
  return request
}

const MUTATING_TOOLS = new Set(['edit', 'write', 'bash', 'mcp_call'])

export function workspaceChangedRefreshKey(state: Pick<AppState, 'bootstrap' | 'liveSessions' | 'session'>, cwd: string | null): string {
  if (!cwd) return ''
  const wsKey = workspaceKey(cwd)
  const sessions = state.bootstrap?.sessionsByWorkspace[wsKey] ?? []
  const sessionKeys = sessions.map(item => {
    const live = state.liveSessions[item.threadId]
    const tasks = live?.backgroundTasks.map(task => `${task.taskId}:${task.state.status}`).join(',') ?? ''
    return `${item.threadId}:${item.updatedAt}:${item.status ?? ''}:${live?.phase ?? ''}:${tasks}`
  }).join('|')
  const current = state.session && workspaceKey(state.session.summary.cwd) === wsKey ? state.session : null
  const lastTurn = current?.facts.at(-1)
  const completedTools = lastTurn?.items.reduce(
    (count, item) => count + (item.type === 'tool' && item.status === 'completed' && MUTATING_TOOLS.has(item.name) ? 1 : 0),
    0,
  ) ?? 0
  return `${sessionKeys}#${current?.summary.threadId ?? ''}:${current?.facts.length ?? ''}:${lastTurn?.status ?? ''}:${completedTools}`
}

export function useWorkspaceChangedFiles(cwd: string | null): ChangedFile[] | undefined {
  const state = useAppStore(['bootstrap', 'liveSessions', 'session'], (prev, next) => (
    workspaceChangedRefreshKey(prev, cwd) === workspaceChangedRefreshKey(next, cwd)
  ))
  const refreshKey = workspaceChangedRefreshKey(state, cwd)
  const wsKey = cwd ? workspaceKey(cwd) : null
  const [files, setFiles] = useState<ChangedFile[] | undefined>(() => (wsKey ? latestChangedFiles.get(wsKey) : undefined))

  useEffect(() => {
    if (!wsKey) return
    const sync = () => setFiles(latestChangedFiles.get(wsKey))
    changedFilesListeners.add(sync)
    return () => { changedFilesListeners.delete(sync) }
  }, [wsKey])

  useEffect(() => {
    if (!cwd || !wsKey) {
      setFiles(undefined)
      return
    }
    const cached = getCachedChangedFiles(cwd, refreshKey)
    if (cached) {
      setFiles(cached)
      return
    }
    setFiles(latestChangedFiles.get(wsKey))
    let active = true
    void (async () => {
      try {
        const next = await loadChangedFiles(cwd, false, refreshKey)
        if (active) setFiles(next)
      } catch {}
    })()
    return () => { active = false }
  }, [cwd, wsKey, refreshKey])

  return files
}

let routeRequestSeq = 0

export function routeWorkspaceFileOrDiff(
  cwd: string,
  relPath: string | null,
  rawPath: string,
  onOpenChanges: ((focusPath: string) => void) | undefined,
  onOpenFile: (path: string) => void,
): void {
  const requestSeq = ++routeRequestSeq
  if (relPath === null || !onOpenChanges) {
    onOpenFile(rawPath)
    return
  }
  const originWsKey = workspaceKey(cwd)
  const targetLower = normalizePath(relPath).toLowerCase()
  const route = (list: readonly ChangedFile[]) => {
    if (list.some(item => normalizePath(item.path).toLowerCase() === targetLower)) {
      onOpenChanges(relPath)
    } else {
      onOpenFile(rawPath)
    }
  }
  const version = workspaceChangedRefreshKey(appStore.getSnapshot(), cwd)
  const cached = getCachedChangedFiles(cwd, version)
  if (cached !== undefined) {
    route(cached)
    return
  }
  const canApplyAsync = () => {
    if (requestSeq !== routeRequestSeq) return false
    const current = appStore.getSnapshot()
    if (current.settingsOpen) return false
    const selectedWsKey = current.selectedWorkspaceRoot !== null ? workspaceKey(current.selectedWorkspaceRoot) : null
    return selectedWsKey === originWsKey
  }
  void loadChangedFiles(cwd, false, version).then(
    list => { if (canApplyAsync()) route(list) },
    () => { if (canApplyAsync()) onOpenFile(rawPath) },
  )
}
