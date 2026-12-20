import { useEffect, useState } from 'react'
import { appStore, useAppStore, type AppState } from './appStore'
import type { ChangedFile, SessionFileDiffResult } from './protocol'
import { MUTATING_TOOLS } from './toolCatalog'
import { normalizePath, workspaceKey } from './workspace'

const diffCache = new Map<string, SessionFileDiffResult>()
const diffInflight = new Map<string, Promise<SessionFileDiffResult>>()
const changedFilesCache = new Map<string, ChangedFile[]>()
const changedFilesInflight = new Map<string, Promise<ChangedFile[]>>()
const latestChangedFiles = new Map<string, ChangedFile[]>()
const latestChangedFilesSeq = new Map<string, number>()
const changedFilesListeners = new Set<() => void>()
let nextChangedFilesSeq = 0
let clearedAllSeq = 0

function deleteByPrefix<V>(map: Map<string, V>, prefix: string): void {
  for (const key of map.keys()) {
    if (key.startsWith(prefix)) map.delete(key)
  }
}

export function clearWorkspaceCache(workspaceRoot?: string): void {
  const clearSeq = ++nextChangedFilesSeq
  if (workspaceRoot === undefined) {
    clearedAllSeq = clearSeq
    diffCache.clear()
    diffInflight.clear()
    changedFilesCache.clear()
    changedFilesInflight.clear()
    latestChangedFiles.clear()
    latestChangedFilesSeq.clear()
  } else {
    const wsKey = workspaceKey(workspaceRoot)
    const prefix = `${wsKey}\0`
    deleteByPrefix(diffCache, prefix)
    deleteByPrefix(diffInflight, prefix)
    deleteByPrefix(changedFilesCache, prefix)
    deleteByPrefix(changedFilesInflight, prefix)
    latestChangedFiles.delete(wsKey)
    latestChangedFilesSeq.set(wsKey, clearSeq)
  }
  for (const listener of changedFilesListeners) listener()
}

export function subscribeChangedFiles(listener: () => void): () => void {
  changedFilesListeners.add(listener)
  return () => changedFilesListeners.delete(listener)
}

appStore.onCacheInvalidate(clearWorkspaceCache)

function diffCacheKey(workspaceRoot: string, path: string, version: string): string {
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

export function loadChangedFiles(
  workspaceRoot: string,
  force = false,
  version = '',
  fetcher?: (workspaceRoot: string) => Promise<ChangedFile[]>,
): Promise<ChangedFile[]> {
  const wsKey = workspaceKey(workspaceRoot)
  const key = changedFilesCacheKey(workspaceRoot, version)
  if (!force) {
    const pending = changedFilesInflight.get(key)
    if (pending) return pending
  }
  const seq = ++nextChangedFilesSeq
  const load = fetcher ?? ((root: string) => appStore.transport.rpc('session.changedFiles', { workspaceRoot: root }))
  const request = load(workspaceRoot).then(
    files => {
      const floor = Math.max(clearedAllSeq, latestChangedFilesSeq.get(wsKey) ?? 0)
      if (seq <= floor) {
        return latestChangedFiles.get(wsKey) ?? files
      }
      latestChangedFilesSeq.set(wsKey, seq)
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
  const wsKey = workspaceKey(workspaceRoot)
  const key = diffCacheKey(workspaceRoot, path, version)
  if (!force) {
    const cached = diffCache.get(key)
    if (cached) return Promise.resolve(cached)
    const pending = diffInflight.get(key)
    if (pending) return pending
  }
  const seq = ++nextChangedFilesSeq
  const request = appStore.transport.rpc('session.fileDiff', { workspaceRoot, path }).then(
    diff => {
      const floor = Math.max(clearedAllSeq, latestChangedFilesSeq.get(wsKey) ?? 0)
      if (seq > floor) setBounded(diffCache, key, diff)
      return diff
    },
  ).finally(() => {
    if (diffInflight.get(key) === request) diffInflight.delete(key)
  })
  diffInflight.set(key, request)
  return request
}

export function workspaceChangedRefreshKey(state: Pick<AppState, 'bootstrap' | 'liveSessions' | 'session'>, cwd: string | null): string {
  if (!cwd) return ''
  const wsKey = workspaceKey(cwd)
  const sessions = state.bootstrap?.sessionsByWorkspace[wsKey]
  let sessionKeys = ''
  if (sessions) {
    for (let i = 0; i < sessions.length; i += 1) {
      const item = sessions[i]
      if (!item) continue
      const live = state.liveSessions[item.threadId]
      let tasks = ''
      if (live && live.backgroundTasks.length > 0) {
        for (let j = 0; j < live.backgroundTasks.length; j += 1) {
          const task = live.backgroundTasks[j]
          if (!task) continue
          tasks += j === 0 ? `${task.taskId}:${task.state.status}` : `,${task.taskId}:${task.state.status}`
        }
      }
      const part = `${item.threadId}:${item.updatedAt}:${item.status ?? ''}:${live?.phase ?? ''}:${tasks}`
      sessionKeys += i === 0 ? part : `|${part}`
    }
  }
  const current = state.session && workspaceKey(state.session.summary.cwd) === wsKey ? state.session : null
  const lastTurn = current?.facts.at(-1)
  let completedTools = 0
  if (lastTurn) {
    for (const item of lastTurn.items) {
      if (item.type === 'tool' && item.status === 'completed' && MUTATING_TOOLS.has(item.name)) {
        completedTools += 1
      }
    }
  }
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
    return subscribeChangedFiles(() => setFiles(latestChangedFiles.get(wsKey)))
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
