import { pathBaseName, resolveFileUrl, workspaceKey } from './workspace'

export interface OpenFileTab {
  id: string
  mode: 'file'
  path: string
  cwd: string
  title: string
  opened: number
}

export interface ChangesFileTab {
  id: string
  mode: 'changes'
  cwd: string
  title: string
  focusPath?: string
  opened: number
}

export type FileTab = OpenFileTab | ChangesFileTab

interface FileTabState {
  fileTabs: readonly FileTab[]
  activeFileTab: string | null
}

function upsertFileTab(state: FileTabState, tab: FileTab): FileTabState {
  const fileTabs = state.fileTabs.some(item => item.id === tab.id)
    ? state.fileTabs.map(item => {
      if (item.id !== tab.id) return item
      return tab.mode === 'changes' && item.mode === 'changes'
        ? { ...item, focusPath: tab.focusPath, opened: item.opened + 1 }
        : { ...item, opened: item.opened + 1 }
    })
    : [...state.fileTabs, tab]
  return { fileTabs, activeFileTab: tab.id }
}

export function openFileTab(
  state: FileTabState,
  path: string,
  cwd: string,
  userHome?: string | null,
  title = pathBaseName(path),
): FileTabState | null {
  const resolved = resolveFileUrl(path, cwd, userHome)
  if (!resolved) return null
  return upsertFileTab(state, { id: resolved.href.toLowerCase(), mode: 'file', path, cwd, title, opened: 0 })
}

export function openChangedFilesTab(
  state: FileTabState,
  cwd: string,
  focusPath?: string,
): FileTabState {
  const id = `changes:${workspaceKey(cwd)}`
  return upsertFileTab(state, { id, mode: 'changes', cwd, title: '改动', focusPath, opened: 0 })
}

function filterFileTabs(
  state: FileTabState,
  keep: (tab: FileTab) => boolean,
): FileTabState | null {
  const fileTabs = state.fileTabs.filter(keep)
  if (fileTabs.length === state.fileTabs.length) return null
  if (state.activeFileTab === null || fileTabs.some(tab => tab.id === state.activeFileTab)) {
    return { fileTabs, activeFileTab: state.activeFileTab }
  }
  const previousIndex = state.fileTabs.findIndex(tab => tab.id === state.activeFileTab)
  const fallback = state.fileTabs.slice(previousIndex + 1).find(keep)
    ?? state.fileTabs.slice(0, previousIndex).findLast(keep)
  return { fileTabs, activeFileTab: fallback?.id ?? null }
}

export function retainFileTabs(
  state: FileTabState,
  existingWorkspaces: ReadonlySet<string>,
): FileTabState | null {
  if (!state.fileTabs.some(tab => tab.mode === 'changes')) return null
  return filterFileTabs(state, tab => tab.mode !== 'changes' || existingWorkspaces.has(workspaceKey(tab.cwd)))
}

export function closeWorkspaceTabs(state: FileTabState, workspaceRoot: string): FileTabState | null {
  const wsKey = workspaceKey(workspaceRoot)
  return filterFileTabs(state, tab => tab.mode !== 'changes' || workspaceKey(tab.cwd) !== wsKey)
}

export function closeFileTab(state: FileTabState, id: string): FileTabState | null {
  return filterFileTabs(state, tab => tab.id !== id)
}

export function selectFileTab(state: FileTabState, id: string): FileTabState {
  return { fileTabs: state.fileTabs, activeFileTab: id }
}
