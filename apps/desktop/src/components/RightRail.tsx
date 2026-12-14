import { memo, useCallback, useEffect } from 'react'
import { ChevronRight, FileDiff, SlidersHorizontal } from 'lucide-react'
import { AnimatePresence, motion, useReducedMotion } from 'motion/react'
import { appStore, useAppStore, type AppState } from '../appStore'
import { contextUsageStats, sessionBackgroundTasks } from '../sessionState'
import { latestTodos, todoProgress } from '../todos'
import { BackgroundTasks } from './BackgroundTasks'
import { sumDiffCounts } from './EditDiff'
import { useWorkspaceChangedFiles } from './FilePanel'
import { RunPanelBody } from './RunPanel'
import { TodoList } from './TodoList'
import { workspaceKey } from '../workspace'

const inspectorFields = [
  'selectedSessionId',
  'selectedWorkspaceRoot',
  'session',
  'fileTabs',
  'liveSessions',
  'backgroundOpen',
] as const
type InspectorState = Pick<AppState, typeof inspectorFields[number]>

function latestTodoItem(facts: NonNullable<AppState['session']>['facts'] | undefined) {
  if (!facts) return undefined
  for (let t = facts.length - 1; t >= 0; t -= 1) {
    const items = facts[t].items
    for (let i = items.length - 1; i >= 0; i -= 1) {
      const item = items[i]
      if (item.type === 'tool' && item.name === 'todo' && item.status === 'completed' && !item.result?.isError) return item
    }
  }
  return undefined
}

function runningTaskCount(state: Pick<AppState, 'liveSessions' | 'selectedSessionId'>): number {
  return sessionBackgroundTasks(state.liveSessions, state.selectedSessionId)
    .filter(task => task.state.status === 'running')
    .length
}

function formatCompactDiff(count: number): string {
  if (count < 10_000) return String(count)
  const k = count / 1000
  return k >= 100 ? `${Math.round(k)}k` : `${k.toFixed(1).replace(/\.0$/, '')}k`
}

function sameInspectorState(a: InspectorState, b: InspectorState): boolean {
  return a.selectedSessionId === b.selectedSessionId
    && a.selectedWorkspaceRoot === b.selectedWorkspaceRoot
    && a.fileTabs === b.fileTabs
    && a.backgroundOpen === b.backgroundOpen
    && a.session?.summary.cwd === b.session?.summary.cwd
    && a.session?.runtime.contextUsage === b.session?.runtime.contextUsage
    && latestTodoItem(a.session?.facts) === latestTodoItem(b.session?.facts)
    && runningTaskCount(a) === runningTaskCount(b)
}

export const HeaderActions = memo(function HeaderActions({
  compactDrawerOpen,
  filePanelVisible,
  onToggleFilePanel,
}: {
  compactDrawerOpen: boolean
  filePanelVisible: boolean
  onToggleFilePanel: () => void
}) {
  const state = useAppStore(inspectorFields, sameInspectorState)
  const running = state.selectedSessionId ? runningTaskCount(state) : 0
  const usage = state.session?.runtime.contextUsage
  const { percent, tone } = contextUsageStats(usage)
  const inspectorOpen = !filePanelVisible && !compactDrawerOpen && state.backgroundOpen

  const toggleInspector = useCallback(() => {
    const dismissedSidebar = compactDrawerOpen && !appStore.getSnapshot().sidebarCollapsed
    if (dismissedSidebar) appStore.toggleSidebar()
    if (filePanelVisible) {
      onToggleFilePanel()
      if (!appStore.getSnapshot().backgroundOpen) appStore.setBackgroundOpen(true)
      return
    }
    appStore.setBackgroundOpen(!appStore.getSnapshot().backgroundOpen)
  }, [compactDrawerOpen, filePanelVisible, onToggleFilePanel])

  return (
    <div className="header-actions">
      <button
        type="button"
        className={`header-action-btn header-panel-toggle${inspectorOpen ? ' is-active' : ''}`}
        aria-label={inspectorOpen ? '收起状态面板' : '展开状态面板'}
        aria-expanded={inspectorOpen}
        aria-controls="inspector-panel"
        title={usage ? `状态面板 · 上下文 ${percent}%` : '状态面板'}
        onClick={toggleInspector}
      >
        {running > 0 && <span className="header-status-dot is-active" aria-hidden="true" />}
        {running === 0 && tone && <span className={`header-status-dot is-${tone}`} aria-hidden="true" />}
        <SlidersHorizontal size={16} strokeWidth={1.65} aria-hidden="true" />
      </button>
    </div>
  )
})

