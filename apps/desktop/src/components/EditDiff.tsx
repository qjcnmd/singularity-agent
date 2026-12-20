import { memo, useMemo, useRef, useState, type MouseEvent } from 'react'
import { useAppStore } from '../appStore'
import { desktopBridge } from '../desktopBridge'
import { CodeTokens, prewarmCode, useCodeTokens } from '../highlight'
import { useSelectionGuard } from '../interactions'
import type { ChangedFile, ChangedFileStatus, DiffStats } from '../protocol'
import type { TurnFileEdit } from '../timeline'
import { useFixedVirtualRange } from '../virtualList'
import { normalizePath, pathBaseName, pathExtension, splitPathNameDir, workspaceKey, workspaceRelativePath } from '../workspace'
import { routeWorkspaceFileOrDiff, useWorkspaceChangedFiles } from '../workspaceChanges'
import { CopyButton } from './CopyButton'
import { Disclosure } from './Disclosure'
import { ExpandChevron } from './ExpandChevron'

const maxHighlightedDiffLength = 200_000
const diffRowHeight = 25

export function sumDiffCounts(files: readonly { added: number; deleted: number }[] | undefined): { added: number; deleted: number } {
  let added = 0
  let deleted = 0
  if (files) for (const file of files) { added += file.added; deleted += file.deleted }
  return { added, deleted }
}

type DiffLine = { kind: 'context' | 'added' | 'deleted'; number: number; text: string }
type DiffHunk = { lines: DiffLine[] }

function parseDiffHeader(line: string): { added: number; deleted: number } | null {
  const counts = /^\+(\d+) -(\d+)$/.exec(line)
  return counts ? { added: Number(counts[1]), deleted: Number(counts[2]) } : null
}

function stripDiffHeader(output: string): string {
  const nl = output.indexOf('\n')
  return nl >= 0 ? output.slice(nl + 1) : ''
}

function parseEditDiff(output: string, diffStats?: DiffStats) {
  const lines = output.split('\n')
  const firstLine = lines[0] ?? ''
  const headerCounts = parseDiffHeader(firstLine)
  const counts = diffStats ?? headerCounts
  if (!counts) return null
  const startIndex = headerCounts ? 1 : 0
  let oldLine = 0
  let newLine = 0
  let truncated = diffStats?.truncated ?? false
  const hunks: DiffHunk[] = []
  for (let i = startIndex; i < lines.length; i += 1) {
    const line = lines[i] ?? ''
    const header = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line)
    if (header) {
      oldLine = Number(header[1])
      newLine = Number(header[2])
      hunks.push({ lines: [] })
      continue
    }
    if (line === '[Diff truncated]') { truncated = true; continue }
    if (line === '' || line.startsWith('\\')) continue
    const hunk = hunks.at(-1)
    if (!hunk) return null
    if (line[0] === '+') hunk.lines.push({ kind: 'added', number: newLine++, text: line.slice(1) })
    else if (line[0] === '-') hunk.lines.push({ kind: 'deleted', number: oldLine++, text: line.slice(1) })
    else if (line[0] === ' ') {
      hunk.lines.push({ kind: 'context', number: newLine++, text: line.slice(1) })
      oldLine++
    } else return null
  }
  return { added: counts.added, deleted: counts.deleted, hunks, truncated, hasHeader: headerCounts !== null }
}

export function DiffCounts({ added, deleted, showZero = false, labelled = false }: {
  added: number
  deleted: number
  showZero?: boolean
  labelled?: boolean
}) {
  if (!showZero && added === 0 && deleted === 0) return null
  return (
    <span className="edit-counts">
      {(showZero || added > 0) && (
        <span className="edit-added-count" aria-label={labelled ? `新增 ${added} 行` : undefined}>+{added}</span>
      )}
      {(showZero || deleted > 0) && (
        <span className="edit-deleted-count" aria-label={labelled ? `删除 ${deleted} 行` : undefined}>-{deleted}</span>
      )}
    </span>
  )
}

