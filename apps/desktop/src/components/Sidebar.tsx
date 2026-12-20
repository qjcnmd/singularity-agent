import { SelectionSlider } from './SelectionSlider'
import { APP_NAME } from '../identity'
import { workspaceKey } from '../workspace'
import { Folder, FolderOpen, Moon, Pencil, Plus, PanelLeft, Search, Settings as SettingsIcon, SquarePen, Sun, Trash2, X } from 'lucide-react'
import { memo, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { actionOrigin, appStore, pendingKey, useAppStore, type AppState } from '../appStore'
import type { SessionSearchHit, ThreadSummary, Workspace } from '../protocol'
import { errorMessage } from '../rpcClient'
import { sessionTitles } from '../sessionTitle'
import { workspaceName } from '../copy'
import { sessionState } from '../sessionState'
import { ConfirmDialog, Dialog } from './Dialog'
import { Menu, type MenuPoint } from './Menu'
import { Disclosure } from './Disclosure'

type PendingDialog =
  | { kind: 'none' }
  | { kind: 'rename'; session: ThreadSummary }
  | { kind: 'delete'; session: ThreadSummary; title: string }
  | { kind: 'remove'; workspace: Workspace }

export const Sidebar = memo(SidebarView)

const sidebarFields = ['bootstrap', 'liveSessions', 'selectedSessionId', 'selectedWorkspaceRoot', 'sidebarCollapsed', 'sidebarView', 'unreadSessions', 'theme'] as const
type SidebarState = Pick<AppState, typeof sidebarFields[number]>

const dateFormatter = new Intl.DateTimeFormat('zh-CN', { month: 'short', day: 'numeric' })

function sameSidebarState(previous: SidebarState, next: SidebarState): boolean {
  for (const key of sidebarFields) {
    if (key !== 'liveSessions') {
      if (!Object.is(previous[key], next[key])) return false
      continue
    }
    const left = previous.liveSessions
    const right = next.liveSessions
    if (left === right) continue
    let leftCount = 0
    for (const id in left) {
      leftCount += 1
      const a = left[id]
      const b = right[id]
      if (a?.phase !== b?.phase || a?.failure?.source !== b?.failure?.source) return false
    }
    let rightCount = 0
    for (const _ in right) rightCount += 1
    if (leftCount !== rightCount) return false
  }
  return true
}

function SidebarView({
  compact = false,
  compactDrawerOpen = false,
  inertBackground = false,
  onCloseDrawer,
}: {
  compact?: boolean
  compactDrawerOpen?: boolean
  inertBackground?: boolean
  onCloseDrawer?: () => void
}) {
  const state = useAppStore(sidebarFields, sameSidebarState)
  const [query, setQuery] = useState('')
  const trimmedQuery = query.trim()
  const searchInput = useRef<HTMLInputElement>(null)
  const [dialog, setDialog] = useState<PendingDialog>({ kind: 'none' })
  const [, setTimeTick] = useState(0)
  useEffect(() => {
    const id = window.setInterval(() => setTimeTick(tick => tick + 1), 60_000)
    return () => window.clearInterval(id)
  }, [])
  const collapsed = useMemo(() => new Set(state.sidebarView.collapsed), [state.sidebarView.collapsed])
  const [showAll, setShowAll] = useState<Set<string>>(new Set())
  const sidebarHidden = compact ? !compactDrawerOpen : state.sidebarCollapsed
  const sidebarInert = sidebarHidden || inertBackground
  const closeDrawerIfCompact = () => { if (compact) onCloseDrawer?.() }
  return (
    <>
      <aside className={`sidebar-shell${sidebarHidden ? ' is-collapsed' : ''}`} aria-label="项目与任务导航">
        <div id="left-sidebar" className="sidebar sidebar-expanded" inert={sidebarInert} aria-hidden={sidebarInert}>
          <div className="sidebar-topbar">
            <span className="sidebar-wordmark">{APP_NAME}</span>
            <SidebarToggle
              expanded={!sidebarHidden}
              controls="left-sidebar"
              onClick={() => compact ? onCloseDrawer?.() : appStore.toggleSidebar()}
            />
          </div>
          <div className="sidebar-body">
            <header className="sidebar-brand">
              <button className="sidebar-new-task" type="button" onClick={() => { appStore.newTask(); closeDrawerIfCompact() }}>
                <SquarePen size={15} strokeWidth={1.65} className="sidebar-nav-icon" aria-hidden="true" />
                <span>新建任务</span>
              </button>
            </header>

            <div className="sidebar-search" role="search">
              <Search size={14} className="sidebar-nav-icon" aria-hidden="true" />
              <input
                ref={searchInput}
                type="search"
                aria-label="搜索任务"
                placeholder="搜索任务"
                autoComplete="off"
                autoCorrect="off"
                autoCapitalize="none"
                spellCheck={false}
                value={query}
                onChange={event => setQuery(event.target.value)}
                onKeyDown={event => {
                  if (event.key === 'Escape' && query && !event.nativeEvent.isComposing) {
                    event.preventDefault()
                    setQuery('')
                  }
                }}
              />
              {query && <button type="button" className="user-meta-button" aria-label="清除搜索" onClick={() => {
                setQuery('')
                searchInput.current?.focus()
              }}><X size={13} aria-hidden="true" /></button>}
            </div>
            {trimmedQuery && <SessionSearchResults query={trimmedQuery} selectedSessionId={state.selectedSessionId} onPick={closeDrawerIfCompact} />}
            {!trimmedQuery && <section className="sidebar-section">
              <div className="section-heading">
                <span>项目</span>
                <button type="button" className="icon-button small" onClick={() => appStore.openDirectoryPicker()} aria-label="添加项目"><Plus size={14} strokeWidth={1.7} /></button>
              </div>
              <div className="workspace-list">
                {state.bootstrap?.workspaces.map((item) => {
                  const root = workspaceKey(item.root)
                  const sessions = state.bootstrap?.sessionsByWorkspace[root] ?? []
                  const titleOf = sessionTitles(sessions)
                  const expanded = !collapsed.has(root)
                  const visible = showAll.has(root) ? sessions : sessions.slice(0, 5)
                  return <section key={root}>
                    <WorkspaceButton
                      workspace={item}
                      selected={root === state.selectedWorkspaceRoot && state.selectedSessionId === null}
                      expanded={expanded}
                      hasSessions={sessions.length > 0}
                      onToggle={() => {
                        if (sessions.length === 0) return
                        const next = new Set(collapsed)
                        if (next.has(root)) {
                          next.delete(root)
                          setShowAll(previous => {
                            const reset = new Set(previous)
                            reset.delete(root)
                            return reset
                          })
                        } else next.add(root)
                        appStore.setSidebarView({ collapsed: [...next] })
                      }}
                      onRemove={() => setDialog({ kind: 'remove', workspace: item })}
                    />
                    {sessions.length > 0 && <Disclosure open={expanded}><SessionList activeKey={state.selectedSessionId}>
                      {visible.map(session => <SessionButton key={session.threadId} session={session} title={titleOf(session)}
                        selected={session.threadId === state.selectedSessionId} live={state.liveSessions[session.threadId]}
                        unread={state.unreadSessions.has(session.threadId)} onPick={closeDrawerIfCompact}
                        onRename={() => setDialog({ kind: 'rename', session })}
                        onDelete={() => setDialog({ kind: 'delete', session, title: titleOf(session) })} />)}
                      {sessions.length > 5 && (
                        <button
                          type="button"
                          className="quiet-button sidebar-more-btn"
                          onClick={() => setShowAll(previous => {
                            const next = new Set(previous)
                            if (next.has(root)) next.delete(root)
                            else next.add(root)
                            return next
                          })}
                        >
                          {showAll.has(root) ? '收起' : `更多 (${sessions.length - 5})`}
                        </button>
                      )}
                    </SessionList></Disclosure>}
                  </section>
                })}
              </div>
            </section>}
            <footer className="sidebar-footer">
              <button
                type="button"
                className="sidebar-footer-button"
                onClick={() => {
                  appStore.setSettingsOpen(true)
                  closeDrawerIfCompact()
                }}
              >
                <SettingsIcon size={15} strokeWidth={1.65} className="sidebar-nav-icon" aria-hidden="true" />
                <span>设置</span>
              </button>
              <button
                type="button"
                className="icon-button small sidebar-theme-toggle"
                aria-label={state.theme === 'dark' ? '切换到浅色外观' : '切换到深色外观'}
                title={state.theme === 'dark' ? '切换到浅色外观' : '切换到深色外观'}
                onClick={() => appStore.setTheme(state.theme === 'dark' ? 'light' : 'dark')}
              >
                {state.theme === 'dark'
                  ? <Sun size={15} strokeWidth={1.65} aria-hidden="true" />
                  : <Moon size={15} strokeWidth={1.65} aria-hidden="true" />}
              </button>
            </footer>
          </div>
        </div>
      </aside>
      {dialog.kind !== 'none' && <SidebarDialog state={dialog} onClose={() => setDialog(current => current === dialog ? { kind: 'none' } : current)} />}
    </>
  )
}

function SessionSearchResults({ query, selectedSessionId, onPick }: { query: string; selectedSessionId: string | null; onPick: () => void }) {
  const [result, setResult] = useState<{ query: string; hits: SessionSearchHit[]; error?: string } | null>(null)
  const request = useRef(0)
  useEffect(() => {
    const id = ++request.current
    const timer = setTimeout(() => {
      void appStore.transport.rpc('session.search', { query }).then(
        hits => { if (id === request.current) setResult({ query, hits }) },
        error => { if (id === request.current) setResult({ query, hits: [], error: errorMessage(error) }) },
      )
    }, 150)
    return () => {
      request.current += 1
      clearTimeout(timer)
    }
  }, [query])

  const current = result?.query === query ? result : null
  return (
    <section className="sidebar-section" aria-label="搜索结果">
      <div className="workspace-list sidebar-search-results" aria-busy={current === null}>
        {current !== null && current.hits.length === 0 && (
          <span className="sidebar-search-empty" role="status">{current.error ?? '没有匹配的任务'}</span>
        )}
        {current?.hits.map(hit => (
          <button
            type="button"
            key={hit.sessionId}
            className="sidebar-search-hit"
            aria-current={hit.sessionId === selectedSessionId || undefined}
            onClick={() => {
              void appStore.openSearchHit(hit.sessionId, hit.entryId)
              onPick()
            }}
          >
            <span className="sidebar-search-hit-head">
              <span className="sidebar-search-title">{hit.title || '新任务'}</span>
              <span className="sidebar-search-workspace" title={hit.workspaceRoot}>{workspaceName({ root: hit.workspaceRoot })}</span>
            </span>
            <span className="sidebar-search-snippet">{hit.snippet}</span>
          </button>
        ))}
      </div>
    </section>
  )
}

function WorkspaceButton({ workspace, selected, expanded, hasSessions, onToggle, onRemove }: { workspace: Workspace; selected: boolean; expanded: boolean; hasSessions: boolean; onToggle: () => void; onRemove: () => void }) {
  const [menuState, setMenuState] = useState<{ open: boolean; point: MenuPoint | null }>({ open: false, point: null })
  const anchor = useRef<HTMLButtonElement>(null)
  const name = workspaceName(workspace)
  return (
    <div
      className={`workspace-row${selected ? ' is-selected' : ''}`}
      onContextMenu={event => {
        event.preventDefault()
        setMenuState({ open: true, point: { x: event.clientX, y: event.clientY } })
      }}
    >
      <button
        ref={anchor}
        type="button"
        className="workspace-button"
        onClick={onToggle}
        onKeyDown={event => {
          if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
            event.preventDefault()
            setMenuState({ open: true, point: null })
          }
        }}
        aria-expanded={expanded}
        aria-haspopup="menu"
      >
        {hasSessions && expanded
          ? <FolderOpen size={13.5} strokeWidth={1.65} className="workspace-folder" aria-hidden="true" />
          : <Folder size={13.5} strokeWidth={1.65} className={`workspace-folder${hasSessions ? '' : ' is-empty'}`} aria-hidden="true" />}
        <span className="workspace-name"><strong>{name}</strong></span>
      </button>
      <button type="button" className="icon-button workspace-new" onClick={() => appStore.newTask(workspaceKey(workspace.root))} aria-label={`在 ${name} 新建任务`}><Plus size={14} strokeWidth={1.7} aria-hidden="true" /></button>
      {menuState.open && (
        <Menu
          anchor={anchor}
          point={menuState.point}
          label={`项目菜单 ${name}`}
          onClose={() => setMenuState({ open: false, point: null })}
          entries={[
            { id: 'remove', label: '移除项目', icon: <Trash2 size={13} strokeWidth={1.7} />, danger: true, onSelect: onRemove },
          ]}
        />
      )}
    </div>
  )
}

