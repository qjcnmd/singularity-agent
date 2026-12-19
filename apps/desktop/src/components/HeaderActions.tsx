import { memo, useCallback } from 'react'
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
  onHideFilePanel,
}: {
  compactDrawerOpen: boolean
  filePanelVisible: boolean
  onHideFilePanel: () => void
}) {
  const state = useAppStore(headerFields, sameHeaderState)
  const running = runningTaskCount(state.liveSessions, state.selectedSessionId)
  const usage = state.session?.runtime.contextUsage
  const { percent, tone } = contextUsageStats(usage)
  const inspectorOpen = !filePanelVisible && !compactDrawerOpen && state.backgroundOpen

  const toggleInspector = useCallback(() => {
    if (filePanelVisible) {
      onHideFilePanel()
      if (!appStore.getSnapshot().backgroundOpen) appStore.setBackgroundOpen(true)
      return
    }
    appStore.setBackgroundOpen(!appStore.getSnapshot().backgroundOpen)
  }, [filePanelVisible, onHideFilePanel])

  return (
    <div className="header-actions">
      <button
        type="button"
        className={[
          'header-panel-pill',
          inspectorOpen ? 'is-active' : '',
          running > 0 ? 'is-running' : '',
          tone ? `is-${tone}` : '',
        ].filter(Boolean).join(' ')}
        aria-label={inspectorOpen ? '收起状态面板' : '展开状态面板'}
        aria-expanded={inspectorOpen}
        aria-controls="inspector-panel"
        title={usage ? `状态面板 · 上下文 ${percent}%` : '状态面板'}
        onClick={toggleInspector}
      >
        <span className="header-panel-pct">{usage ? `${percent}%` : '状态'}</span>
        <span className="header-panel-rail" aria-hidden="true">
          <span
            className="header-panel-fill"
            style={{ width: `${Math.max(4, Math.min(100, usage ? percent : 0))}%` }}
          />
        </span>
      </button>
    </div>
  )
})
