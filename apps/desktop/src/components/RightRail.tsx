import { memo, useCallback, useEffect, useRef, useState } from 'react'
import { appStore, useAppStore, type AppState, type FileTab } from '../appStore'
import { runningTaskCount, selectedSessionPhase } from '../sessionState'
import { sessionMetricsItems } from '../timeline'
import { latestTodos, latestTodoSnapshot } from '../todos'
import { useWorkspaceChangedFiles } from '../workspaceChanges'
import { workspaceKey } from '../workspace'
import { BackgroundTasks } from './BackgroundTasks'
import { ChangesBlock } from './ChangesBlock'
import { RunPanelBody } from './RunPanel'
import { TodoProgressPanel } from './TodoProgressPanel'

const OPEN_MS = 390
const CLOSE_MS = 170

const inspectorFields = [
  'bootstrap',
  'selectedSessionId',
  'selectedWorkspaceRoot',
  'session',
  'fileTabs',
  'liveSessions',
  'backgroundOpen',
] as const
type InspectorState = Pick<AppState, typeof inspectorFields[number]>

function resolveInspectorCwd(state: Pick<InspectorState, 'bootstrap' | 'selectedWorkspaceRoot' | 'session'>): string | null {
  if (state.session?.summary.cwd) return state.session.summary.cwd
  if (state.selectedWorkspaceRoot === null) return null
  return state.bootstrap?.workspaces.find(
    workspace => workspaceKey(workspace.root) === state.selectedWorkspaceRoot,
  )?.root ?? null
}

function sameInspectorState(a: InspectorState, b: InspectorState): boolean {
  return a.selectedSessionId === b.selectedSessionId
    && a.selectedWorkspaceRoot === b.selectedWorkspaceRoot
    && a.fileTabs === b.fileTabs
    && a.backgroundOpen === b.backgroundOpen
    && resolveInspectorCwd(a) === resolveInspectorCwd(b)
    && a.session?.runtime.contextUsage === b.session?.runtime.contextUsage
    && a.session?.runtime.modelUsage === b.session?.runtime.modelUsage
    && latestTodoSnapshot(a.session?.facts)?.item === latestTodoSnapshot(b.session?.facts)?.item
    && selectedSessionPhase(a) === selectedSessionPhase(b)
    && runningTaskCount(a.liveSessions, a.selectedSessionId) === runningTaskCount(b.liveSessions, b.selectedSessionId)
}

type PanelPhase = 'closed' | 'opening' | 'open' | 'closing'

