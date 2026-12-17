import { defaultAccentColor, resolveAccentId } from './bubbleColors'
import type { ModelSelection, ViewportAnchor } from './protocol'

export const defaultAnchor = (): ViewportAnchor => ({
  mode: 'following', anchorItemId: null, offset: 0,
})

export const messageFontSize = { min: 12, max: 24, default: 14.5 }
export function normalizeMessageFontSize(value: number): number {
  return Number.isFinite(value) ? Math.min(messageFontSize.max, Math.max(messageFontSize.min, value)) : messageFontSize.default
}


export type ModelPickerStyle = 'auto' | 'day' | 'night'

export function resolveModelPickerSky(style: ModelPickerStyle, theme: PersistedView['theme']): 'day' | 'night' {
  return style === 'auto' ? (theme === 'dark' ? 'night' : 'day') : style
}

export interface PersistedView {
  theme: 'light' | 'dark'
  modelPickerStyle: ModelPickerStyle
  messageFontSize: number
  accentColor: string
  selectedWorkspaceRoot: string | null
  selectedSessionId: string | null
  lastModelSelection: ModelSelection | null
  disabledModules: string[]
  sidebarWidth: number
  filePanelWidth: number
  sidebarCollapsed: boolean
  sidebarView: { collapsed: string[] }
  backgroundOpen: boolean
  stepsDefaultExpanded: boolean
  viewportAnchors: Record<string, ViewportAnchor>
}

function parseModelSelection(value: unknown): ModelSelection | null {
  if (!value || typeof value !== 'object') return null
  const { provider, model, reasoning } = value as Record<string, unknown>
  if (typeof provider !== 'string' || typeof model !== 'string') return null
  return { provider, model, reasoning: typeof reasoning === 'string' ? reasoning : null }
}

function parseViewportAnchors(value: unknown): Record<string, ViewportAnchor> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return {}
  const result: Record<string, ViewportAnchor> = {}
  for (const [sessionId, entry] of Object.entries(value as Record<string, unknown>)) {
    if (!entry || typeof entry !== 'object' || Array.isArray(entry)) continue
    const { mode, anchorItemId, offset } = entry as Record<string, unknown>
    if (mode === 'following' && anchorItemId === null && offset === 0) {
      result[sessionId] = { mode: 'following', anchorItemId: null, offset: 0 }
    } else if (
      mode === 'anchored'
      && typeof anchorItemId === 'string'
      && anchorItemId !== ''
      && typeof offset === 'number'
      && Number.isFinite(offset)
    ) {
      result[sessionId] = { mode: 'anchored', anchorItemId, offset }
    }
  }
  return result
}

export function loadPersisted(raw?: unknown): PersistedView {
  const prefersDark = typeof window !== 'undefined'
    && typeof window.matchMedia === 'function'
    && window.matchMedia('(prefers-color-scheme: dark)').matches
  const fallback: PersistedView = {
    theme: prefersDark ? 'dark' : 'light',
    modelPickerStyle: 'auto',
    messageFontSize: messageFontSize.default,
    accentColor: defaultAccentColor,
    selectedWorkspaceRoot: null,
    selectedSessionId: null,
    lastModelSelection: null,
    disabledModules: [],
    sidebarWidth: 268,
    filePanelWidth: 480,
    sidebarCollapsed: false,
    sidebarView: { collapsed: [] },
    backgroundOpen: false,
    stepsDefaultExpanded: false,
    viewportAnchors: {},
  }
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return fallback
  const stored = raw as Partial<PersistedView>
  return {
    theme: stored.theme === 'dark' || stored.theme === 'light' ? stored.theme : fallback.theme,
    modelPickerStyle: stored.modelPickerStyle === 'auto' || stored.modelPickerStyle === 'day' || stored.modelPickerStyle === 'night'
      ? stored.modelPickerStyle
      : fallback.modelPickerStyle,
    messageFontSize: typeof stored.messageFontSize === 'number'
      ? normalizeMessageFontSize(stored.messageFontSize)
      : fallback.messageFontSize,
    accentColor: resolveAccentId(typeof stored.accentColor === 'string' ? stored.accentColor : undefined),
    selectedWorkspaceRoot: typeof stored.selectedWorkspaceRoot === 'string' || stored.selectedWorkspaceRoot === null
      ? stored.selectedWorkspaceRoot
      : fallback.selectedWorkspaceRoot,
    selectedSessionId: typeof stored.selectedSessionId === 'string' || stored.selectedSessionId === null
      ? stored.selectedSessionId
      : fallback.selectedSessionId,
    lastModelSelection: parseModelSelection(stored.lastModelSelection),
    disabledModules: Array.isArray(stored.disabledModules)
      ? [...new Set(stored.disabledModules.filter((item): item is string => typeof item === 'string'))]
      : fallback.disabledModules,
    sidebarWidth: typeof stored.sidebarWidth === 'number' && Number.isFinite(stored.sidebarWidth)
      ? clampSidebarWidth(stored.sidebarWidth)
      : fallback.sidebarWidth,
    filePanelWidth: typeof stored.filePanelWidth === 'number' && Number.isFinite(stored.filePanelWidth)
      ? clampFilePanelWidth(stored.filePanelWidth)
      : fallback.filePanelWidth,
    sidebarCollapsed: typeof stored.sidebarCollapsed === 'boolean' ? stored.sidebarCollapsed : fallback.sidebarCollapsed,
    sidebarView: stored.sidebarView && typeof stored.sidebarView === 'object' && Array.isArray(stored.sidebarView.collapsed)
      ? { collapsed: stored.sidebarView.collapsed.filter((item): item is string => typeof item === 'string') }
      : fallback.sidebarView,
    backgroundOpen: typeof stored.backgroundOpen === 'boolean' ? stored.backgroundOpen : fallback.backgroundOpen,
    stepsDefaultExpanded: typeof stored.stepsDefaultExpanded === 'boolean' ? stored.stepsDefaultExpanded : fallback.stepsDefaultExpanded,
    viewportAnchors: parseViewportAnchors(stored.viewportAnchors),
  }
}

export function persistedView(value: PersistedView) {
  const { theme, modelPickerStyle, messageFontSize, accentColor, selectedWorkspaceRoot, selectedSessionId, lastModelSelection, disabledModules, sidebarWidth, filePanelWidth, sidebarCollapsed, sidebarView, backgroundOpen, stepsDefaultExpanded, viewportAnchors } = value
  return { theme, modelPickerStyle, messageFontSize, accentColor, selectedWorkspaceRoot, selectedSessionId, lastModelSelection, disabledModules, sidebarWidth, filePanelWidth, sidebarCollapsed, sidebarView, backgroundOpen, stepsDefaultExpanded, viewportAnchors } satisfies PersistedView
}

export function clampFilePanelWidth(value: number): number {
  const viewportWidth = typeof window !== 'undefined' ? window.innerWidth : 1280
  return Math.min(Math.max(320, viewportWidth - 640), Math.max(320, value))
}

export function clampSidebarWidth(value: number): number {
  return Math.min(420, Math.max(220, value))
}