export const RightInspector = memo(function RightInspector({
  compactDrawerOpen,
  filePanelVisible,
  onToggleFilePanel,
}: {
  compactDrawerOpen: boolean
  filePanelVisible: boolean
  onToggleFilePanel: () => void
}) {
  const state = useAppStore(inspectorFields, sameInspectorState)
  const reduced = useReducedMotion()
  const cwd = state.session?.summary.cwd ?? state.selectedWorkspaceRoot
  const changedFiles = useWorkspaceChangedFiles(cwd)
  const changedCount = changedFiles?.length ?? 0
  const { added: totalAdded, deleted: totalDeleted } = sumDiffCounts(changedFiles)
  const hasDiffCounts = totalAdded > 0 || totalDeleted > 0
  const currentWsKey = cwd ? workspaceKey(cwd) : null
  const workspaceFileTabs = currentWsKey ? state.fileTabs.filter(tab => workspaceKey(tab.cwd) === currentWsKey) : []
  const hasFileTabs = workspaceFileTabs.length > 0
  const todos = state.selectedSessionId ? latestTodos(state.session?.facts) : []
  const { done: todosDone, total: todosTotal } = todoProgress(todos)
  const running = state.selectedSessionId ? runningTaskCount(state) : 0

  const visible = !filePanelVisible && !compactDrawerOpen && state.backgroundOpen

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
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (document.querySelector(':modal, :popover-open')) return
      event.preventDefault()
      close()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [visible, close])

  const openFiles = useCallback(() => {
    appStore.setBackgroundOpen(false)
    if (cwd && changedCount > 0) appStore.openChangedFiles(cwd)
    else if (hasFileTabs) onToggleFilePanel()
    else if (cwd) appStore.openChangedFiles(cwd)
  }, [cwd, changedCount, hasFileTabs, onToggleFilePanel])

  const hasContent = Boolean(state.selectedSessionId) || changedCount > 0 || hasFileTabs

  return (
    <AnimatePresence>
      {visible && (
        <motion.aside
          key="inspector-panel"
          id="inspector-panel"
          className="inspector-panel"
          aria-label="状态面板"
          initial={reduced ? false : { opacity: 0, x: 14, scale: 0.985 }}
          animate={{ opacity: 1, x: 0, scale: 1 }}
          exit={reduced ? { opacity: 0 } : { opacity: 0, x: 10, scale: 0.985 }}
          transition={reduced ? { duration: 0 } : { type: 'spring', stiffness: 460, damping: 36, mass: 0.78 }}
        >
          <div className="inspector-scroll">
            {state.selectedSessionId && (
              <div className="inspector-section">
                <RunPanelBody />
              </div>
            )}

            {(changedCount > 0 || hasFileTabs) && (
              <div className="inspector-section">
                <button type="button" className="inspector-changes-row" onClick={openFiles}>
                  <FileDiff size={14} strokeWidth={1.7} className="inspector-row-icon" aria-hidden="true" />
                  <span className="inspector-changes-label">
                    {changedCount > 0 ? `未提交改动 (${changedCount})` : `已打开文件 (${workspaceFileTabs.length})`}
                  </span>
                  {hasDiffCounts && (
                    <span className="inspector-changes-diff">
                      <span className="rail-diff-added">+{formatCompactDiff(totalAdded)}</span>
                      <span className="rail-diff-deleted">-{formatCompactDiff(totalDeleted)}</span>
                    </span>
                  )}
                  <ChevronRight size={13} className="inspector-row-chev" aria-hidden="true" />
                </button>
              </div>
            )}

            {state.selectedSessionId && todos.length > 0 && (
              <div className="inspector-section">
                <div className="inspector-section-head">
                  <strong>任务清单</strong>
                  <span className="rail-popover-count">{todosDone}/{todosTotal}</span>
                </div>
                <TodoList todos={todos} />
              </div>
            )}

            {state.selectedSessionId && running > 0 && (
              <div className="inspector-section">
                <div className="inspector-section-head">
                  <strong>后台任务</strong>
                  <span className="rail-popover-count">{running}</span>
                </div>
                <BackgroundTasks />
              </div>
            )}

            {!hasContent && (
              <p className="inspector-empty">选择项目或开始对话后，这里会显示上下文、文件改动与运行任务。</p>
            )}
          </div>
        </motion.aside>
      )}
    </AnimatePresence>
  )
})