function SessionButton({
  session,
  selected,
  live,
  title,
  unread,
  onPick,
  onRename,
  onDelete,
}: {
  session: ThreadSummary
  selected: boolean
  live: AppState['liveSessions'][string] | undefined
  title: string
  unread: boolean
  onPick: () => void
  onRename: () => void
  onDelete: () => void
}) {
  const [menuState, setMenuState] = useState<{ open: boolean; point: MenuPoint | null }>({ open: false, point: null })
  const anchor = useRef<HTMLButtonElement>(null)
  const status = sessionState(session, live)
  const statusClass = live && live.phase !== 'idle' ? 'running' : unread && !selected ? status.className : 'idle'
  return (
    <div
      data-selected={selected}
      className={`session-row${selected ? ' is-selected' : ''}`}
      onContextMenu={event => {
        event.preventDefault()
        setMenuState({ open: true, point: { x: event.clientX, y: event.clientY } })
      }}
    >
      <button ref={anchor} type="button" className="session-main" aria-haspopup="menu" aria-expanded={menuState.open}
        onKeyDown={event => { if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) { event.preventDefault(); setMenuState({ open: true, point: null }) } }} onClick={() => {
        void appStore.selectSession(session.threadId)
        onPick()
      }}>
        <span className={`session-status status-${statusClass}`} aria-hidden="true" />
        <span className="session-label">
          <strong>{title}</strong>
          {session.status !== null && <time dateTime={session.updatedAt}>{relativeTime(session.updatedAt)}</time>}
        </span>
        <span className="sr-only">{status.label}</span>
      </button>
      {menuState.open && (
        <Menu
          anchor={anchor}
          point={menuState.point}
          label="任务菜单"
          onClose={() => setMenuState({ open: false, point: null })}
          entries={[
            { id: 'rename', label: '重命名', icon: <Pencil size={13} strokeWidth={1.7} />, onSelect: onRename },
            { id: 'delete', label: '删除任务', icon: <Trash2 size={13} strokeWidth={1.7} />, danger: true, onSelect: onDelete },
          ]}
        />
      )}
    </div>
  )
}

