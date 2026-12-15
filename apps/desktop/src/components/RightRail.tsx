import { memo, useCallback, useEffect } from 'react'
import { ChevronRight, FileDiff } from 'lucide-react'
import { appStore, useAppStore, type AppState } from '../appStore'
import { runningTaskCount } from '../sessionState'
import { formatSessionMetrics } from '../timeline'
import { latestTodos, todoProgress } from '../todos'
import { BackgroundTasks } from './BackgroundTasks'
import { sumDiffCounts } from './EditDiff'
import { useWorkspaceChangedFiles } from '../workspaceChanges'
import { RunPanelBody } from './RunPanel'
import { TodoList } from './TodoList'
import { workspaceKey } from '../workspace'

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

function latestTodoItem(facts: NonNullable<AppState['session']>['facts'] | undefined) {
  if (!facts) return undefined
  for (let t = facts.length - 1; t >= 0; t -= 1) {
    const turn = facts[t]
    if (!turn) continue
    const items = turn.items
    for (let i = items.length - 1; i >= 0; i -= 1) {
      const item = items[i]
      if (item?.type === 'tool' && item.name === 'todo' && item.status === 'completed' && !item.result?.isError) return item
    }
  }
  return undefined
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
    && resolveInspectorCwd(a) === resolveInspectorCwd(b)
    && a.session?.runtime.contextUsage === b.session?.runtime.contextUsage
    && a.session?.runtime.modelUsage === b.session?.runtime.modelUsage
    && latestTodoItem(a.session?.facts) === latestTodoItem(b.session?.facts)
    && runningTaskCount(a.liveSessions, a.selectedSessionId) === runningTaskCount(b.liveSessions, b.selectedSessionId)
}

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
  const cwd = resolveInspectorCwd(state)
  const visible = !filePanelVisible && !compactDrawerOpen && state.backgroundOpen
  const changedFiles = useWorkspaceChangedFiles(visible ? cwd : null)
  const changedCount = changedFiles?.length ?? 0
  const { added: totalAdded, deleted: totalDeleted } = sumDiffCounts(changedFiles)
  const hasDiffCounts = totalAdded > 0 || totalDeleted > 0
  const currentWsKey = cwd ? workspaceKey(cwd) : null
  const workspaceFileTabs = currentWsKey ? state.fileTabs.filter(tab => workspaceKey(tab.cwd) === currentWsKey) : []
  const hasFileTabs = workspaceFileTabs.length > 0
  const todos = state.selectedSessionId ? latestTodos(state.session?.facts) : []
  const { done: todosDone, total: todosTotal } = todoProgress(todos)
  const running = runningTaskCount(state.liveSessions, state.selectedSessionId)
  const sessionMetrics = state.selectedSessionId ? formatSessionMetrics(state.session?.runtime.modelUsage) : ''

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

  const openFiles = useCallback(() => {
    appStore.setBackgroundOpen(false)
    if (cwd && changedCount > 0) appStore.openChangedFiles(cwd)
    else if (hasFileTabs) onToggleFilePanel()
    else if (cwd) appStore.openChangedFiles(cwd)
  }, [cwd, changedCount, hasFileTabs, onToggleFilePanel])

  const hasContent = Boolean(state.selectedSessionId) || changedCount > 0 || hasFileTabs

  if (!visible) return null

  return (
    <aside
      id="inspector-panel"
      className="inspector-panel"
      aria-label="状态面板"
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
                      {totalAdded > 0 && <span className="rail-diff-added">+{formatCompactDiff(totalAdded)}</span>}
                      {totalDeleted > 0 && <span className="rail-diff-deleted">-{formatCompactDiff(totalDeleted)}</span>}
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
              <p className="inspector-empty">暂无活动状态</p>
            )}
          </div>
          {sessionMetrics && (
            <div className="inspector-metrics" title="平均首 token 时间 · 平均输出速度 · 会话总用量 · 缓存命中率">
              {sessionMetrics}
            </div>
          )}
    </aside>
  )
})
