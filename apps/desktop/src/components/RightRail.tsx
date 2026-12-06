import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { FileDiff, ListChecks, Terminal, X } from 'lucide-react'
import { AnimatePresence, motion, useReducedMotion } from 'motion/react'
import { appStore, useAppStore, type AppState } from '../appStore'
import { sessionBackgroundTasks } from '../sessionState'
import { latestTodos, todoProgress } from '../todos'
import { BackgroundTasks } from './BackgroundTasks'
import { sumDiffCounts } from './EditDiff'
import { useWorkspaceChangedFiles } from './FilePanel'
import { RunPanelBody, RunPanelTrigger } from './RunPanel'
import { TodoList } from './TodoList'

const CARD_GAP = 8
const cardSpringTransition = {
  y: { type: 'spring' as const, stiffness: 480, damping: 36, mass: 0.78 },
  opacity: { duration: 0.16, ease: [0.22, 1, 0.36, 1] as const },
}

function useElementHeight(active: boolean, resetKey?: string | null) {
  const ref = useRef<HTMLElement>(null)
  const [height, setHeight] = useState(0)

  useLayoutEffect(() => {
    const node = ref.current
    if (!active || !node) {
      setHeight(0)
      return
    }
    const measure = () => {
      const next = Math.ceil(node.offsetHeight)
      setHeight(prev => (prev === next ? prev : next))
    }
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(node)
    return () => observer.disconnect()
  }, [active, resetKey])

  return { ref, height }
}

const rightRailFields = [
  'selectedSessionId',
  'selectedWorkspaceRoot',
  'session',
  'fileTabs',
  'liveSessions',
  'backgroundOpen',
] as const
type RightRailState = Pick<AppState, typeof rightRailFields[number]>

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

function sameRightRailState(a: RightRailState, b: RightRailState): boolean {
  return a.selectedSessionId === b.selectedSessionId
    && a.selectedWorkspaceRoot === b.selectedWorkspaceRoot
    && a.fileTabs === b.fileTabs
    && a.backgroundOpen === b.backgroundOpen
    && a.session?.summary.cwd === b.session?.summary.cwd
    && latestTodoItem(a.session?.facts) === latestTodoItem(b.session?.facts)
    && runningTaskCount(a) === runningTaskCount(b)
}