export const RightInspector = memo(function RightInspector({
  compactDrawerOpen,
  filePanelVisible,
  onShowFilePanel,
}: {
  compactDrawerOpen: boolean
  filePanelVisible: boolean
  onShowFilePanel: () => void
}) {
  const state = useAppStore(inspectorFields, sameInspectorState)
  const visible = !filePanelVisible && !compactDrawerOpen && state.backgroundOpen

  const [phase, setPhase] = useState<PanelPhase>(() => (visible ? 'open' : 'closed'))
  const [openSeq, setOpenSeq] = useState(0)
  const prevVisibleRef = useRef(visible)
  const timerRef = useRef<number | null>(null)

  const clearTimer = () => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current)
      timerRef.current = null
    }
  }

  useEffect(() => {
    const prev = prevVisibleRef.current
    prevVisibleRef.current = visible
    if (prev === visible) return

    clearTimer()
    const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
    if (visible) {
      setOpenSeq(n => n + 1)
      setPhase('opening')
      timerRef.current = window.setTimeout(() => setPhase('open'), reduced ? 10 : OPEN_MS + 40)
    } else if (reduced) {
      setPhase('closed')
    } else {
      setPhase('closing')
      timerRef.current = window.setTimeout(() => setPhase('closed'), CLOSE_MS + 35)
    }
  }, [visible])

  useEffect(() => () => clearTimer(), [])

  const cwd = resolveInspectorCwd(state)
  const mounted = phase !== 'closed'
  const changedFiles = useWorkspaceChangedFiles(mounted ? cwd : null) ?? []
  const changedCount = changedFiles.length
  const currentWsKey = cwd ? workspaceKey(cwd) : null
  const workspaceFileTabs = currentWsKey ? state.fileTabs.filter(tab => workspaceKey(tab.cwd) === currentWsKey) : []
  const hasFileTabs = workspaceFileTabs.length > 0
  const todos = state.selectedSessionId ? latestTodos(state.session?.facts) : []
  const sessionRunning = state.selectedSessionId ? selectedSessionPhase(state) === 'running' : false
  const metrics = state.selectedSessionId ? sessionMetricsItems(state.session?.runtime.modelUsage) : []

  const close = useCallback(() => {
    appStore.setBackgroundOpen(false)
  }, [])

  useEffect(() => {
    if (compactDrawerOpen && appStore.getSnapshot().backgroundOpen) {
      appStore.setBackgroundOpen(false)
    }
  }, [compactDrawerOpen])

  useEffect(() => {
    if (!visible) return
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target instanceof Element ? event.target : null
      if (!target) return
      if (target.closest('.inspector-panel, .header-actions, :modal, :popover-open')) return
      close()
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (document.querySelector(':modal, :popover-open')) return
      event.preventDefault()
      close()
    }
    document.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [visible, close])

  const openAllFiles = useCallback(() => {
    appStore.setBackgroundOpen(false)
    if (cwd && changedCount > 0) appStore.openChangedFiles(cwd)
    else if (hasFileTabs) onShowFilePanel()
    else if (cwd) appStore.openChangedFiles(cwd)
  }, [cwd, changedCount, hasFileTabs, onShowFilePanel])

  const openFile = useCallback((path: string) => {
    if (!cwd) return
    appStore.setBackgroundOpen(false)
    appStore.openChangedFiles(cwd, path)
  }, [cwd])

  const openTab = useCallback((tab: FileTab) => {
    appStore.setBackgroundOpen(false)
    appStore.selectFile(tab.id)
    onShowFilePanel()
  }, [onShowFilePanel])

  const hasContent = Boolean(state.selectedSessionId) || changedCount > 0 || hasFileTabs
  if (!mounted) return null

  return (
    <aside
      key={phase === 'opening' ? `open-${openSeq}` : 'panel'}
      id="inspector-panel"
      className={`inspector-panel is-${phase}`}
      data-phase={phase}
      aria-label="状态面板"
      aria-hidden={phase === 'closing' ? true : undefined}
    >
      <div className="inspector-scroll">
        {state.selectedSessionId && (
          <div className="inspector-sec inspector-sec-ctx">
            <RunPanelBody />
          </div>
        )}

        {(changedCount > 0 || hasFileTabs) && (
          <div className="inspector-sec inspector-sec-divided">
            <ChangesBlock
              changedFiles={changedFiles}
              fileTabs={workspaceFileTabs}
              onOpenAll={openAllFiles}
              onOpenFile={openFile}
              onOpenTab={openTab}
            />
          </div>
        )}

        {state.selectedSessionId && <TodoProgressPanel todos={todos} sessionRunning={sessionRunning} />}

        <BackgroundTasks />

        {!hasContent && (
          <p className="inspector-empty">暂无活动状态</p>
        )}
      </div>
      {metrics.length > 0 && (
        <div
          className="inspector-metrics"
          title="平均首 token 时间 · 平均输出速度 · 会话总用量 · 缓存命中率"
        >
          {metrics.map(item => (
            <span key={item.key} className="inspector-metric-item" title={item.title}>
              <span className="inspector-metric-k">{item.shortLabel}</span>
              <span className="inspector-metric-v">{item.value}</span>
            </span>
          ))}
        </div>
      )}
    </aside>
  )
})
