import { memo, useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { RotateCw, X } from 'lucide-react'
import { appStore, useAppStore, type AppState, type FileTab } from '../appStore'
import type { ChangedFile, SessionFileDiffResult, TextDocument } from '../protocol'
import { errorMessage } from '../rpcClient'
import { normalizePath, pathExtension, splitPathNameDir, workspaceKey } from '../workspace'
import { CodeView, MarkdownDocumentView } from './DocumentView'
import { preloadLanguages } from '../highlight'
import { Disclosure } from './Disclosure'
import { DiffCounts, EditDiff, FileChangeStats, prewarmDiffHighlight, sumDiffCounts } from './EditDiff'

type Loaded = { document?: TextDocument; changes?: ChangedFile[]; error?: string }

const diffCache = new Map<string, SessionFileDiffResult>()
const diffInflight = new Map<string, Promise<SessionFileDiffResult>>()
const changedFilesCache = new Map<string, ChangedFile[]>()
const changedFilesInflight = new Map<string, Promise<ChangedFile[]>>()
const latestChangedFiles = new Map<string, ChangedFile[]>()
const changedFilesListeners = new Set<() => void>()

function diffCacheKey(workspaceRoot: string, path: string, version: string): string {
  return `${workspaceRoot}\0${path}\0${version}`
}

function setBounded<V>(cache: Map<string, V>, key: string, value: V, limit = 80): void {
  if (cache.size >= limit && !cache.has(key)) {
    const oldest = cache.keys().next().value
    if (oldest !== undefined) cache.delete(oldest)
  }
  cache.set(key, value)
}

function loadChangedFiles(workspaceRoot: string, force = false, version = ''): Promise<ChangedFile[]> {
  const key = `${workspaceRoot}\0${version}`
  if (!force) {
    const pending = changedFilesInflight.get(key)
    if (pending) return pending
  }
  const request = appStore.transport.rpc('session.changedFiles', { workspaceRoot }).then(
    files => {
      setBounded(changedFilesCache, key, files, 20)
      setBounded(latestChangedFiles, workspaceKey(workspaceRoot), files, 20)
      for (const listener of changedFilesListeners) listener()
      return files
    },
  ).finally(() => {
    if (changedFilesInflight.get(key) === request) changedFilesInflight.delete(key)
  })
  changedFilesInflight.set(key, request)
  return request
}

function loadFileDiff(workspaceRoot: string, path: string, version: string, force = false): Promise<SessionFileDiffResult> {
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

const isMarkdown = (path: string) => ['md', 'markdown'].includes(pathExtension(path))
const MUTATING_TOOLS = new Set(['edit', 'write', 'bash', 'mcp_call'])

function workspaceChangedRefreshKey(state: Pick<AppState, 'bootstrap' | 'liveSessions' | 'session'>, cwd: string | null): string {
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
    const cached = changedFilesCache.get(`${cwd}\0${refreshKey}`)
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

function splitPathSegments(path: string): string[] {
  const normalized = normalizePath(path).replace(/\/+$/, '')
  return normalized.split('/').filter(Boolean)
}

function disambiguateWorkspaceLabel(cwd: string, allCwds: readonly string[]): string {
  const selfSegments = splitPathSegments(cwd)
  if (selfSegments.length === 0) return cwd
  const others = allCwds.filter(item => workspaceKey(item) !== workspaceKey(cwd)).map(splitPathSegments)
  for (let depth = 1; depth <= selfSegments.length; depth += 1) {
    const candidate = selfSegments.slice(-depth).join('/')
    const lower = candidate.toLowerCase()
    const collides = others.some(segments => segments.slice(-depth).join('/').toLowerCase() === lower)
    if (!collides) return candidate
  }
  return selfSegments.join('/')
}

export const FilePanel = memo(function FilePanel({ hiddenForDrawer = false, resizeHandle, onHidePanel }: {
  hiddenForDrawer?: boolean
  resizeHandle?: ReactNode
  onHidePanel?: () => void
}) {
  const hasActive = useAppStore(['fileTabs', 'activeFileTab'], (previous, next) => (
    (previous.activeFileTab !== null && previous.fileTabs.some(item => item.id === previous.activeFileTab))
    === (next.activeFileTab !== null && next.fileTabs.some(item => item.id === next.activeFileTab))
  ))
  const isOpen = hasActive.activeFileTab !== null && hasActive.fileTabs.some(item => item.id === hasActive.activeFileTab)
  useEffect(() => {
    if (!isOpen || hiddenForDrawer) return
    if (document.activeElement?.closest('.file-panel-shell')) return
    const raf = requestAnimationFrame(() => {
      if (document.activeElement?.closest('.file-panel-shell')) return
      document.querySelector<HTMLElement>('.file-panel [role="tab"][aria-selected="true"], .file-panel button:not(:disabled)')?.focus({ preventScroll: true })
    })
    return () => cancelAnimationFrame(raf)
    // Only recover focus on first lazy mount when app.tsx's rAF fired before the chunk loaded.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])
  if (!isOpen) return <div className="file-panel-shell is-collapsed" aria-hidden="true" inert />
  return (
    <div
      className={`file-panel-shell${hiddenForDrawer ? ' is-drawer-hidden' : ''}`}
      aria-hidden={hiddenForDrawer}
      inert={hiddenForDrawer}
    >
      {resizeHandle}
      <FilePanelContent onHidePanel={onHidePanel} />
    </div>
  )
})

const FilePanelContent = memo(function FilePanelContent({ onHidePanel }: { onHidePanel?: () => void }) {
  const state = useAppStore(['fileTabs', 'activeFileTab', 'bootstrap', 'liveSessions', 'session'], (previous, next) => {
    if (previous.fileTabs !== next.fileTabs || previous.activeFileTab !== next.activeFileTab) return false
    if (next.activeFileTab === null) return true
    const tab = next.fileTabs.find(item => item.id === next.activeFileTab) ?? null
    return workspaceChangedRefreshKey(previous, tab?.cwd ?? null) === workspaceChangedRefreshKey(next, tab?.cwd ?? null)
  })
  const [documents, setDocuments] = useState<Record<string, Loaded>>({})
  const [sources, setSources] = useState<ReadonlySet<string>>(new Set())
  const [attempt, setAttempt] = useState(0)
  const handledAttemptRef = useRef(0)
  const active = state.fileTabs.find(tab => tab.id === state.activeFileTab) ?? null
  const refreshKey = workspaceChangedRefreshKey(state, active?.cwd ?? null)
  const loaded = active ? documents[active.id] : undefined
  const shown = loaded?.document
  const shownChanges = loaded?.error ? undefined : loaded?.changes

  const activeId = active?.id
  const activeMode = active?.mode
  const activeCwd = active?.cwd
  const activePath = active?.path
  const activeOpened = active?.opened

  useEffect(() => {
    if (activeId === undefined || activeMode === undefined || activeCwd === undefined || activePath === undefined) return
    let current = true
    const force = attempt !== handledAttemptRef.current
    if (force) handledAttemptRef.current = attempt
    const update = (patch: Loaded) => setDocuments(all => ({ ...all, [activeId]: { ...all[activeId], ...patch } }))
    if (activeMode === 'changes') {
      const cacheKey = `${activeCwd}\0${refreshKey}`
      const cached = !force
        ? (changedFilesCache.get(cacheKey) ?? latestChangedFiles.get(workspaceKey(activeCwd)))
        : undefined
      if (cached) update({ changes: cached, error: undefined })
      void loadChangedFiles(activeCwd, force, refreshKey).then(
        changes => { if (current) update({ changes, error: undefined }) },
        error => { if (current) update({ changes: undefined, error: errorMessage(error) }) },
      )
    } else {
      void appStore.transport.rpc('file.read', { cwd: activeCwd, path: activePath }).then(
        document => { if (current) update({ document, error: undefined }) },
        error => { if (current) update({ document: undefined, error: errorMessage(error) }) },
      )
    }
    return () => { current = false }
  }, [activeId, activeMode, activeCwd, activePath, activeOpened, attempt, refreshKey])

  useEffect(() => {
    const openIds = new Set(state.fileTabs.map(tab => tab.id))
    setDocuments(all => Object.fromEntries(Object.entries(all).filter(([id]) => openIds.has(id))))
    setSources(all => {
      const next = new Set([...all].filter(id => openIds.has(id)))
      return next.size === all.size ? all : next
    })
  }, [state.fileTabs])

  if (!active) return null
  const isChanges = active.mode === 'changes'
  const showSource = sources.has(active.id)
  const toggleSource = () => setSources(all => { const next = new Set(all); if (next.has(active.id)) next.delete(active.id); else next.add(active.id); return next })
  const toolbarPath = shown?.path ?? active.path
  const ready = isChanges ? shownChanges : shown
  const { added: totalAdded, deleted: totalDeleted } = sumDiffCounts(shownChanges)
  const retryActive = () => {
    setDocuments(all => all[active.id] ? { ...all, [active.id]: { ...all[active.id], error: undefined } } : all)
    setAttempt(value => value + 1)
  }
  const changesCwds = state.fileTabs.filter(tab => tab.mode === 'changes').map(tab => tab.cwd)
  const handleTabListKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return
    const tabs = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="tab"]')]
    if (tabs.length <= 1) return
    const currentIndex = tabs.indexOf(document.activeElement as HTMLButtonElement)
    if (currentIndex < 0) return
    event.preventDefault()
    const nextIndex = event.key === 'Home' ? 0
      : event.key === 'End' ? tabs.length - 1
      : (currentIndex + (event.key === 'ArrowRight' ? 1 : -1) + tabs.length) % tabs.length
    const nextTab = state.fileTabs[nextIndex]
    if (nextTab) {
      appStore.selectFile(nextTab.id)
      tabs[nextIndex]?.focus()
    }
  }
  return <aside className="file-panel" aria-label="文件">
    <div className="file-tabs-bar">
      <div className="file-tabs" role="tablist" aria-label="打开的文件" onKeyDown={handleTabListKeyDown}>
        {state.fileTabs.map(tab => (
          <TabButton
            key={tab.id}
            tab={tab}
            selected={tab.id === active.id}
            changesCwds={changesCwds}
            changesCount={tab.mode === 'changes' ? documents[tab.id]?.changes?.length : undefined}
          />
        ))}
      </div>
      {onHidePanel && (
        <button type="button" className="icon-button small file-panel-close" aria-label="收起文件栏" title="收起文件栏" onClick={onHidePanel}>
          <X size={15} aria-hidden="true" />
        </button>
      )}
    </div>
    <div className="file-card">
      <div className="file-toolbar">
        {isChanges ? (
          <>
            <DiffCounts added={totalAdded} deleted={totalDeleted} />
            <button type="button" className="icon-button small changes-refresh" aria-label="刷新改动文件" title="刷新" onClick={retryActive}>
              <RotateCw size={13} strokeWidth={1.8} aria-hidden="true" />
            </button>
          </>
        ) : (
          <>
            <span className="file-path" title={toolbarPath}><bdi>{toolbarPath}</bdi></span>
            {isMarkdown(active.path) && shown && <button type="button" className="quiet-button" onClick={toggleSource}>{showSource ? '预览' : '源码'}</button>}
          </>
        )}
      </div>
      <div className="file-body" role="tabpanel" aria-label={active.title}>
        {!ready && !loaded?.error && <p className="detail-empty" role="status">读取中…</p>}
        {loaded?.error && <p className="detail-empty form-error" role="alert">{loaded.error}
          <button type="button" className="quiet-button" onClick={retryActive}>重试</button></p>}
        {isChanges
          ? shownChanges && (
            <ChangedFilesView
              key={active.id}
              files={shownChanges}
              workspaceRoot={active.cwd}
              refreshToken={`${attempt}:${refreshKey}`}
              focusPath={active.focusPath}
              focusNonce={active.opened}
            />
          )
          : shown && (isMarkdown(active.path) && !showSource
            ? <MarkdownDocumentView path={shown.path} content={shown.content} />
            : <CodeView code={shown.content} language={pathExtension(active.path)} />)}
      </div>
    </div>
  </aside>
})

const ChangedFilesView = memo(function ChangedFilesView({ files, workspaceRoot, refreshToken, focusPath, focusNonce }: {
  files: ChangedFile[]
  workspaceRoot: string
  refreshToken: string
  focusPath?: string
  focusNonce: number
}) {
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set())
  const rowRefs = useRef(new Map<string, HTMLElement>())
  const appliedFocus = useRef<string | null>(null)

  useEffect(() => {
    const valid = new Set(files.map(file => file.path))
    setExpanded(all => {
      const next = new Set([...all].filter(path => valid.has(path)))
      return next.size === all.size ? all : next
    })
  }, [files])

  useEffect(() => {
    if (!focusPath) return
    const key = `${focusNonce}:${focusPath}`
    if (appliedFocus.current === key) return
    const target = normalizePath(focusPath).toLowerCase()
    const matched = files.find(file => normalizePath(file.path).toLowerCase() === target)
    if (!matched) return
    appliedFocus.current = key
    setExpanded(all => {
      if (all.has(matched.path)) return all
      const next = new Set(all)
      next.add(matched.path)
      return next
    })
    requestAnimationFrame(() => {
      rowRefs.current.get(matched.path)?.scrollIntoView({
        block: 'start',
        behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth',
      })
    })
  }, [files, focusPath, focusNonce])

  useEffect(() => {
    if (files.length === 0) return
    preloadLanguages(files.slice(0, 12).map(file => pathExtension(file.path)))
  }, [files])

  const toggle = useCallback((path: string) => setExpanded(all => {
    const next = new Set(all)
    if (next.has(path)) next.delete(path)
    else next.add(path)
    return next
  }), [])

  const prefetchRow = useCallback((path: string) => {
    void loadFileDiff(workspaceRoot, path, refreshToken).then(
      diff => prewarmDiffHighlight(diff.output, path),
      () => {},
    )
  }, [workspaceRoot, refreshToken])

  const registerRow = useCallback((path: string, node: HTMLElement | null) => {
    if (node) rowRefs.current.set(path, node)
    else rowRefs.current.delete(path)
  }, [])

  if (files.length === 0) return <p className="detail-empty">当前工作区没有未提交的改动。</p>
  return (
    <div className="changes-list">
      {files.map(file => (
        <ChangedFileItem
          key={file.path}
          file={file}
          isOpen={expanded.has(file.path)}
          onToggle={toggle}
          onPrefetch={prefetchRow}
          registerRow={registerRow}
          workspaceRoot={workspaceRoot}
          refreshToken={refreshToken}
        />
      ))}
    </div>
  )
})

const ChangedFileItem = memo(function ChangedFileItem({
  file,
  isOpen,
  onToggle,
  onPrefetch,
  registerRow,
  workspaceRoot,
  refreshToken,
}: {
  file: ChangedFile
  isOpen: boolean
  onToggle: (path: string) => void
  onPrefetch: (path: string) => void
  registerRow: (path: string, node: HTMLElement | null) => void
  workspaceRoot: string
  refreshToken: string
}) {
  const { name, dir } = splitPathNameDir(file.path)
  return (
    <section
      ref={node => registerRow(file.path, node)}
      className={`changes-item${isOpen ? ' is-open' : ''}`}
    >
      <button
        type="button"
        className="changes-row"
        aria-expanded={isOpen}
        title={file.path}
        onPointerEnter={() => onPrefetch(file.path)}
        onFocus={() => onPrefetch(file.path)}
        onClick={() => onToggle(file.path)}
      >
        <span className="changes-path">
          {dir && <span className="changes-dir">{dir}/</span>}
          <span className="changes-name">{name}</span>
        </span>
        <FileChangeStats file={file} />
      </button>
      <Disclosure open={isOpen}>
        <InlineFileDiff workspaceRoot={workspaceRoot} path={file.path} refreshToken={refreshToken} />
      </Disclosure>
    </section>
  )
})

const InlineFileDiff = memo(function InlineFileDiff({ workspaceRoot, path, refreshToken }: {
  workspaceRoot: string
  path: string
  refreshToken: string
}) {
  const [retry, setRetry] = useState(0)
  const handledRetryRef = useRef(0)
  const [state, setState] = useState<{ diff?: SessionFileDiffResult; error?: string }>(() => {
    const cached = diffCache.get(diffCacheKey(workspaceRoot, path, refreshToken))
    return cached ? { diff: cached } : {}
  })

  useEffect(() => {
    let active = true
    const force = retry !== handledRetryRef.current
    if (force) handledRetryRef.current = retry
    if (!force) {
      const cached = diffCache.get(diffCacheKey(workspaceRoot, path, refreshToken))
      if (cached) {
        setState(previous => (previous.diff === cached && !previous.error ? previous : { diff: cached }))
        return () => { active = false }
      }
    }
    setState(previous => previous.error ? { diff: previous.diff } : previous)
    void loadFileDiff(workspaceRoot, path, refreshToken, force).then(
      diff => { if (active) setState({ diff }) },
      error => { if (active) setState({ error: errorMessage(error) }) },
    )
    return () => { active = false }
  }, [workspaceRoot, path, refreshToken, retry])

  return (
    <div className="changes-inline-diff">
      {!state.diff && !state.error && <p className="changes-inline-status">加载差异中…</p>}
      {state.error && (
        <p className="changes-inline-status form-error" role="alert">
          {state.error}
          <button type="button" className="quiet-button" onClick={() => setRetry(value => value + 1)}>
            重试
          </button>
        </p>
      )}
      {state.diff && <EditDiff path={state.diff.path} output={state.diff.output} bare />}
    </div>
  )
})

const TabButton = memo(function TabButton({ tab, selected, changesCwds, changesCount }: { tab: FileTab; selected: boolean; changesCwds: readonly string[]; changesCount?: number }) {
  const baseLabel = tab.mode === 'changes' && changesCount !== undefined ? `${tab.title} (${changesCount})` : tab.title
  const label = tab.mode === 'changes' && changesCwds.length > 1
    ? `${baseLabel} · ${disambiguateWorkspaceLabel(tab.cwd, changesCwds)}`
    : baseLabel
  const title = tab.mode === 'changes' ? `${tab.cwd} · 工作区改动文件` : tab.path
  return <div className="file-tab" data-selected={selected}>
    <button type="button" role="tab" aria-selected={selected} tabIndex={selected ? 0 : -1} title={title} onClick={() => appStore.selectFile(tab.id)}
      onAuxClick={event => { if (event.button === 1) appStore.closeFile(tab.id) }}>{label}</button>
    <button type="button" className="file-tab-close" aria-label={`关闭 ${label}`} onClick={() => appStore.closeFile(tab.id)}><X size={13} /></button>
  </div>
})