export const RightRail = memo(function RightRail({
  compactDrawerOpen,
  filePanelVisible,
  onToggleFilePanel,
}: {
  compactDrawerOpen: boolean
  filePanelVisible: boolean
  onToggleFilePanel: () => void
}) {
  const state = useAppStore(rightRailFields, sameRightRailState)
  const [todosOpen, setTodosOpen] = useState(false)
  const [tasksOpen, setTasksOpen] = useState(false)
  const reduced = useReducedMotion()

  const cwd = state.session?.summary.cwd ?? state.selectedWorkspaceRoot
  const changedFiles = useWorkspaceChangedFiles(cwd)
  const changedCount = changedFiles?.length ?? 0
  const { added: totalAdded, deleted: totalDeleted } = sumDiffCounts(changedFiles)
  const hasDiffCounts = totalAdded > 0 || totalDeleted > 0
  const hasFileTabs = state.fileTabs.length > 0
  const fallbackCount = changedCount > 0 ? changedCount : (hasFileTabs ? state.fileTabs.length : 0)
  const todos = state.selectedSessionId ? latestTodos(state.session?.facts) : []
  const { done: todosDone, total: todosTotal } = todoProgress(todos)
  const hasInProgressTodo = todos.some(item => item.status === 'in_progress')
  const running = state.selectedSessionId ? runningTaskCount(state) : 0

  useEffect(() => {
    setTodosOpen(false)
    setTasksOpen(false)
  }, [state.selectedSessionId])

  useEffect(() => {
    if (todos.length === 0) setTodosOpen(false)
  }, [todos.length])

  useEffect(() => {
    if (running === 0) setTasksOpen(false)
  }, [running])

  const closeAllFloats = useCallback(() => {
    if (appStore.getSnapshot().backgroundOpen) appStore.setBackgroundOpen(false)
    setTodosOpen(false)
    setTasksOpen(false)
  }, [])

  useEffect(() => {
    if (compactDrawerOpen) closeAllFloats()
  }, [compactDrawerOpen, closeAllFloats])

  const showFloats = !filePanelVisible && !compactDrawerOpen
  const contextVisible = showFloats && Boolean(state.selectedSessionId) && state.backgroundOpen
  const todosVisible = showFloats && Boolean(state.selectedSessionId) && todosOpen && todos.length > 0
  const tasksVisible = showFloats && Boolean(state.selectedSessionId) && tasksOpen && running > 0
  const anyFloatOpen = contextVisible || todosVisible || tasksVisible

  const contextBox = useElementHeight(contextVisible, state.selectedSessionId)
  const todosBox = useElementHeight(todosVisible)
  const tasksBox = useElementHeight(tasksVisible)

  const contextY = 0
  const todosY = contextVisible && contextBox.height > 0 ? contextBox.height + CARD_GAP : 0
  const tasksY = todosY + (todosVisible && todosBox.height > 0 ? todosBox.height + CARD_GAP : 0)
  const stackHeight = Math.max(
    contextVisible ? contextY + contextBox.height : 0,
    todosVisible ? todosY + todosBox.height : 0,
    tasksVisible ? tasksY + tasksBox.height : 0,
  )
  const cardTransition = reduced ? { duration: 0 } : cardSpringTransition

  const closeContext = useCallback(() => appStore.setBackgroundOpen(false), [])

  const toggleContext = useCallback(() => {
    const dismissedSidebar = compactDrawerOpen && !appStore.getSnapshot().sidebarCollapsed
    if (dismissedSidebar) appStore.toggleSidebar()
    if (filePanelVisible) onToggleFilePanel()
    if (dismissedSidebar || filePanelVisible) {
      if (!appStore.getSnapshot().backgroundOpen) appStore.setBackgroundOpen(true)
      return
    }
    appStore.setBackgroundOpen(!appStore.getSnapshot().backgroundOpen)
  }, [compactDrawerOpen, filePanelVisible, onToggleFilePanel])

  const toggleTodos = useCallback(() => {
    const dismissedSidebar = compactDrawerOpen && !appStore.getSnapshot().sidebarCollapsed
    if (dismissedSidebar) appStore.toggleSidebar()
    if (filePanelVisible) onToggleFilePanel()
    if (dismissedSidebar || filePanelVisible) {
      setTodosOpen(true)
      return
    }
    setTodosOpen(open => !open)
  }, [compactDrawerOpen, filePanelVisible, onToggleFilePanel])

  const toggleTasks = useCallback(() => {
    const dismissedSidebar = compactDrawerOpen && !appStore.getSnapshot().sidebarCollapsed
    if (dismissedSidebar) appStore.toggleSidebar()
    if (filePanelVisible) onToggleFilePanel()
    if (dismissedSidebar || filePanelVisible) {
      setTasksOpen(true)
      return
    }
    setTasksOpen(open => !open)
  }, [compactDrawerOpen, filePanelVisible, onToggleFilePanel])

  useEffect(() => {
    if (!anyFloatOpen) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (document.querySelector(':modal, :popover-open')) return
      event.preventDefault()
      closeAllFloats()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [anyFloatOpen, closeAllFloats])

  const fileTip = filePanelVisible
    ? '收起文件面板'
    : changedCount > 0
      ? hasDiffCounts
        ? `未提交改动 · ${changedCount} 个文件 (+${totalAdded} -${totalDeleted})`
        : `未提交改动 · ${changedCount} 个文件`
      : hasFileTabs
        ? '展开已打开文件'
        : '未提交改动'

  const panelOpen = anyFloatOpen || filePanelVisible

  return (
    <aside className={`right-rail${panelOpen ? ' is-panel-open' : ''}`} aria-label="工作台工具轨">
      <div className="rail-group">
        {state.selectedSessionId && (
          <RunPanelTrigger active={contextVisible} onToggle={toggleContext} />
        )}
        {(hasFileTabs || cwd !== null) && (
          <button
            type="button"
            className={`rail-icon${hasDiffCounts ? ' rail-diff-trigger' : ''}${filePanelVisible ? ' is-active' : ''}`}
            aria-label="文件与未提交改动"
            aria-expanded={filePanelVisible}
            data-tip={fileTip}
            onClick={() => {
              if (filePanelVisible) onToggleFilePanel()
              else if (cwd && changedCount > 0) appStore.openChangedFiles(cwd)
              else if (hasFileTabs) onToggleFilePanel()
              else if (cwd) appStore.openChangedFiles(cwd)
            }}
          >
            {hasDiffCounts ? (
              <>
                <span className="rail-diff-added">+{formatCompactDiff(totalAdded)}</span>
                <span className="rail-diff-deleted">-{formatCompactDiff(totalDeleted)}</span>
              </>
            ) : (
              <>
                <FileDiff size={17} strokeWidth={1.7} aria-hidden="true" />
                {fallbackCount > 0 && <span className="rail-pct">{fallbackCount}</span>}
              </>
            )}
          </button>
        )}
        {state.selectedSessionId && todos.length > 0 && (
          <button
            type="button"
            className={`rail-icon rail-counter-trigger${todosVisible ? ' is-active' : ''}`}
            aria-label="任务清单"
            aria-expanded={todosVisible}
            aria-controls="todos-panel"
            data-tip={`任务清单 ${todosDone}/${todosTotal}`}
            onClick={toggleTodos}
          >
            <ListChecks size={17} strokeWidth={1.7} aria-hidden="true" />
            <span className={`rail-pct${hasInProgressTodo ? ' is-active' : ''}`}>{todosDone}/{todosTotal}</span>
          </button>
        )}
        {state.selectedSessionId && running > 0 && (
          <button
            type="button"
            className={`rail-icon rail-counter-trigger${tasksVisible ? ' is-active' : ''}`}
            aria-label="后台任务"
            aria-expanded={tasksVisible}
            aria-controls="background-tasks-panel"
            data-tip={`后台任务 · ${running} 个运行中`}
            onClick={toggleTasks}
          >
            <Terminal size={17} strokeWidth={1.7} aria-hidden="true" />
            <span className="rail-pct is-active">{running}</span>
          </button>
        )}
      </div>
      <div className="rail-float-stack">
        <div className="rail-float-canvas" style={{ minHeight: stackHeight > 0 ? stackHeight + 18 : 0 }}>
          <AnimatePresence initial={false}>
            {contextVisible && state.selectedSessionId && (
              <motion.aside
                ref={contextBox.ref}
                key={`context:${state.selectedSessionId}`}
                id="run-panel"
                className="float-panel"
                style={{ zIndex: 3 }}
                aria-label="运行状态"
                initial={reduced ? false : { opacity: 0, y: contextY - 10 }}
                animate={{ opacity: 1, y: contextY, pointerEvents: 'auto' }}
                exit={reduced ? { opacity: 0 } : { opacity: 0, y: contextY - 8, pointerEvents: 'none' }}
                transition={cardTransition}
              >
                <RunPanelBody onClose={closeContext} />
              </motion.aside>
            )}
            {todosVisible && (
              <motion.aside
                ref={todosBox.ref}
                key="todos-panel"
                id="todos-panel"
                className="float-panel float-panel-todos"
                style={{ zIndex: 2 }}
                aria-label="任务清单"
                initial={reduced ? false : { opacity: 0, y: todosY - 10 }}
                animate={{ opacity: 1, y: todosY, pointerEvents: 'auto' }}
                exit={reduced ? { opacity: 0 } : { opacity: 0, y: todosY - 8, pointerEvents: 'none' }}
                transition={cardTransition}
              >
                <div className="rail-popover-head">
                  <strong>任务清单</strong>
                  <div className="rail-popover-actions">
                    <span className="rail-popover-count">{todosDone}/{todosTotal}</span>
                    <button
                      type="button"
                      className="rail-popover-close"
                      aria-label="收起任务清单"
                      title="收起"
                      onClick={() => setTodosOpen(false)}
                    >
                      <X size={13} strokeWidth={1.8} aria-hidden="true" />
                    </button>
                  </div>
                </div>
                <TodoList todos={todos} />
              </motion.aside>
            )}
            {tasksVisible && (
              <motion.aside
                ref={tasksBox.ref}
                key="background-tasks-panel"
                id="background-tasks-panel"
                className="float-panel float-panel-tasks"
                style={{ zIndex: 1 }}
                aria-label="后台任务"
                initial={reduced ? false : { opacity: 0, y: tasksY - 10 }}
                animate={{ opacity: 1, y: tasksY, pointerEvents: 'auto' }}
                exit={reduced ? { opacity: 0 } : { opacity: 0, y: tasksY - 8, pointerEvents: 'none' }}
                transition={cardTransition}
              >
                <div className="rail-popover-head">
                  <strong>后台任务</strong>
                  <div className="rail-popover-actions">
                    <span className="rail-popover-count">{running}</span>
                    <button
                      type="button"
                      className="rail-popover-close"
                      aria-label="收起后台任务"
                      title="收起"
                      onClick={() => setTasksOpen(false)}
                    >
                      <X size={13} strokeWidth={1.8} aria-hidden="true" />
                    </button>
                  </div>
                </div>
                <BackgroundTasks />
              </motion.aside>
            )}
          </AnimatePresence>
        </div>
      </div>
    </aside>
  )
})