export const EditDiff = memo(function EditDiff({ path, output, diffStats, onOpenFile, bare = false }: {
  path: string
  output: string
  diffStats?: DiffStats
  onOpenFile?: () => void
  bare?: boolean
}) {
  const diff = useMemo(() => parseEditDiff(output, diffStats), [output, diffStats])
  const filename = pathBaseName(path)
  const language = pathExtension(path) || 'text'
  return <div className={`edit-diff${bare ? ' is-bare' : ''}`}>
      {!bare && <div className="edit-diff-header">
        {onOpenFile
          ? <button type="button" className="edit-filename edit-filename-button" data-keep-file-panel title={`打开 ${path}`} onClick={onOpenFile}>{filename}</button>
          : <span className="edit-filename" title={path}>{filename}</span>}
        {diff && <DiffCounts added={diff.added} deleted={diff.deleted} showZero labelled />}
        {diff && <CopyButton text={diff.hasHeader ? stripDiffHeader(output) : output} label="复制差异" iconOnly />}
      </div>}
      <div className="edit-diff-scroll" tabIndex={0} role="region" aria-label={`${filename} 的代码差异`}>
        {diff ? diff.hunks.map((hunk, index) => <Hunk key={index} hunk={hunk} language={language} />) : <pre className="edit-diff-fallback">{output}</pre>}
      </div>
      {diff?.truncated && <p className="edit-diff-note">差异已截断（文件已完整写入）</p>}
  </div>
})

export const changedStatusLabel = (status: ChangedFileStatus): string =>
  status === 'added' ? '新增' : status === 'deleted' ? '删除' : '修改'

export function ChangedStatusBadge({ status }: { status: ChangedFileStatus }) {
  return <span className={`changed-file-badge is-${status}`}>{changedStatusLabel(status)}</span>
}

export function FileChangeStats({ file }: { file: Pick<ChangedFile, 'added' | 'deleted' | 'status'> }) {
  if (file.added > 0 || file.deleted > 0) return <DiffCounts added={file.added} deleted={file.deleted} />
  return <ChangedStatusBadge status={file.status} />
}

interface SummarizedTurnFile {
  rawPath: string
  relPath: string
  inWorkspace: boolean
  name: string
  dir: string
  added: number
  deleted: number
  status: 'added' | 'modified'
}

function summarizeTurnFiles(edits: TurnFileEdit[], cwd: string): SummarizedTurnFile[] {
  const byKey = new Map<string, SummarizedTurnFile>()
  for (const edit of edits) {
    const normalized = normalizePath(edit.path).trim()
    const rel = workspaceRelativePath(edit.path, cwd)
    const inWorkspace = rel !== null
    const relPath = rel ?? normalized
    const key = relPath.toLowerCase()
    const existing = byKey.get(key)
    if (existing) {
      existing.added += edit.added
      existing.deleted += edit.deleted
      continue
    }
    const { name, dir } = splitPathNameDir(relPath)
    byKey.set(key, {
      rawPath: edit.path,
      relPath,
      inWorkspace,
      name,
      dir,
      added: edit.added,
      deleted: edit.deleted,
      status: edit.created ? 'added' : 'modified',
    })
  }
  return [...byKey.values()]
}

function isChangesTabVisible(
  state: { fileTabs: readonly { id: string; mode: string; cwd: string }[]; activeFileTab: string | null; filePanelHidden: boolean },
  wsKey: string,
): boolean {
  return !state.filePanelHidden && state.fileTabs.some(
    tab => tab.id === state.activeFileTab && tab.mode === 'changes' && workspaceKey(tab.cwd) === wsKey,
  )
}

export function TurnChangesCard({ edits, cwd, itemKey, onOpenChanges, onOpenFile, onDisclosureChange }: {
  edits: TurnFileEdit[]
  cwd: string
  itemKey: string
  onOpenChanges?: (focusPath?: string) => void
  onOpenFile: (path: string) => void
  onDisclosureChange: (element: HTMLElement) => void
}) {
  const files = useMemo(() => summarizeTurnFiles(edits, cwd), [edits, cwd])
  const [open, setOpen] = useState(false)
  const guard = useSelectionGuard(onDisclosureChange)
  const wsKey = workspaceKey(cwd)
  const changedFiles = useWorkspaceChangedFiles(cwd)
  const hasGitChanges = (changedFiles?.length ?? 0) > 0
  const fileState = useAppStore(['fileTabs', 'activeFileTab', 'filePanelHidden'], (prev, next) => (
    isChangesTabVisible(prev, wsKey) === isChangesTabVisible(next, wsKey)
  ))
  const changesVisible = isChangesTabVisible(fileState, wsKey)
  const { added: totalAdded, deleted: totalDeleted } = sumDiffCounts(files)
  if (files.length === 0) return null
  return (
    <section className="timeline-item turn-changes-card" data-keep-file-panel data-item-id={itemKey} aria-label={`本轮改动 ${files.length} 个文件`}>
      <div className="turn-changes-head">
        <button type="button" className="turn-changes-toggle" aria-expanded={open} {...guard(() => setOpen(value => !value))}>
          <span className="turn-changes-title">本轮改动 {files.length} 个文件</span>
          <DiffCounts added={totalAdded} deleted={totalDeleted} />
          <ExpandChevron expanded={open} size={13} />
        </button>
        {onOpenChanges && hasGitChanges && !changesVisible && (
          <button type="button" className="quiet-button turn-changes-review" onClick={() => onOpenChanges()}>
            查看改动
          </button>
        )}
      </div>
      <Disclosure open={open}>
        <div className="turn-changes-list">
          {files.map(file => (
            <button
              key={file.inWorkspace ? file.relPath : file.rawPath}
              type="button"
              className="turn-changes-row"
              title={file.inWorkspace ? file.relPath : file.rawPath}
              onClick={(event: MouseEvent<HTMLButtonElement>) => {
                if (event.ctrlKey || event.metaKey) {
                  void desktopBridge.openPath(cwd, file.rawPath).catch(() => {
                    onOpenFile(file.rawPath)
                  })
                  return
                }
                routeWorkspaceFileOrDiff(cwd, file.inWorkspace ? file.relPath : null, file.rawPath, onOpenChanges, onOpenFile)
              }}
            >
              <span className="changes-path">
                {file.dir && <span className="changes-dir">{file.dir}/</span>}
                <span className="changes-name">{file.name}</span>
              </span>
              <FileChangeStats file={file} />
            </button>
          ))}
        </div>
      </Disclosure>
    </section>
  )
}