function SidebarDialog({ state, onClose }: { state: Exclude<PendingDialog, { kind: 'none' }>; onClose: () => void }) {
  const [name, setName] = useState('')
  const { actionErrors, pendingActions } = useAppStore(['actionErrors', 'pendingActions'])
  const method = state.kind === 'rename' ? 'session.rename' : state.kind === 'delete' ? 'session.delete' : 'workspace.remove'
  const origin = state.kind === 'rename'
    ? actionOrigin.renameSession(state.session.threadId)
    : state.kind === 'delete'
      ? actionOrigin.deleteSession(state.session.threadId)
      : actionOrigin.removeWorkspace(workspaceKey(state.workspace.root))
  const busy = pendingActions.has(pendingKey(method, origin))
  const close = () => { if (!busy) onClose() }
  const initialName = state.kind === 'rename' ? state.session.title ?? '' : ''
  useEffect(() => {
    setName(initialName)
    appStore.clearError(origin)
  }, [initialName, origin])
  const failure = actionErrors[origin]
  if (state.kind === 'rename') {
    const submit = async () => {
      if (name.trim() === '') return
      const accepted = await appStore.renameSession(state.session.threadId, name.trim())
      if (accepted) onClose()
    }
    return (
      <Dialog open onClose={close} labelledBy="rename-title" className="confirm-modal">
        <header className="modal-header"><h2 id="rename-title">重命名任务</h2><button type="button" className="icon-button" disabled={busy} onClick={close} aria-label="关闭"><X size={18} /></button></header>
        <form className="confirm-body" onSubmit={(event) => { event.preventDefault(); void submit() }}>
          <label><span>名称</span><input data-autofocus disabled={busy} value={name} onChange={(event) => setName(event.target.value)} /></label>
          {failure && <p className="form-error" role="alert">{failure.message}</p>}
          <footer><button type="button" className="secondary-button" disabled={busy} onClick={close}>取消</button><button type="submit" className="primary-button" disabled={busy || name.trim() === ''}>保存</button></footer>
        </form>
      </Dialog>
    )
  }
  const deleting = state.kind === 'delete'
  const title = deleting ? '删除任务' : '移除项目'
  const message = deleting ? `删除“${state.title}”？已保存的任务记录将一并删除。` : `移除“${workspaceName(state.workspace)}”？已保存的任务历史会保留。`
  const confirmLabel = deleting ? '删除' : '移除项目'
  const confirm = async () => {
    const ok = deleting
      ? await appStore.deleteSession(state.session.threadId)
      : await appStore.removeWorkspace(workspaceKey(state.workspace.root))
    if (ok) onClose()
  }
  return (
    <ConfirmDialog
      open
      onClose={close}
      onConfirm={() => void confirm()}
      title={title}
      message={message}
      confirmLabel={confirmLabel}
      danger
      pending={busy}
      error={failure?.message}
    />
  )
}

