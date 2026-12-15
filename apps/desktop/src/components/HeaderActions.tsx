import { memo, useCallback } from 'react'
import { SlidersHorizontal } from 'lucide-react'
import { appStore, useAppStore, type AppState } from '../appStore'
import { contextUsageStats, runningTaskCount } from '../sessionState'

const headerFields = [
  'selectedSessionId',
  'session',
  'liveSessions',
  'backgroundOpen',
] as const
type HeaderState = Pick<AppState, typeof headerFields[number]>

function sameHeaderState(a: HeaderState, b: HeaderState): boolean {
  return a.selectedSessionId === b.selectedSessionId
    && a.backgroundOpen === b.backgroundOpen
    && a.session?.runtime.contextUsage === b.session?.runtime.contextUsage
    && runningTaskCount(a.liveSessions, a.selectedSessionId) === runningTaskCount(b.liveSessions, b.selectedSessionId)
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
  const state = useAppStore(headerFields, sameHeaderState)
  const running = runningTaskCount(state.liveSessions, state.selectedSessionId)
  const usage = state.session?.runtime.contextUsage
  const { percent, tone } = contextUsageStats(usage)
  const inspectorOpen = !filePanelVisible && !compactDrawerOpen && state.backgroundOpen

  const toggleInspector = useCallback(() => {
    if (filePanelVisible) {
      onToggleFilePanel()
      if (!appStore.getSnapshot().backgroundOpen) appStore.setBackgroundOpen(true)
      return
    }
    appStore.setBackgroundOpen(!appStore.getSnapshot().backgroundOpen)
  }, [filePanelVisible, onToggleFilePanel])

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
