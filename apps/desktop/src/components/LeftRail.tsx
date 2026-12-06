import { memo } from 'react'
import {
  Cpu,
  FileText,
  Globe,
  MessageSquare,
  Moon,
  Palette,
  Plug,
  Sparkles,
  Sun,
} from 'lucide-react'
import { appStore, useAppStore } from '../appStore'
import type { SettingsTab } from './Settings'

interface RailItem {
  id: SettingsTab
  label: string
  icon: typeof FileText
}

const RAIL_ITEMS: readonly RailItem[] = [
  { id: 'instructions', label: '自定义指令', icon: FileText },
  { id: 'skills', label: 'Skills', icon: Sparkles },
  { id: 'mcp', label: 'MCP', icon: Plug },
  { id: 'models', label: '模型', icon: Cpu },
  { id: 'web-search', label: '联网搜索', icon: Globe },
]

export const LeftRail = memo(function LeftRail({
  activeSection,
  onSelectSection,
}: {
  activeSection: SettingsTab | null
  onSelectSection: (section: SettingsTab | null) => void
}) {
  const { theme } = useAppStore(['theme'])

  return (
    <nav className="left-rail" aria-label="主导航">
      <div className="rail-group">
        <button
          type="button"
          className={`rail-icon${activeSection === null ? ' is-active' : ''}`}
          aria-label="会话工作台"
          aria-current={activeSection === null ? 'page' : undefined}
          data-tip="会话工作台"
          onClick={() => onSelectSection(null)}
        >
          <MessageSquare size={18} strokeWidth={1.65} aria-hidden="true" />
        </button>

        <div className="rail-sep" aria-hidden="true" />

        {RAIL_ITEMS.map(({ id, label, icon: Icon }) => {
          const active = activeSection === id
          return (
            <button
              key={id}
              type="button"
              className={`rail-icon${active ? ' is-active' : ''}`}
              aria-label={label}
              aria-current={active ? 'page' : undefined}
              data-tip={label}
              onClick={() => onSelectSection(active ? null : id)}
            >
              <Icon size={18} strokeWidth={1.65} aria-hidden="true" />
            </button>
          )
        })}
      </div>

      <div className="rail-bottom">
        <button
          type="button"
          className="rail-icon"
          aria-label={theme === 'dark' ? '切换到浅色外观' : '切换到深色外观'}
          data-tip={theme === 'dark' ? '浅色外观' : '深色外观'}
          onClick={() => appStore.setTheme(theme === 'dark' ? 'light' : 'dark')}
        >
          {theme === 'dark'
            ? <Sun size={18} strokeWidth={1.65} aria-hidden="true" />
            : <Moon size={18} strokeWidth={1.65} aria-hidden="true" />}
        </button>
        <button
          type="button"
          className={`rail-icon${activeSection === 'appearance' ? ' is-active' : ''}`}
          aria-label="外观"
          aria-current={activeSection === 'appearance' ? 'page' : undefined}
          data-tip="外观"
          onClick={() => onSelectSection(activeSection === 'appearance' ? null : 'appearance')}
        >
          <Palette size={18} strokeWidth={1.65} aria-hidden="true" />
        </button>
      </div>
    </nav>
  )
})