function relativeTime(value: string): string {
  const then = Date.parse(value)
  if (!Number.isFinite(then)) return ''
  const seconds = Math.max(0, Math.floor((Date.now() - then) / 1_000))
  if (seconds < 60) return '刚刚'
  const minutes = Math.floor(seconds / 60)
  if (minutes < 60) return `${minutes}分钟`
  const hours = Math.floor(minutes / 60)
  if (hours < 24) return `${hours}小时`
  const days = Math.floor(hours / 24)
  return days < 7 ? `${days}天` : dateFormatter.format(then)
}

export function SidebarToggle({ expanded, controls, className, inert = false, onClick }: {
  expanded: boolean
  controls: string
  className?: string
  inert?: boolean
  onClick: () => void
}) {
  return <button type="button" className={`icon-button topbar-icon-button${className ? ` ${className}` : ''}`} aria-label={expanded ? '收起侧栏' : '展开侧栏'} aria-expanded={expanded} aria-controls={controls} aria-hidden={inert || undefined} inert={inert} tabIndex={inert ? -1 : undefined} onClick={onClick}>
    <PanelLeft size={16} strokeWidth={1.75} aria-hidden="true" />
  </button>
}

function SessionList({ activeKey, children }: { activeKey: string | null; children: ReactNode }) {
  const container = useRef<HTMLDivElement>(null)
  return <div ref={container} className="session-list"><SelectionSlider container={container} activeKey={activeKey} />{children}</div>
}
