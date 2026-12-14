import { invoke } from '@tauri-apps/api/core'
import { workspaceKey } from './workspace'
import { workspaceName } from './copy'
import { pop } from './motion'
import { lazy, memo, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { Composer } from './components/Composer'
import { Conversation } from './components/Conversation'
import { HeaderActions, RightInspector } from './components/RightRail'
import { Sidebar, SidebarToggle } from './components/Sidebar'

const Settings = lazy(() => import('./components/Settings').then(module => ({ default: module.Settings })))

import { hasInlineActionError, useAppStore, appStore } from './appStore'
import { buildHistoryRows, buildTimeline, formatSessionMetrics } from './timeline'
import { bubbleVariables } from './bubbleColors'
import { clampFilePanelWidth } from './viewPersistence'
import { FilePanel } from './components/FilePanel'
import { sessionTitles } from './sessionTitle'
import { AnimatePresence, motion, useReducedMotion } from 'motion/react'

export function App() {
  const state = useAppStore(['theme', 'messageFontSize', 'accentColor', 'sidebarCollapsed', 'sidebarWidth', 'fileTabs', 'activeFileTab', 'filePanelWidth', 'bootstrapLoad', 'settingsOpen', 'selectedWorkspaceRoot'])
  const [settingsMounted, setSettingsMounted] = useState(state.settingsOpen)
  if (state.settingsOpen && !settingsMounted) setSettingsMounted(true)
  const [viewportWidth, setViewportWidth] = useState(() => window.innerWidth)
  const [filePanelHidden, setFilePanelHidden] = useState(false)
  const lastWorkspaceRef = useRef(state.selectedWorkspaceRoot)
  if (state.selectedWorkspaceRoot !== lastWorkspaceRef.current) {
    lastWorkspaceRef.current = state.selectedWorkspaceRoot
    if (!filePanelHidden) setFilePanelHidden(true)
  }
  const activeTabOpened = state.fileTabs.find(tab => tab.id === state.activeFileTab)?.opened ?? 0
  const lastTabSignal = useRef(`${state.activeFileTab ?? ''}:${activeTabOpened}:${state.fileTabs.length}`)
  const currentTabSignal = `${state.activeFileTab ?? ''}:${activeTabOpened}:${state.fileTabs.length}`
  if (currentTabSignal !== lastTabSignal.current) {
    lastTabSignal.current = currentTabSignal
    if (filePanelHidden) setFilePanelHidden(false)
  }

  const compact = viewportWidth <= 760
  const compactDrawerOpen = compact && !state.sidebarCollapsed
  const filePanelVisible = state.fileTabs.length > 0 && !filePanelHidden && !compactDrawerOpen
  const lastOpenedTabSignal = useRef(currentTabSignal)
  useEffect(() => {
    if (currentTabSignal === lastOpenedTabSignal.current) return
    lastOpenedTabSignal.current = currentTabSignal
    if (state.fileTabs.length > 0 && window.innerWidth <= 760 && !appStore.getSnapshot().sidebarCollapsed) {
      appStore.toggleSidebar()
    }
  }, [currentTabSignal, state.fileTabs.length])
  const hydrated = state.bootstrapLoad.status === 'idle'
  const readyToShow = state.bootstrapLoad.status !== 'loading'
  const shown = useRef(false)
  useLayoutEffect(() => {
    document.documentElement.dataset.theme = state.theme
    if (hydrated) void invoke('desktop_set_theme', { theme: state.theme })
    if (readyToShow && !shown.current) {
      shown.current = true
      void invoke('desktop_show')
    }
  }, [state.theme, hydrated, readyToShow])
  useLayoutEffect(() => { document.documentElement.style.setProperty('--message-font-size', `${state.messageFontSize}px`) }, [state.messageFontSize])
  useLayoutEffect(() => {
    for (const [name, value] of Object.entries(bubbleVariables(state.accentColor))) document.documentElement.style.setProperty(name, value)
  }, [state.accentColor])
  useEffect(() => {
    const onResize = () => setViewportWidth(window.innerWidth)
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])
  useEffect(() => {
    if (!compactDrawerOpen) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (document.querySelector(':modal, :popover-open')) return
      event.preventDefault()
      appStore.toggleSidebar()
      requestAnimationFrame(() => document.querySelector<HTMLButtonElement>('.sidebar-fixed-toggle')?.focus())
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [compactDrawerOpen])
  useEffect(() => {
    if (!filePanelVisible) return
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target instanceof Element ? event.target : null
      if (!target) return
      if (target.closest('.file-panel-shell, .composer-region, .header-actions, .inspector-panel, .turn-changes-card, .file-link, .skill-link, :modal, :popover-open')) return
      setFilePanelHidden(true)
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (document.querySelector(':modal, :popover-open')) return
      event.preventDefault()
      setFilePanelHidden(true)
    }
    document.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [filePanelVisible])
  const clampedFilePanelWidth = clampFilePanelWidth(state.filePanelWidth)
  const sidebarCol = !state.sidebarCollapsed ? state.sidebarWidth : 0
  const style = useMemo(() => ({
    gridTemplateColumns: `${sidebarCol}px 0 minmax(0, 1fr)`,
    '--sidebar-width': `${state.sidebarWidth}px`,
    '--file-panel-width': `${clampedFilePanelWidth}px`,
  } as CSSProperties), [sidebarCol, state.sidebarWidth, clampedFilePanelWidth])

  const handleToggleFilePanel = useCallback(() => {
    if (window.innerWidth <= 760 && !appStore.getSnapshot().sidebarCollapsed) {
      appStore.toggleSidebar()
      setFilePanelHidden(false)
      return
    }
    setFilePanelHidden(current => !current)
  }, [])
  const handleResizeFilePanel = useCallback((value: number) => appStore.setFilePanelWidth(value), [])
  const fileResizeHandle = useMemo(
    () => <ResizeSeparator className="file-resize" label="调整文件栏宽度" reversed value={clampedFilePanelWidth} onChange={handleResizeFilePanel} />,
    [clampedFilePanelWidth, handleResizeFilePanel],
  )

  return <div className="app-frame">
    <div className="app-shell" style={style}>
      <Sidebar />
      {compactDrawerOpen && <div className="sidebar-backdrop" aria-hidden="true" onClick={() => appStore.toggleSidebar()} />}
      {!state.sidebarCollapsed
        ? <ResizeSeparator className="sidebar-resize" label="调整侧栏宽度" value={state.sidebarWidth} onChange={value => appStore.setSidebarWidth(value)} />
        : <div className="sidebar-resize-placeholder" />}
      <MainContent
        inertBackground={compactDrawerOpen}
        compactDrawerOpen={compactDrawerOpen}
        filePanelVisible={filePanelVisible}
        onToggleFilePanel={handleToggleFilePanel}
      />
      <FilePanel
        hiddenForDrawer={compactDrawerOpen || filePanelHidden}
        resizeHandle={fileResizeHandle}
      />
      {state.sidebarCollapsed && (
        <SidebarToggle
          className="sidebar-fixed-toggle"
          expanded={false}
          controls="left-sidebar"
          onClick={() => appStore.toggleSidebar()}
        />
      )}
      {settingsMounted && (
        <Suspense fallback={null}>
          <Settings />
        </Suspense>
      )}
    </div>
  </div>
}

const MainContent = memo(function MainContent({
  inertBackground,
  compactDrawerOpen,
  filePanelVisible,
  onToggleFilePanel,
}: {
  inertBackground: boolean
  compactDrawerOpen: boolean
  filePanelVisible: boolean
  onToggleFilePanel: () => void
}) {
  const state = useAppStore(['selectedSessionId', 'selectedWorkspaceRoot', 'session', 'sessionLoad', 'bootstrapLoad', 'bootstrap', 'actionErrors', 'actionErrorOrigin'])
  const facts = state.session?.facts
  const runtime = state.session?.runtime
  const hasRuntime = runtime !== undefined
  const failure = runtime?.failure ?? null
  const pendingQuestion = runtime?.pendingQuestion ?? null
  const pendingMessages = runtime?.pendingMessages
  const failureFromRuntime = failure?.source === 'turn'
  const historyRows = useMemo(() => buildHistoryRows(facts, failureFromRuntime), [facts, failureFromRuntime])
  const items = useMemo(
    () => buildTimeline(
      historyRows,
      facts,
      hasRuntime ? { failure, pendingQuestion, pendingMessages: pendingMessages ?? [] } : undefined,
    ),
    [historyRows, facts, hasRuntime, failure, pendingQuestion, pendingMessages],
  )
  const empty = state.selectedSessionId === null || (state.session !== null && items.length === 0)
  const workspace = state.bootstrap?.workspaces.find(workspace => workspaceKey(workspace.root) === state.selectedWorkspaceRoot)
  const selectedSummary = state.session?.summary
  const workspaceSessions = state.selectedWorkspaceRoot === null
    ? undefined
    : state.bootstrap?.sessionsByWorkspace[state.selectedWorkspaceRoot]
  const sessionTitle = useMemo(() => {
    if (!selectedSummary) return ''
    const list = workspaceSessions ?? []
    return sessionTitles(list)(
      list.find((session) => session.threadId === state.selectedSessionId) ?? selectedSummary,
    )
  }, [workspaceSessions, state.selectedSessionId, selectedSummary])
  const sessionMetrics = state.selectedSessionId ? formatSessionMetrics(state.session?.runtime.modelUsage) : ''
  const reducedMotion = useReducedMotion()
  const visibleError = state.actionErrorOrigin !== null && !hasInlineActionError(state.actionErrorOrigin)
    ? state.actionErrors[state.actionErrorOrigin]
    : null
  useEffect(() => {
    const origin = state.actionErrorOrigin
    if (visibleError === null || origin === null) return
    const timer = window.setTimeout(() => appStore.clearError(origin), 5000)
    return () => window.clearTimeout(timer)
  }, [visibleError, state.actionErrorOrigin])

  return (
    <div
      className="main-column"
      inert={inertBackground}
    >
      <header className="conversation-header">
        {state.selectedSessionId && (
          <h1 title={sessionTitle}>
            <span>{sessionTitle}</span>
            {workspace && <small>{workspaceName(workspace)}</small>}
          </h1>
        )}
        {sessionMetrics && (
          <span className="session-metrics" title="平均首 token 时间 · 平均输出速度 · 会话总用量 · 缓存命中率">
            {sessionMetrics}
          </span>
        )}
        <HeaderActions
          compactDrawerOpen={compactDrawerOpen}
          filePanelVisible={filePanelVisible}
          onToggleFilePanel={onToggleFilePanel}
        />
      </header>
      <RightInspector
        compactDrawerOpen={compactDrawerOpen}
        filePanelVisible={filePanelVisible}
        onToggleFilePanel={onToggleFilePanel}
      />
      <main className={`app-main${empty && state.bootstrapLoad.status === 'idle' ? ' is-empty' : ''}`}>
        {state.bootstrapLoad.status !== 'idle' ? (
          <section className="empty-state" aria-live="polite" aria-busy={state.bootstrapLoad.status === 'loading'}>
            <h2>{state.bootstrapLoad.status === 'loading' ? '正在读取项目列表' : '项目列表无法读取'}</h2>
            {state.bootstrapLoad.error && <>
              <p>{state.bootstrapLoad.error.message}</p>
              <button type="button" className="secondary-button" onClick={() => void appStore.resync()}>重试</button>
            </>}
          </section>
        ) : !empty && <Conversation state={state} items={items} />}
        <Composer />
        <AnimatePresence>
          {visibleError !== null && <motion.div key="action-toast" className="action-toast" role="status"
            initial={{ opacity: reducedMotion ? 1 : 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }}
            transition={reducedMotion ? { duration: 0 } : pop}>
            <strong>{visibleError.message}</strong>
          </motion.div>}
        </AnimatePresence>
      </main>
    </div>
  )
})
function ResizeSeparator({ label, value, onChange, reversed = false, className = '' }: { label: string; value: number; onChange: (value: number) => void; reversed?: boolean; className?: string }) {
  const start = useRef<{ x: number; value: number } | null>(null)
  return (
    <div
      className={`resize-separator ${className}`.trim()}
      role="separator"
      aria-label={label}
      aria-orientation="vertical"
      aria-valuenow={value}
      tabIndex={0}
      onPointerDown={(event) => {
        event.currentTarget.setPointerCapture(event.pointerId)
        start.current = { x: event.clientX, value }
      }}
      onPointerMove={(event) => {
        if (!event.currentTarget.hasPointerCapture(event.pointerId) || start.current === null) return
        const delta = (event.clientX - start.current.x) * (reversed ? -1 : 1)
        onChange(start.current.value + delta)
      }}
      onPointerUp={(event) => {
        if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId)
        start.current = null
      }}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
        event.preventDefault()
        const direction = (event.key === 'ArrowRight' ? 1 : -1) * (reversed ? -1 : 1)
        onChange(value + direction * 12)
      }}
    />
  )
}
