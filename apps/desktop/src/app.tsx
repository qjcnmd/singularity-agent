import { invoke } from '@tauri-apps/api/core'
import { workspaceKey } from './workspace'
import { workspaceName } from './copy'
import { lazy, memo, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { Composer } from './components/Composer'
import { Conversation } from './components/Conversation'
import { HeaderActions } from './components/HeaderActions'
import { Sidebar, SidebarToggle } from './components/Sidebar'

const Settings = lazy(() => import('./components/Settings').then(module => ({ default: module.Settings })))
const FilePanel = lazy(() => import('./components/FilePanel').then(module => ({ default: module.FilePanel })))
const RightInspector = lazy(() => import('./components/RightRail').then(module => ({ default: module.RightInspector })))

import { hasInlineActionError, useAppStore, appStore } from './appStore'
import { buildHistoryRows, buildTimeline } from './timeline'
import { bubbleVariables } from './bubbleColors'
import { clampFilePanelWidth } from './viewPersistence'
import { sessionTitles } from './sessionTitle'

export function App() {
  const state = useAppStore(['theme', 'messageFontSize', 'accentColor', 'sidebarCollapsed', 'sidebarWidth', 'fileTabs', 'activeFileTab', 'filePanelHidden', 'filePanelWidth', 'bootstrapLoad', 'settingsOpen', 'selectedWorkspaceRoot'])
  const [settingsMounted, setSettingsMounted] = useState(state.settingsOpen)
  if (state.settingsOpen && !settingsMounted) setSettingsMounted(true)
  const [filePanelMounted, setFilePanelMounted] = useState(state.fileTabs.length > 0)
  if (state.fileTabs.length > 0 && !filePanelMounted) setFilePanelMounted(true)
  const [viewportWidth, setViewportWidth] = useState(() => window.innerWidth)
  const [compactDrawerOpen, setCompactDrawerOpen] = useState(false)

  const compact = viewportWidth <= 760
  if (!compact && compactDrawerOpen) setCompactDrawerOpen(false)
  const drawerOpen = compact && compactDrawerOpen
  const filePanelVisible = state.fileTabs.length > 0 && !state.filePanelHidden && !drawerOpen
  const filePanelOverlay = filePanelVisible && viewportWidth < 960
  const activeTabOpened = state.fileTabs.find(tab => tab.id === state.activeFileTab)?.opened ?? 0
  const openedTabSignal = state.filePanelHidden ? '' : `${state.activeFileTab ?? ''}:${activeTabOpened}`
  const lastOpenedTabSignal = useRef(openedTabSignal)
  useEffect(() => {
    if (openedTabSignal === lastOpenedTabSignal.current) return
    lastOpenedTabSignal.current = openedTabSignal
    if (openedTabSignal !== '' && state.fileTabs.length > 0 && window.innerWidth <= 760) {
      setCompactDrawerOpen(false)
    }
  }, [openedTabSignal, state.fileTabs.length])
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
  const prevDrawerOpen = useRef(false)
  useEffect(() => {
    const wasOpen = prevDrawerOpen.current
    prevDrawerOpen.current = drawerOpen
    if (drawerOpen && !wasOpen) {
      const raf = requestAnimationFrame(() => {
        document.querySelector<HTMLElement>('#left-sidebar button:not(:disabled)')?.focus({ preventScroll: true })
      })
      return () => cancelAnimationFrame(raf)
    }
    if (!drawerOpen && wasOpen && compact) {
      const active = document.activeElement
      if (!active || active === document.body || active.closest('#left-sidebar')) {
        const raf = requestAnimationFrame(() => {
          document.querySelector<HTMLButtonElement>('.sidebar-fixed-toggle')?.focus({ preventScroll: true })
        })
        return () => cancelAnimationFrame(raf)
      }
    }
  }, [drawerOpen, compact])
  useEffect(() => {
    if (!drawerOpen) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (document.querySelector(':modal, :popover-open')) return
      event.preventDefault()
      setCompactDrawerOpen(false)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [drawerOpen])
  const filePanelOpenerRef = useRef<HTMLElement | null>(null)
  const prevFilePanelVisible = useRef(false)
  useLayoutEffect(() => {
    const wasVisible = prevFilePanelVisible.current
    prevFilePanelVisible.current = filePanelVisible
    if (filePanelVisible && !wasVisible) {
      const active = document.activeElement instanceof HTMLElement ? document.activeElement : null
      if (active && active !== document.body && !active.closest('.file-panel-shell')) {
        filePanelOpenerRef.current = active.closest('.inspector-panel')
          ? document.querySelector<HTMLElement>('.header-panel-toggle')
          : active
      } else {
        filePanelOpenerRef.current = document.querySelector<HTMLElement>('.header-panel-toggle')
      }
      const raf = requestAnimationFrame(() => {
        document.querySelector<HTMLElement>('.file-panel [role="tab"][aria-selected="true"], .file-panel button:not(:disabled)')?.focus({ preventScroll: true })
      })
      return () => cancelAnimationFrame(raf)
    }
    if (!filePanelVisible && wasVisible && !drawerOpen) {
      const active = document.activeElement
      if (!active || active === document.body || active.closest('.file-panel-shell')) {
        const opener = filePanelOpenerRef.current
        const raf = requestAnimationFrame(() => {
          const target = opener && opener.isConnected && !opener.closest('[inert], [aria-hidden="true"]')
            ? opener
            : document.querySelector<HTMLElement>('.header-panel-toggle')
          target?.focus({ preventScroll: true })
        })
        return () => cancelAnimationFrame(raf)
      }
    }
  }, [filePanelVisible, drawerOpen])
  useEffect(() => {
    if (!filePanelVisible) return
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target instanceof Element ? event.target : null
      if (!target) return
      if (target.closest('.file-panel-shell, .composer-region, .header-actions, .inspector-panel, .turn-changes-card, .file-link, .skill-link, :modal, :popover-open')) return
      appStore.setFilePanelHidden(true)
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (document.querySelector(':modal, :popover-open')) return
      event.preventDefault()
      appStore.setFilePanelHidden(true)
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
    if (window.innerWidth <= 760) {
      setCompactDrawerOpen(false)
      appStore.setFilePanelHidden(false)
      return
    }
    appStore.setFilePanelHidden(!appStore.getSnapshot().filePanelHidden)
  }, [])
  const handleHideFilePanel = useCallback(() => appStore.setFilePanelHidden(true), [])
  const handleCloseDrawer = useCallback(() => setCompactDrawerOpen(false), [])
  const handleResizeFilePanel = useCallback((value: number) => appStore.setFilePanelWidth(value), [])
  const fileResizeHandle = useMemo(
    () => <ResizeSeparator className="file-resize" label="调整文件栏宽度" reversed value={clampedFilePanelWidth} onChange={handleResizeFilePanel} />,
    [clampedFilePanelWidth, handleResizeFilePanel],
  )
  const showFixedSidebarToggle = compact ? !drawerOpen : state.sidebarCollapsed

  return <div className="app-frame">
    <div className="app-shell" style={style}>
      <Sidebar compact={compact} compactDrawerOpen={drawerOpen} onCloseDrawer={handleCloseDrawer} />
      {drawerOpen && <div className="sidebar-backdrop" aria-hidden="true" onClick={handleCloseDrawer} />}
      {!compact && !state.sidebarCollapsed
        ? <ResizeSeparator className="sidebar-resize" label="调整侧栏宽度" value={state.sidebarWidth} onChange={value => appStore.setSidebarWidth(value)} />
        : <div className="sidebar-resize-placeholder" />}
      <MainContent
        inertBackground={drawerOpen || filePanelOverlay}
        compactDrawerOpen={drawerOpen}
        filePanelVisible={filePanelVisible}
        onToggleFilePanel={handleToggleFilePanel}
      />
      {filePanelOverlay && <div className="file-panel-backdrop" aria-hidden="true" onClick={handleHideFilePanel} />}
      {filePanelMounted ? (
        <Suspense fallback={<div className="file-panel-shell is-collapsed" aria-hidden="true" inert />}>
          <FilePanel
            hiddenForDrawer={drawerOpen || state.filePanelHidden}
            resizeHandle={fileResizeHandle}
            onHidePanel={filePanelOverlay ? handleHideFilePanel : undefined}
          />
        </Suspense>
      ) : (
        <div className="file-panel-shell is-collapsed" aria-hidden="true" inert />
      )}
      {showFixedSidebarToggle && (
        <SidebarToggle
          className="sidebar-fixed-toggle"
          expanded={false}
          controls="left-sidebar"
          onClick={() => compact ? setCompactDrawerOpen(true) : appStore.toggleSidebar()}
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
  const state = useAppStore(['selectedSessionId', 'selectedWorkspaceRoot', 'session', 'sessionLoad', 'bootstrapLoad', 'bootstrap', 'actionErrors', 'actionErrorOrigin', 'backgroundOpen'])
  const [inspectorMounted, setInspectorMounted] = useState(state.backgroundOpen)
  if (state.backgroundOpen && !inspectorMounted) setInspectorMounted(true)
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
    if (!state.selectedSessionId) return ''
    const list = workspaceSessions ?? []
    const summary = list.find((session) => session.threadId === state.selectedSessionId) ?? selectedSummary
    return summary ? sessionTitles(list)(summary) : ''
  }, [workspaceSessions, state.selectedSessionId, selectedSummary])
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
        {state.selectedSessionId && sessionTitle && (
          <h1 title={sessionTitle}>
            <span>{sessionTitle}</span>
            {workspace && <small>{workspaceName(workspace)}</small>}
          </h1>
        )}
        <HeaderActions
          compactDrawerOpen={compactDrawerOpen}
          filePanelVisible={filePanelVisible}
          onToggleFilePanel={onToggleFilePanel}
        />
      </header>
      {inspectorMounted && (
        <Suspense fallback={null}>
          <RightInspector
            compactDrawerOpen={compactDrawerOpen}
            filePanelVisible={filePanelVisible}
            onToggleFilePanel={onToggleFilePanel}
          />
        </Suspense>
      )}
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
        {visibleError !== null && (
          <div key="action-toast" className="action-toast" role="status">
            <strong>{visibleError.message}</strong>
          </div>
        )}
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