function prepareHunk(hunk: DiffHunk) {
  const oldLines: string[] = []
  const newLines: string[] = []
  const entries: Array<{ line: DiffLine; tokenSource: 'old' | 'new'; tokenIndex: number }> = []
  let hasDeleted = false
  let hasNew = false
  for (const line of hunk.lines) {
    if (line.kind === 'deleted') {
      hasDeleted = true
      entries.push({ line, tokenSource: 'old', tokenIndex: oldLines.length })
      oldLines.push(line.text)
    } else {
      hasNew = true
      if (line.kind === 'context') oldLines.push(line.text)
      entries.push({ line, tokenSource: 'new', tokenIndex: newLines.length })
      newLines.push(line.text)
    }
  }
  return { oldText: oldLines.join('\n'), newText: newLines.join('\n'), indexed: entries, hasDeleted, hasNew }
}

export async function prewarmDiffHighlight(output: string, pathOrExt: string): Promise<void> {
  const language = pathExtension(pathOrExt) || pathOrExt || 'text'
  if (language === 'text') return
  const parsed = parseEditDiff(output)
  if (!parsed) return
  for (const hunk of parsed.hunks) {
    const { oldText, newText, hasDeleted, hasNew } = prepareHunk(hunk)
    if (hasDeleted && oldText.length <= maxHighlightedDiffLength) await prewarmCode(oldText, language)
    if (hasNew && newText.length <= maxHighlightedDiffLength) await prewarmCode(newText, language)
  }
}

const Hunk = memo(function Hunk({ hunk, language }: { hunk: DiffHunk; language: string }) {
  const hunkRef = useRef<HTMLDivElement>(null)
  const { oldText, newText, indexed, hasDeleted, hasNew } = useMemo(() => prepareHunk(hunk), [hunk])
  const oldLang = hasDeleted && oldText.length <= maxHighlightedDiffLength ? language : 'text'
  const newLang = hasNew && newText.length <= maxHighlightedDiffLength ? language : 'text'
  const oldTokens = useCodeTokens(hasDeleted ? oldText : '', oldLang)
  const newTokens = useCodeTokens(hasNew ? newText : '', newLang)
  const { start, end } = useFixedVirtualRange(hunkRef, indexed.length, diffRowHeight)
  const topPad = start * diffRowHeight
  const bottomPad = (indexed.length - end) * diffRowHeight
  return <div ref={hunkRef} className="edit-hunk">
    {topPad > 0 && <div style={{ height: topPad }} aria-hidden="true" />}
    {indexed.slice(start, end).map(({ line, tokenSource, tokenIndex }, offset) => {
      const index = start + offset
      const tokens = tokenSource === 'old' ? oldTokens?.[tokenIndex] : newTokens?.[tokenIndex]
      return <div key={index} className={`edit-line edit-line-${line.kind}`}>
        <span className="edit-line-number" aria-label={`${line.kind === 'deleted' ? '删除的原' : line.kind === 'added' ? '新增的' : ''}行 ${line.number}`}>{line.number}</span>
        <code>{tokens ? <CodeTokens tokens={tokens} /> : line.text || '\u00a0'}</code>
      </div>
    })}
    {bottomPad > 0 && <div style={{ height: bottomPad }} aria-hidden="true" />}
  </div>
})
